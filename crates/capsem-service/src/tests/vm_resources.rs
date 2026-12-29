//! What size a new VM gets.

use super::*;

/// The settings page offers these three; the service used fixed sizes instead.
#[test]
fn a_new_sandbox_gets_the_size_the_user_set() {
    let settings = capsem_config::VmSettings {
        cpu_count: Some(2),
        ram_gb: Some(6),
        scratch_disk_size_gb: Some(100),
        ..Default::default()
    };
    let resources = resolve_vm_resources(&settings, None, None);
    assert_eq!(
        (resources.cpus, resources.ram_mb, resources.scratch_disk_size_gb),
        (2, 6 * 1024, 100)
    );
}

/// The settings page must show what a sandbox gets when nothing is set.
#[test]
fn the_shown_defaults_are_the_sizes_a_sandbox_gets() {
    use capsem_core::net::policy_config::{resolve_settings, settings_to_vm_settings, SettingsFile};
    let shown = settings_to_vm_settings(&resolve_settings(&SettingsFile::default(), &SettingsFile::default()));
    assert_eq!(
        resolve_vm_resources(&shown, None, None),
        resolve_vm_resources(&Default::default(), None, None)
    );
}

#[test]
fn create_flags_override_the_service_default_resources() {
    let defaults = resolve_vm_resources(&Default::default(), None, None);
    assert_eq!(defaults.cpus, 4);
    assert_eq!(defaults.ram_mb, 12 * 1024);
    assert_eq!(defaults.scratch_disk_size_gb, 64);

    let customized = resolve_vm_resources(&Default::default(), Some(3072), Some(2));
    assert_eq!(customized.cpus, 2);
    assert_eq!(customized.ram_mb, 3072);
    assert_eq!(
        customized.scratch_disk_size_gb, 64,
        "the scratch image size is not a create flag"
    );
}
