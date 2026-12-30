//! Model-specific registers, and what a checkpoint must carry of them.
//!
//! The host's KVM names the registers that hold guest state. A hand-written
//! list goes stale with each new CPU feature, and a register it misses comes
//! back as zero under a kernel that relies on it.

use std::os::unix::io::AsRawFd;

use anyhow::{bail, Context, Result};

use super::{_iow, _iowr, IoctlRequest, KvmFd, KvmOneReg, VcpuFd, KVMIO, KVM_GET_ONE_REG, KVM_SET_ONE_REG};

pub(super) const KVM_GET_MSR_INDEX_LIST: u64 = _iowr(KVMIO, 0x02, 4); // sizeof kvm_msr_list header
pub(super) const KVM_GET_MSRS: u64 = _iowr(KVMIO, 0x88, 8); // sizeof kvm_msrs header
pub(super) const KVM_SET_MSRS: u64 = _iow(KVMIO, 0x89, 8); // sizeof kvm_msrs header

/// Room for the registers of one vCPU in a checkpoint. KVM lists under 200.
pub(in super::super) const CHECKPOINT_MSR_SLOTS: usize = 512;

/// KVM takes at most 256 registers in one call.
const KVM_BATCH: usize = 128;

/// `KVM_X86_REG_KVM(KVM_REG_GUEST_SSP)`: x86, 64 bits, KVM-defined, register 0.
const GUEST_SHADOW_STACK_POINTER: u64 = 0x2000_0000_0000_0000 | 0x0030_0000_0000_0000 | (3 << 32);

/// Hyper-V's synthetic registers. Capsem does not offer Hyper-V to a guest, and
/// writing one makes KVM set its emulation up.
const HYPER_V_MSRS: std::ops::RangeInclusive<u32> = 0x4000_0000..=0x4000_01ff;

/// Always written on restore, and in this order: the guest's clock before the
/// deadline that is measured on it, and each KVM area before its features.
const ORDERED_MSRS: &[u32] = &[
    0x0000_0010, // IA32_TSC
    0x0000_0011, // KVM_WALL_CLOCK
    0x0000_0012, // KVM_SYSTEM_TIME
    0x0000_001b, // IA32_APIC_BASE
    0x0000_0174, // IA32_SYSENTER_CS
    0x0000_0175, // IA32_SYSENTER_ESP
    0x0000_0176, // IA32_SYSENTER_EIP
    super::super::boot_x86_64::IA32_MISC_ENABLE,
    0x0000_0277, // IA32_PAT
    0x0000_06e0, // IA32_TSC_DEADLINE
    0xc000_0081, // IA32_STAR
    0xc000_0082, // IA32_LSTAR
    0xc000_0083, // IA32_CSTAR
    0xc000_0084, // IA32_FMASK
    0xc000_0100, // FS.base
    0xc000_0101, // GS.base
    0xc000_0102, // KernelGSBase
    0xc000_0103, // TSC_AUX
    0x4b56_4d00, // KVM_WALL_CLOCK_NEW
    0x4b56_4d01, // KVM_SYSTEM_TIME_NEW
    0x4b56_4d02, // KVM_ASYNC_PF_EN
    0x4b56_4d03, // KVM_STEAL_TIME
    0x4b56_4d04, // KVM_PV_EOI_EN
    0x4b56_4d05, // KVM_POLL_CONTROL
];

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in super::super) struct KvmMsrEntry {
    pub index: u32,
    pub reserved: u32,
    pub data: u64,
}

impl KvmFd {
    /// The registers KVM on this host says hold guest state.
    fn msr_index_list(&self) -> Result<Vec<u32>> {
        let mut buf = vec![0u32; 1 + CHECKPOINT_MSR_SLOTS];
        buf[0] = CHECKPOINT_MSR_SLOTS as u32;
        let ret = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_MSR_INDEX_LIST as IoctlRequest,
                buf.as_mut_ptr() as u64,
            )
        };
        if ret < 0 {
            bail!("KVM_GET_MSR_INDEX_LIST failed: {}", std::io::Error::last_os_error());
        }
        let count = buf[0] as usize;
        buf.get(1..=count)
            .map(<[u32]>::to_vec)
            .with_context(|| format!("KVM lists {count} registers, more than {CHECKPOINT_MSR_SLOTS}"))
    }

    /// What a checkpoint saves: the ordered registers, then the rest of KVM's.
    pub(super) fn checkpoint_msrs(&self) -> Result<Vec<u32>> {
        let mut indexes = ORDERED_MSRS.to_vec();
        indexes.extend(
            self.msr_index_list()?
                .into_iter()
                .filter(|index| !ORDERED_MSRS.contains(index) && !HYPER_V_MSRS.contains(index)),
        );
        Ok(indexes)
    }
}

