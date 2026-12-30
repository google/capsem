use super::*;

#[test]
fn ioctl_numbers() {
    assert_eq!(KVM_GET_MSR_INDEX_LIST, 0xC004_AE02);
    assert_eq!(KVM_GET_MSRS, 0xC008_AE88);
    assert_eq!(KVM_SET_MSRS, 0x4008_AE89);
    assert_eq!(GUEST_SHADOW_STACK_POINTER, 0x2030_0003_0000_0000);
}

fn vcpu() -> Option<(super::super::VmFd, VcpuFd)> {
    if std::env::var_os("CAPSEM_SKIP_KVM_TESTS").is_some() {
        return None;
    }
    let vm = KvmFd::open().ok()?.create_vm().unwrap();
    vm.create_irqchip().unwrap();
    let vcpu = vm.create_vcpu(0).unwrap();
    Some((vm, vcpu))
}

const NO_SUCH_MSR: u32 = 0x1234_5678;

#[test]
fn a_register_the_host_lacks_does_not_hide_the_ones_behind_it() {
    let Some((_vm, vcpu)) = vcpu() else { return };
    let indexes = [0x174, NO_SUCH_MSR, 0x175, NO_SUCH_MSR, NO_SUCH_MSR, 0x176, NO_SUCH_MSR];
    let read = vcpu.read_known_msrs(&indexes).unwrap();
    assert_eq!(
        read.iter().map(|entry| entry.index).collect::<Vec<_>>(),
        [0x174, 0x175, 0x176]
    );
}

#[test]
fn a_checkpoint_saves_each_listed_register_once_and_no_hyper_v_one() {
    let Some((_vm, vcpu)) = vcpu() else { return };
    let saved = &vcpu.checkpoint_msrs;
    let listed = KvmFd::open().unwrap().msr_index_list().unwrap();
    assert!(saved.starts_with(ORDERED_MSRS));
    assert!(listed
        .iter()
        .all(|index| saved.contains(index) != HYPER_V_MSRS.contains(index)));
    let unique: std::collections::BTreeSet<_> = saved.iter().collect();
    assert_eq!(unique.len(), saved.len());
}

#[test]
fn a_register_that_cannot_be_restored_is_named() {
    let Some((_vm, vcpu)) = vcpu() else { return };
    let entry = KvmMsrEntry {
        index: NO_SUCH_MSR,
        reserved: 0,
        data: 7,
    };
    let error = vcpu.restore_msrs(&[entry]).unwrap_err().to_string();
    assert!(error.contains("0x12345678=0x7"), "{error}");
}
