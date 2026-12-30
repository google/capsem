//! KVM checkpoint file read/write.
//!
//! Capsem controls guest quiescence, so KVM checkpoints store parked vCPU state
//! first, followed by a raw guest RAM image.

use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use super::memory::GuestMemory;
#[cfg(all(target_arch = "x86_64", test))]
use super::sys::KVM_MP_STATE_RUNNABLE;
#[cfg(target_arch = "x86_64")]
use super::sys::{
    KvmClockData, KvmDebugRegs, KvmFpu, KvmIrqchip, KvmLapicState, KvmMpState, KvmMsrEntry, KvmPitState2, KvmRegs,
    KvmSregs, KvmVcpuEvents, KvmXcrs, KvmXsave, VcpuFd, VmFd, CHECKPOINT_MSR_SLOTS, KVM_IRQCHIP_IOAPIC,
    KVM_IRQCHIP_PIC_MASTER, KVM_IRQCHIP_PIC_SLAVE,
};
#[cfg(target_arch = "x86_64")]
use super::virtio_mmio::{QueueSnapshot, VirtioMmioSnapshot};

const MAGIC: &[u8; 16] = b"CAPSEM-KVM-CKPT\0";
const VERSION: u32 = 11;
/// CR4.CET: the guest kernel turned control-flow enforcement on.
#[cfg(target_arch = "x86_64")]
const CR4_CET: u64 = 1 << 23;
const HEADER_LEN: u64 = 16 + 4 + 4 + 8 + 4 + 4 + 4;
const COPY_CHUNK_SIZE: usize = 1024 * 1024;
const CHECKPOINT_PROGRESS_INTERVAL: u64 = 1024 * 1024 * 1024;
const MAX_DEVICE_STATE_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL_DEVICE_STATE_BYTES: usize = 64 * 1024 * 1024;
const MAX_QUEUES_PER_DEVICE: usize = 256;
#[cfg(target_arch = "x86_64")]
const X86_VCPU_STATE_LEN: u32 = vcpu_state_len(CHECKPOINT_MSR_SLOTS) + SHADOW_STACK_POINTER_LEN;
/// Presence flag and value.
#[cfg(target_arch = "x86_64")]
const SHADOW_STACK_POINTER_LEN: u32 = 4 + 8;

#[cfg(target_arch = "x86_64")]
const fn vcpu_state_len(msr_slots: usize) -> u32 {
    (std::mem::size_of::<KvmRegs>()
        + std::mem::size_of::<KvmSregs>()
        + std::mem::size_of::<KvmMpState>()
        + std::mem::size_of::<u32>()
        + msr_slots * std::mem::size_of::<KvmMsrEntry>()
        + std::mem::size_of::<KvmLapicState>()
        + std::mem::size_of::<KvmVcpuEvents>()
        + std::mem::size_of::<KvmDebugRegs>()
        + std::mem::size_of::<KvmFpu>()
        + std::mem::size_of::<KvmXcrs>()
        + std::mem::size_of::<KvmXsave>()) as u32
}

/// How a checkpoint version lays out one vCPU.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, Copy)]
struct VcpuLayout {
    msr_slots: usize,
    state_len: u32,
    /// v9 and v10 kept a fixed list of registers without the CET ones.
    carries_cet: bool,
}