impl VcpuFd {
    /// Read registers up to the first one that this host does not have.
    pub fn get_msrs(&self, indexes: &[u32]) -> Result<Vec<KvmMsrEntry>> {
        let mut buf = encode(indexes.iter().map(|&index| KvmMsrEntry {
            index,
            ..Default::default()
        }));
        let ret = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_MSRS as IoctlRequest,
                buf.as_mut_ptr() as u64,
            )
        };
        if ret < 0 {
            bail!("KVM_GET_MSRS failed: {}", std::io::Error::last_os_error());
        }
        let count = ret as usize;
        if count > indexes.len() {
            bail!(
                "KVM_GET_MSRS returned more entries than requested: returned={count}, requested={}",
                indexes.len()
            );
        }
        Ok(buf[1..].chunks_exact(2).take(count).map(decode).collect())
    }

    pub fn set_msrs(&self, entries: &[KvmMsrEntry]) -> Result<()> {
        let buf = encode(entries.iter().copied());
        let ret = unsafe { libc::ioctl(self.fd.as_raw_fd(), KVM_SET_MSRS as IoctlRequest, buf.as_ptr() as u64) };
        if ret < 0 {
            bail!("KVM_SET_MSRS failed: {}", std::io::Error::last_os_error());
        }
        if let Some(refused) = entries.get(ret as usize) {
            bail!(
                "this host's KVM refuses register {:#x}={:#x}",
                refused.index,
                refused.data
            );
        }
        Ok(())
    }

    /// Read every given register that this host has. KVM stops at the first one
    /// it does not know, so carry on behind it instead of losing the rest.
    pub(super) fn read_known_msrs(&self, indexes: &[u32]) -> Result<Vec<KvmMsrEntry>> {
        let mut known = Vec::with_capacity(indexes.len());
        for mut batch in indexes.chunks(KVM_BATCH) {
            while !batch.is_empty() {
                let read = self.get_msrs(batch)?;
                batch = batch.get(read.len() + 1..).unwrap_or_default();
                known.extend(read);
            }
        }
        Ok(known)
    }

    pub fn checkpoint_msrs(&self) -> Result<Vec<KvmMsrEntry>> {
        self.read_known_msrs(&self.checkpoint_msrs)
    }

    /// Give a new vCPU the registers of a checkpoint, or fail: a guest that
    /// resumes without one of them crashes. Many describe the host and cannot
    /// be written, so those that already hold their value are left alone.
    pub fn restore_msrs(&self, entries: &[KvmMsrEntry]) -> Result<()> {
        let (ordered, rest): (Vec<_>, Vec<_>) = entries
            .iter()
            .copied()
            .partition(|entry| ORDERED_MSRS.contains(&entry.index));
        self.set_msrs(&ordered)?;
        for entry in rest {
            if self.get_msrs(&[entry.index])? != [entry] {
                self.set_msrs(&[entry])?;
            }
        }
        Ok(())
    }

    /// `None` on a host without CET, or whose KVM predates the register.
    pub fn shadow_stack_pointer(&self) -> Option<u64> {
        let mut value = 0u64;
        self.one_reg(KVM_GET_ONE_REG, &mut value).ok().map(|()| value)
    }

    pub fn set_shadow_stack_pointer(&self, mut value: u64) -> Result<()> {
        self.one_reg(KVM_SET_ONE_REG, &mut value)
            .context("restore the guest's shadow stack pointer")
    }

    fn one_reg(&self, request: u64, value: &mut u64) -> Result<()> {
        let reg = KvmOneReg {
            id: GUEST_SHADOW_STACK_POINTER,
            addr: std::ptr::from_mut(value) as u64,
        };
        let ret = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                request as IoctlRequest,
                std::ptr::from_ref(&reg) as u64,
            )
        };
        if ret < 0 {
            bail!("KVM one-register ioctl failed: {}", std::io::Error::last_os_error());
        }
        Ok(())
    }
}

/// `struct kvm_msrs`: a count and padding, then two words for each entry.
fn encode(entries: impl ExactSizeIterator<Item = KvmMsrEntry>) -> Vec<u64> {
    let mut words = Vec::with_capacity(1 + 2 * entries.len());
    words.push(entries.len() as u64);
    for entry in entries {
        words.extend([u64::from(entry.index), entry.data]);
    }
    words
}

fn decode(words: &[u64]) -> KvmMsrEntry {
    KvmMsrEntry {
        index: words[0] as u32,
        reserved: 0,
        data: words[1],
    }
}

#[cfg(test)]
mod tests;