#[cfg(target_arch = "x86_64")]
impl VcpuLayout {
    fn of(version: u32) -> Option<Self> {
        let msr_slots = match version {
            9 => 23,
            10 => 24,
            VERSION => {
                return Some(Self {
                    msr_slots: CHECKPOINT_MSR_SLOTS,
                    state_len: X86_VCPU_STATE_LEN,
                    carries_cet: true,
                })
            }
            _ => return None,
        };
        Some(Self {
            msr_slots,
            state_len: vcpu_state_len(msr_slots),
            carries_cet: false,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CheckpointHeader {
    pub version: u32,
    pub arch: [u8; 4],
    pub ram_bytes: u64,
    pub vcpu_count: u32,
    pub vcpu_state_len: u32,
    pub mmio_device_count: u32,
}

impl CheckpointHeader {
    #[cfg(target_arch = "x86_64")]
    pub fn current(ram_bytes: u64, vcpu_count: u32, mmio_device_count: u32) -> Self {
        Self {
            version: VERSION,
            arch: arch_tag(),
            ram_bytes,
            vcpu_count,
            vcpu_state_len: X86_VCPU_STATE_LEN,
            mmio_device_count,
        }
    }

    fn encode(self) -> [u8; HEADER_LEN as usize] {
        let mut out = [0u8; HEADER_LEN as usize];
        out[..16].copy_from_slice(MAGIC);
        out[16..20].copy_from_slice(&self.version.to_le_bytes());
        out[20..24].copy_from_slice(&self.arch);
        out[24..32].copy_from_slice(&self.ram_bytes.to_le_bytes());
        out[32..36].copy_from_slice(&self.vcpu_count.to_le_bytes());
        out[36..40].copy_from_slice(&self.vcpu_state_len.to_le_bytes());
        out[40..44].copy_from_slice(&self.mmio_device_count.to_le_bytes());
        out
    }

    fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < HEADER_LEN as usize {
            bail!("checkpoint header too short");
        }
        if &buf[..16] != MAGIC {
            bail!("bad checkpoint magic");
        }
        let version = u32::from_le_bytes(buf[16..20].try_into().unwrap());
        let arch = buf[20..24].try_into().unwrap();
        let ram_bytes = u64::from_le_bytes(buf[24..32].try_into().unwrap());
        let vcpu_count = u32::from_le_bytes(buf[32..36].try_into().unwrap());
        let vcpu_state_len = u32::from_le_bytes(buf[36..40].try_into().unwrap());
        let mmio_device_count = u32::from_le_bytes(buf[40..44].try_into().unwrap());
        Ok(Self {
            version,
            arch,
            ram_bytes,
            vcpu_count,
            vcpu_state_len,
            mmio_device_count,
        })
    }
}

#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone)]
pub(super) struct VcpuSnapshot {
    pub id: u32,
    pub regs: KvmRegs,
    pub sregs: KvmSregs,
    pub mp_state: KvmMpState,
    pub msrs: Vec<KvmMsrEntry>,
    pub lapic: KvmLapicState,
    pub events: KvmVcpuEvents,
    pub debugregs: KvmDebugRegs,
    pub fpu: KvmFpu,
    pub xcrs: KvmXcrs,
    pub xsave: KvmXsave,
    /// Where the vCPU stands on its shadow stack, on a host with CET.
    pub shadow_stack_pointer: Option<u64>,
}

#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VmSnapshot {
    pub irqchips: [KvmIrqchip; 3],
    pub pit2: KvmPitState2,
    pub clock: KvmClockData,
}

#[cfg(target_arch = "x86_64")]
impl Default for VmSnapshot {
    fn default() -> Self {
        Self {
            irqchips: [
                KvmIrqchip {
                    chip_id: KVM_IRQCHIP_PIC_MASTER,
                    ..Default::default()
                },
                KvmIrqchip {
                    chip_id: KVM_IRQCHIP_PIC_SLAVE,
                    ..Default::default()
                },
                KvmIrqchip {
                    chip_id: KVM_IRQCHIP_IOAPIC,
                    ..Default::default()
                },
            ],
            pit2: KvmPitState2::default(),
            clock: KvmClockData::default(),
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[derive(Debug)]
pub(super) struct RestoredCheckpoint {
    pub vcpus: Vec<VcpuSnapshot>,
    pub vm: VmSnapshot,
    pub mmio_devices: Vec<MmioDeviceSnapshot>,
}

#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MmioDeviceSnapshot {
    pub slot: u32,
    pub transport: VirtioMmioSnapshot,
}

#[cfg(target_arch = "x86_64")]
pub(super) fn snapshot_vcpu(vcpu: &VcpuFd) -> Result<VcpuSnapshot> {
    Ok(VcpuSnapshot {
        id: vcpu.id(),
        regs: vcpu.get_regs()?,
        sregs: vcpu.get_sregs()?,
        mp_state: vcpu.get_mp_state()?,
        msrs: vcpu.checkpoint_msrs()?,
        lapic: vcpu.get_lapic()?,
        events: vcpu.get_vcpu_events()?,
        debugregs: vcpu.get_debugregs()?,
        fpu: vcpu.get_fpu()?,
        xcrs: vcpu.get_xcrs()?,
        xsave: vcpu.get_xsave()?,
        shadow_stack_pointer: vcpu.shadow_stack_pointer(),
    })
}

#[cfg(target_arch = "x86_64")]
pub(super) fn restore_vcpus(vcpu_fds: &[VcpuFd], snapshots: &[VcpuSnapshot]) -> Result<()> {
    if vcpu_fds.len() != snapshots.len() {
        bail!(
            "checkpoint vCPU count mismatch: checkpoint={}, vm={}",
            snapshots.len(),
            vcpu_fds.len()
        );
    }
    for (vcpu, snapshot) in vcpu_fds.iter().zip(snapshots) {
        if vcpu.id() != snapshot.id {
            bail!(
                "checkpoint vCPU id mismatch: checkpoint={}, vm={}",
                snapshot.id,
                vcpu.id()
            );
        }
        vcpu.set_xsave(&snapshot.xsave)?;
        vcpu.set_xcrs(&snapshot.xcrs)?;
        vcpu.set_fpu(&snapshot.fpu)?;
        vcpu.set_debugregs(&snapshot.debugregs)?;
        vcpu.set_lapic(&snapshot.lapic)?;
        vcpu.set_sregs(&snapshot.sregs)?;
        vcpu.set_regs(&snapshot.regs)?;
        vcpu.set_vcpu_events(&snapshot.events)?;
        vcpu.restore_msrs(&snapshot.msrs)?;
        if let Some(pointer) = snapshot.shadow_stack_pointer {
            vcpu.set_shadow_stack_pointer(pointer)?;
        }
        vcpu.set_mp_state(snapshot.mp_state)?;
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
pub(super) fn snapshot_vm(vm: &VmFd) -> Result<VmSnapshot> {
    Ok(VmSnapshot {
        irqchips: [
            vm.get_irqchip(KVM_IRQCHIP_PIC_MASTER)?,
            vm.get_irqchip(KVM_IRQCHIP_PIC_SLAVE)?,
            vm.get_irqchip(KVM_IRQCHIP_IOAPIC)?,
        ],
        pit2: vm.get_pit2()?,
        clock: vm.get_clock()?,
    })
}

#[cfg(target_arch = "x86_64")]
pub(super) fn restore_vm(vm: &VmFd, snapshot: &VmSnapshot) -> Result<()> {
    for irqchip in &snapshot.irqchips {
        vm.set_irqchip(irqchip)?;
    }
    vm.set_pit2(&snapshot.pit2)?;
    vm.set_clock(&snapshot.clock)?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
pub(super) fn write_checkpoint(
    path: &Path,
    memory: &GuestMemory,
    vcpus: &[VcpuSnapshot],
    vm: &VmSnapshot,
    mmio_devices: &[MmioDeviceSnapshot],
) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("checkpoint path must have a parent directory")?;
    if !parent.is_dir() {
        bail!("checkpoint parent directory does not exist: {}", parent.display());
    }

    let tmp_path = temp_path_for(path);
    let published = write_checkpoint_inner(&tmp_path, memory, vcpus, vm, mmio_devices).and_then(|()| {
        std::fs::rename(&tmp_path, path)
            .with_context(|| format!("rename checkpoint {} -> {}", tmp_path.display(), path.display()))
    });
    if published.is_err() {
        // A file left here would hold guest RAM on disk and fail the retry.
        let _ = std::fs::remove_file(&tmp_path);
    }
    published
}

#[cfg(target_arch = "x86_64")]
pub(super) fn read_checkpoint(
    path: &Path,
    memory: &GuestMemory,
    expected_vcpu_count: u32,
    expected_mmio_device_count: u32,
) -> Result<RestoredCheckpoint> {
    let file = capsem_foundation::unix::fs::open_regular_file_no_follow(path)
        .with_context(|| format!("open KVM checkpoint: {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut header_bytes = [0u8; HEADER_LEN as usize];
    reader.read_exact(&mut header_bytes).context("read checkpoint header")?;
    let header = CheckpointHeader::decode(&header_bytes)?;
    let layout = validate_header(&header, memory.size(), expected_vcpu_count, expected_mmio_device_count)?;

    let mut vcpus = Vec::with_capacity(header.vcpu_count as usize);
    for id in 0..header.vcpu_count {
        vcpus.push(read_vcpu_snapshot(&mut reader, id, layout)?);
    }

    let vm = read_vm_snapshot(&mut reader)?;

    let mut mmio_devices = Vec::with_capacity(header.mmio_device_count as usize);
    let mut remaining_device_state = MAX_TOTAL_DEVICE_STATE_BYTES;
    for _ in 0..header.mmio_device_count {
        let snapshot = read_mmio_device_snapshot_with_budget(&mut reader, remaining_device_state)?;
        remaining_device_state -= snapshot.transport.device_state.len();
        mmio_devices.push(snapshot);
    }

    // Keep the file format and exact length checks; restore only allocated
    // extents into zeroed lazy RAM instead of populating multi-GiB holes.
    let memory_start = reader.stream_position().context("checkpoint memory start position")?;
    let memory_end = memory_start
        .checked_add(memory.size())
        .context("checkpoint memory end overflow")?;
    let file = reader.into_inner();
    use std::os::fd::AsFd;
    let actual_len =
        capsem_foundation::unix::fd::regular_file_size(file.as_fd()).context("checkpoint file metadata")?;
    if actual_len < memory_end {
        bail!("read checkpoint memory: file is truncated");
    }
    if actual_len != memory_end {
        bail!("checkpoint has trailing bytes");
    }
    memory.discard_contents().context("clear inactive checkpoint memory")?;
    let mut offset = memory_start;
    let mut restored_bytes = 0u64;
    let mut buf = vec![0u8; COPY_CHUNK_SIZE.min(memory.size() as usize)];
    while let Some(range) = capsem_foundation::unix::fs::next_data_range(&file, offset, memory_end)
        .context("locate checkpoint memory extent")?
    {
        offset = range.start;
        while offset < range.end {
            let len = (range.end - offset).min(buf.len() as u64) as usize;
            let mut read = 0usize;
            while read < len {
                let count =
                    capsem_foundation::unix::fd::read_at(file.as_fd(), &mut buf[read..len], offset + read as u64)
                        .context("read checkpoint memory")?;
                if count == 0 {
                    bail!("read checkpoint memory: file is truncated");
                }
                read += count;
            }
            memory
                .write_at(offset - memory_start, &buf[..len])
                .context("restore checkpoint memory")?;
            offset += len as u64;
            restored_bytes += len as u64;
        }
    }
    tracing::debug!(
        logical_bytes = memory.size(),
        restored_bytes,
        "checkpoint sparse memory restored"
    );

    Ok(RestoredCheckpoint {
        vcpus,
        vm,
        mmio_devices,
    })
}

#[cfg(target_arch = "x86_64")]
fn write_checkpoint_inner(
    path: &Path,
    memory: &GuestMemory,
    vcpus: &[VcpuSnapshot],
    vm: &VmSnapshot,
    mmio_devices: &[MmioDeviceSnapshot],
) -> Result<()> {
    let total_device_state = mmio_devices.iter().try_fold(0usize, |total, snapshot| {
        ensure_device_state_len(snapshot.transport.device_state.len())?;
        total
            .checked_add(snapshot.transport.device_state.len())
            .context("checkpoint total device state size overflow")
    })?;
    if total_device_state > MAX_TOTAL_DEVICE_STATE_BYTES {
        bail!("checkpoint total device state exceeds limit: {total_device_state}");
    }
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .with_context(|| format!("create checkpoint temp file: {}", path.display()))?;
    let mut writer = BufWriter::new(file);

    let header = CheckpointHeader::current(memory.size(), vcpus.len() as u32, mmio_devices.len() as u32);
    writer.write_all(&header.encode()).context("write checkpoint header")?;
    for snapshot in vcpus {
        write_vcpu_snapshot(&mut writer, snapshot)?;
    }
    write_vm_snapshot(&mut writer, vm)?;
    for snapshot in mmio_devices {
        write_mmio_device_snapshot(&mut writer, snapshot)?;
    }

    let memory_start = writer.stream_position().context("checkpoint memory start position")?;
    let memory_end = memory_start
        .checked_add(memory.size())
        .context("checkpoint memory end offset overflow")?;
    let mut offset = 0u64;
    let mut sparse_bytes = 0u64;
    let mut data_bytes = 0u64;
    let mut next_progress = CHECKPOINT_PROGRESS_INTERVAL;
    let mut buf = vec![0u8; COPY_CHUNK_SIZE.min(memory.size() as usize)];
    let zero_buf = vec![0u8; buf.len()];
    while offset < memory.size() {
        let len = (memory.size() - offset).min(buf.len() as u64) as usize;
        memory
            .read_at(offset, &mut buf[..len])
            .context("read guest memory for checkpoint")?;
        // Coalesce runs of equal page occupancy, preserving 4-KiB holes even
        // when shuffled guest allocation scatters used pages across a chunk.
        let mut start = 0usize;
        while start < len {
            let mut end = (start + 4096).min(len);
            let zero = buf[start..end] == zero_buf[..end - start];
            while end < len {
                let next = (end + 4096).min(len);
                if (buf[end..next] == zero_buf[..next - end]) != zero {
                    break;
                }
                end = next;
            }
            if zero {
                writer
                    .seek(SeekFrom::Current((end - start) as i64))
                    .context("seek sparse guest memory checkpoint hole")?;
                sparse_bytes += (end - start) as u64;
            } else {
                writer
                    .write_all(&buf[start..end])
                    .context("write guest memory checkpoint")?;
                data_bytes += (end - start) as u64;
            }
            start = end;
        }
        offset += len as u64;
        if offset >= next_progress || offset == memory.size() {
            tracing::info!(
                target: "suspend",
                op = "kvm_write_checkpoint_memory",
                copied_bytes = offset,
                total_bytes = memory.size(),
                data_bytes,
                sparse_bytes,
                "checkpoint memory copy progress"
            );
            while next_progress <= offset {
                next_progress += CHECKPOINT_PROGRESS_INTERVAL;
            }
        }
    }

    writer.flush().context("flush checkpoint")?;
    writer
        .get_ref()
        .set_len(memory_end)
        .context("set sparse checkpoint logical length")?;
    writer.get_ref().sync_all().context("sync checkpoint temp file")?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn validate_header(
    header: &CheckpointHeader,
    ram_bytes: u64,
    vcpu_count: u32,
    mmio_device_count: u32,
) -> Result<VcpuLayout> {
    let Some(layout) = VcpuLayout::of(header.version) else {
        bail!(
            "unsupported KVM checkpoint version: got {}, expected {}",
            header.version,
            VERSION
        );
    };
    if header.arch != arch_tag() {
        bail!("KVM checkpoint architecture does not match this host");
    }
    if header.ram_bytes != ram_bytes {
        bail!(
            "checkpoint RAM size mismatch: checkpoint={}, vm={}",
            header.ram_bytes,
            ram_bytes
        );
    }
    if header.vcpu_count != vcpu_count {
        bail!(
            "checkpoint vCPU count mismatch: checkpoint={}, vm={}",
            header.vcpu_count,
            vcpu_count
        );
    }
    if header.mmio_device_count != mmio_device_count {
        bail!(
            "checkpoint MMIO device count mismatch: checkpoint={}, vm={}",
            header.mmio_device_count,
            mmio_device_count
        );
    }
    if header.vcpu_state_len != layout.state_len {
        bail!(
            "checkpoint vCPU state size mismatch: checkpoint={}, expected={}",
            header.vcpu_state_len,
            layout.state_len
        );
    }
    Ok(layout)
}

#[cfg(target_arch = "x86_64")]
fn write_vcpu_snapshot(writer: &mut impl Write, snapshot: &VcpuSnapshot) -> Result<()> {
    writer
        .write_all(&snapshot.id.to_le_bytes())
        .context("write checkpoint vCPU id")?;
    write_pod(writer, &snapshot.regs).context("write checkpoint vCPU regs")?;
    write_pod(writer, &snapshot.sregs).context("write checkpoint vCPU sregs")?;
    write_pod(writer, &snapshot.mp_state).context("write checkpoint vCPU mp_state")?;
    if snapshot.msrs.len() > CHECKPOINT_MSR_SLOTS {
        bail!(
            "checkpoint vCPU MSR count exceeds its slots: {} > {}",
            snapshot.msrs.len(),
            CHECKPOINT_MSR_SLOTS
        );
    }
    writer
        .write_all(&(snapshot.msrs.len() as u32).to_le_bytes())
        .context("write checkpoint vCPU MSR count")?;
    for entry in &snapshot.msrs {
        write_pod(writer, entry).context("write checkpoint vCPU MSR entry")?;
    }
    for _ in snapshot.msrs.len()..CHECKPOINT_MSR_SLOTS {
        write_pod(writer, &KvmMsrEntry::default()).context("write checkpoint vCPU MSR padding")?;
    }
    write_pod(writer, &snapshot.lapic).context("write checkpoint vCPU LAPIC state")?;
    write_pod(writer, &snapshot.events).context("write checkpoint vCPU events")?;
    write_pod(writer, &snapshot.debugregs).context("write checkpoint vCPU debug registers")?;
    write_pod(writer, &snapshot.fpu).context("write checkpoint vCPU FPU state")?;
    write_pod(writer, &snapshot.xcrs).context("write checkpoint vCPU XCR state")?;
    write_pod(writer, &snapshot.xsave).context("write checkpoint vCPU XSAVE state")?;
    let pointer = snapshot.shadow_stack_pointer;
    writer
        .write_all(&u32::from(pointer.is_some()).to_le_bytes())
        .and_then(|()| writer.write_all(&pointer.unwrap_or_default().to_le_bytes()))
        .context("write checkpoint vCPU shadow stack pointer")?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_shadow_stack_pointer(reader: &mut impl Read) -> Result<Option<u64>> {
    let mut present = [0u8; 4];
    let mut value = [0u8; 8];
    reader.read_exact(&mut present)?;
    reader.read_exact(&mut value)?;
    match u32::from_le_bytes(present) {
        0 => Ok(None),
        1 => Ok(Some(u64::from_le_bytes(value))),
        other => bail!("invalid presence flag {other}"),
    }
}

#[cfg(target_arch = "x86_64")]
fn read_vcpu_snapshot(reader: &mut impl Read, expected_id: u32, layout: VcpuLayout) -> Result<VcpuSnapshot> {
    let mut id_bytes = [0u8; 4];
    reader.read_exact(&mut id_bytes).context("read checkpoint vCPU id")?;
    let id = u32::from_le_bytes(id_bytes);
    if id != expected_id {
        bail!("checkpoint vCPU id out of order: got {id}, expected {expected_id}");
    }
    let snapshot = VcpuSnapshot {
        id,
        regs: read_pod(reader).context("read checkpoint vCPU regs")?,
        sregs: read_pod(reader).context("read checkpoint vCPU sregs")?,
        mp_state: read_pod(reader).context("read checkpoint vCPU mp_state")?,
        msrs: {
            let mut count_bytes = [0u8; 4];
            reader
                .read_exact(&mut count_bytes)
                .context("read checkpoint vCPU MSR count")?;
            let count = u32::from_le_bytes(count_bytes) as usize;
            if count > layout.msr_slots {
                bail!(
                    "checkpoint vCPU MSR count exceeds its slots: {} > {}",
                    count,
                    layout.msr_slots
                );
            }
            let mut entries = Vec::with_capacity(count);
            for i in 0..layout.msr_slots {
                let entry: KvmMsrEntry = read_pod(reader).context("read checkpoint vCPU MSR entry")?;
                if i < count {
                    entries.push(entry);
                }
            }
            entries
        },
        lapic: read_pod(reader).context("read checkpoint vCPU LAPIC state")?,
        events: read_pod(reader).context("read checkpoint vCPU events")?,
        debugregs: read_pod(reader).context("read checkpoint vCPU debug registers")?,
        fpu: read_pod(reader).context("read checkpoint vCPU FPU state")?,
        xcrs: read_pod(reader).context("read checkpoint vCPU XCR state")?,
        xsave: read_pod(reader).context("read checkpoint vCPU XSAVE state")?,
        shadow_stack_pointer: if layout.carries_cet {
            read_shadow_stack_pointer(reader).context("read checkpoint vCPU shadow stack pointer")?
        } else {
            None
        },
    };
    // Resuming it would crash the guest on its first use of the lost registers.
    if !layout.carries_cet && snapshot.sregs.cr4 & CR4_CET != 0 {
        bail!("this checkpoint was saved by an older Capsem without the guest's CET registers and cannot be resumed");
    }
    Ok(snapshot)
}

#[cfg(target_arch = "x86_64")]
fn write_vm_snapshot(writer: &mut impl Write, snapshot: &VmSnapshot) -> Result<()> {
    for irqchip in &snapshot.irqchips {
        write_pod(writer, irqchip).context("write checkpoint IRQCHIP state")?;
    }
    write_pod(writer, &snapshot.pit2).context("write checkpoint PIT state")?;
    write_pod(writer, &snapshot.clock).context("write checkpoint KVM clock state")?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_vm_snapshot(reader: &mut impl Read) -> Result<VmSnapshot> {
    Ok(VmSnapshot {
        irqchips: [
            read_pod(reader).context("read checkpoint PIC master state")?,
            read_pod(reader).context("read checkpoint PIC slave state")?,
            read_pod(reader).context("read checkpoint IOAPIC state")?,
        ],
        pit2: read_pod(reader).context("read checkpoint PIT state")?,
        clock: read_pod(reader).context("read checkpoint KVM clock state")?,
    })
}

#[cfg(target_arch = "x86_64")]
fn write_mmio_device_snapshot(writer: &mut impl Write, snapshot: &MmioDeviceSnapshot) -> Result<()> {
    writer
        .write_all(&snapshot.slot.to_le_bytes())
        .context("write checkpoint MMIO slot")?;
    write_u32(writer, snapshot.transport.device_type).context("write checkpoint MMIO device type")?;
    ensure_device_state_len(snapshot.transport.device_state.len())?;
    write_u32(writer, snapshot.transport.device_state.len() as u32)
        .context("write checkpoint MMIO device state length")?;
    writer
        .write_all(&snapshot.transport.device_state)
        .context("write checkpoint MMIO device state")?;
    write_u32(writer, snapshot.transport.status).context("write checkpoint MMIO status")?;
    write_u32(writer, snapshot.transport.features_sel).context("write checkpoint MMIO features_sel")?;
    write_u64(writer, snapshot.transport.driver_features).context("write checkpoint MMIO driver_features")?;
    write_u32(writer, snapshot.transport.driver_features_sel).context("write checkpoint MMIO driver_features_sel")?;
    write_u32(writer, snapshot.transport.queue_sel).context("write checkpoint MMIO queue_sel")?;
    write_u32(writer, snapshot.transport.interrupt_status).context("write checkpoint MMIO interrupt_status")?;
    write_u32(writer, snapshot.transport.config_generation).context("write checkpoint MMIO config_generation")?;
    writer
        .write_all(&[u8::from(snapshot.transport.activated)])
        .context("write checkpoint MMIO activated")?;
    write_u32(writer, snapshot.transport.queues.len() as u32).context("write checkpoint MMIO queue count")?;
    for queue in &snapshot.transport.queues {
        write_queue_snapshot(writer, queue)?;
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_mmio_device_snapshot(reader: &mut impl Read) -> Result<MmioDeviceSnapshot> {
    read_mmio_device_snapshot_with_budget(reader, MAX_TOTAL_DEVICE_STATE_BYTES)
}

#[cfg(target_arch = "x86_64")]
fn read_mmio_device_snapshot_with_budget(
    reader: &mut impl Read,
    remaining_device_state: usize,
) -> Result<MmioDeviceSnapshot> {
    let slot = read_u32(reader).context("read checkpoint MMIO slot")?;
    let device_type = read_u32(reader).context("read checkpoint MMIO device type")?;
    let device_state_len = read_u32(reader).context("read checkpoint MMIO device state length")? as usize;
    ensure_device_state_len(device_state_len)?;
    if device_state_len > remaining_device_state {
        bail!("checkpoint total device state exceeds limit");
    }
    let mut device_state = vec![0u8; device_state_len];
    reader
        .read_exact(&mut device_state)
        .context("read checkpoint MMIO device state")?;
    let status = read_u32(reader).context("read checkpoint MMIO status")?;
    let features_sel = read_u32(reader).context("read checkpoint MMIO features_sel")?;
    let driver_features = read_u64(reader).context("read checkpoint MMIO driver_features")?;
    let driver_features_sel = read_u32(reader).context("read checkpoint MMIO driver_features_sel")?;
    let queue_sel = read_u32(reader).context("read checkpoint MMIO queue_sel")?;
    let interrupt_status = read_u32(reader).context("read checkpoint MMIO interrupt_status")?;
    let config_generation = read_u32(reader).context("read checkpoint MMIO config_generation")?;
    let activated = read_bool(reader, "MMIO activated")?;
    let queue_count = read_u32(reader).context("read checkpoint MMIO queue count")?;
    if queue_count as usize > MAX_QUEUES_PER_DEVICE {
        bail!("checkpoint MMIO queue count exceeds limit: {queue_count}");
    }
    let mut queues = Vec::with_capacity(queue_count as usize);
    for _ in 0..queue_count {
        queues.push(read_queue_snapshot(reader)?);
    }
    Ok(MmioDeviceSnapshot {
        slot,
        transport: VirtioMmioSnapshot {
            device_type,
            device_state,
            status,
            features_sel,
            driver_features,
            driver_features_sel,
            queue_sel,
            queues,
            interrupt_status,
            config_generation,
            activated,
        },
    })
}

#[cfg(target_arch = "x86_64")]
fn write_queue_snapshot(writer: &mut impl Write, queue: &QueueSnapshot) -> Result<()> {
    write_u16(writer, queue.num)?;
    writer.write_all(&[u8::from(queue.ready)])?;
    write_u32(writer, queue.desc_lo)?;
    write_u32(writer, queue.desc_hi)?;
    write_u32(writer, queue.driver_lo)?;
    write_u32(writer, queue.driver_hi)?;
    write_u32(writer, queue.device_lo)?;
    write_u32(writer, queue.device_hi)?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_queue_snapshot(reader: &mut impl Read) -> Result<QueueSnapshot> {
    let num = read_u16(reader)?;
    let ready = read_bool(reader, "MMIO queue ready")?;
    Ok(QueueSnapshot {
        num,
        ready,
        desc_lo: read_u32(reader)?,
        desc_hi: read_u32(reader)?,
        driver_lo: read_u32(reader)?,
        driver_hi: read_u32(reader)?,
        device_lo: read_u32(reader)?,
        device_hi: read_u32(reader)?,
    })
}

#[cfg(target_arch = "x86_64")]
fn ensure_device_state_len(len: usize) -> Result<()> {
    if len > MAX_DEVICE_STATE_BYTES {
        bail!("checkpoint MMIO device state length exceeds limit: {len}");
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_bool(reader: &mut impl Read, field: &str) -> Result<bool> {
    let mut byte = [0u8; 1];
    reader.read_exact(&mut byte)?;
    match byte[0] {
        0 => Ok(false),
        1 => Ok(true),
        value => bail!("invalid checkpoint boolean for {field}: {value}"),
    }
}

#[cfg(target_arch = "x86_64")]
fn write_u16(writer: &mut impl Write, value: u16) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn write_u32(writer: &mut impl Write, value: u32) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn write_u64(writer: &mut impl Write, value: u64) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_u16(reader: &mut impl Read) -> Result<u16> {
    let mut bytes = [0u8; 2];
    reader.read_exact(&mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

#[cfg(target_arch = "x86_64")]
fn read_u32(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

#[cfg(target_arch = "x86_64")]
fn read_u64(reader: &mut impl Read) -> Result<u64> {
    let mut bytes = [0u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(target_arch = "x86_64")]
fn write_pod<T>(writer: &mut impl Write, value: &T) -> Result<()> {
    let bytes = unsafe { std::slice::from_raw_parts(value as *const T as *const u8, std::mem::size_of::<T>()) };
    writer.write_all(bytes)?;
    Ok(())
}

#[cfg(target_arch = "x86_64")]
fn read_pod<T: Copy>(reader: &mut impl Read) -> Result<T> {
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let bytes = unsafe { std::slice::from_raw_parts_mut(value.as_mut_ptr() as *mut u8, std::mem::size_of::<T>()) };
    reader.read_exact(bytes)?;
    Ok(unsafe { value.assume_init() })
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "checkpoint".into());
    name.push(format!(".tmp.{}", std::process::id()));
    path.with_file_name(name)
}

const fn arch_tag() -> [u8; 4] {
    #[cfg(target_arch = "x86_64")]
    {
        *b"x64\0"
    }
    #[cfg(target_arch = "aarch64")]
    {
        *b"arm\0"
    }
}

#[cfg(test)]
mod tests;
