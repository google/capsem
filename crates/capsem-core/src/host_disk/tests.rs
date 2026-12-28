use super::*;

fn reserve() -> DiskReserve {
    DiskReserve::from_settings(&VmSettings::default())
}

/// A 1 TiB volume: the default reserve is 5 GiB.
fn free(available_bytes: u64) -> FilesystemSpace {
    FilesystemSpace {
        total_bytes: 1024 * GIB,
        free_bytes: available_bytes,
        available_bytes,
    }
}

fn vm(name: &str) -> VmGeneration {
    (name.into(), uuid::Uuid::from_u128(name.len() as u128))
}

#[test]
fn reserve_is_the_smaller_of_size_and_share_and_ignores_nonsense() {
    assert_eq!(reserve().bytes(1024 * GIB), 5 * GIB);
    assert_eq!(reserve().bytes(20 * GIB), 20 * GIB / 100 * 5);
    assert_eq!(reserve().write_floor(1024 * GIB), 5 * GIB / 2);
    let zero = DiskReserve::from_settings(&VmSettings {
        disk_reserve_gb: Some(0),
        disk_reserve_percent: Some(0),
        disk_check_secs: Some(0),
        ..VmSettings::default()
    });
    assert_eq!(zero.bytes(1024 * GIB), GIB, "the guard cannot be configured away");
    assert_eq!(zero.check_interval, Duration::from_secs(1));
}

#[test]
fn plentiful_space_never_measures_and_checks_speed_up_near_the_reserve() {
    let mut guard = HostDiskGuard::default();
    let plenty = guard.observe(&reserve(), free(500 * GIB));
    assert_eq!(
        plenty,
        Check {
            below_reserve: false,
            measure: false,
            next: Duration::from_secs(10)
        }
    );
    let closer = guard.observe(&reserve(), free(13 * GIB));
    assert_eq!(closer.next, Duration::from_secs(1), "8 GiB at 4 GiB/s, halved");
    assert_eq!(guard.observe(&reserve(), free(5 * GIB)).next, MIN_CHECK_INTERVAL);
    assert!(guard.observe(&reserve(), free(5 * GIB - 1)).below_reserve);
}

#[test]
fn a_small_but_steady_volume_is_measured_once_until_space_falls() {
    let mut guard = HostDiskGuard::default();
    assert!(guard.observe(&reserve(), free(12 * GIB)).measure);
    for _ in 0..5 {
        assert!(!guard.observe(&reserve(), free(12 * GIB)).measure);
    }
    assert!(!guard.observe(&reserve(), free(15 * GIB)).measure);
    assert!(
        guard.observe(&reserve(), free(14 * GIB)).measure,
        "a fall counts from the highest free space since"
    );
}

#[test]
fn the_fastest_grower_is_chosen_over_a_larger_idle_vm() {
    let mut guard = HostDiskGuard::default();
    let start = Instant::now();
    let before = [(vm("idle"), 500 * GIB), (vm("slow"), GIB), (vm("faster"), 0)];
    assert_eq!(guard.judge(false, &before, start), None);
    let after = [
        (vm("idle"), 500 * GIB),
        (vm("slow"), GIB + 20 * MIB),
        (vm("faster"), 300 * MIB),
    ];
    let later = start + Duration::from_secs(2);
    assert_eq!(
        guard.judge(true, &after, later),
        Some(GrowingVm {
            vm: vm("faster"),
            grown_bytes: 300 * MIB,
            over: Duration::from_secs(2)
        })
    );
    // The stop frees nothing at once; nobody else is stopped for old growth.
    let remaining = &after[..2];
    assert_eq!(guard.judge(true, remaining, later + Duration::from_secs(1)), None);
}

#[test]
fn no_vm_is_stopped_when_the_host_itself_fills_the_disk() {
    let mut guard = HostDiskGuard::default();
    let start = Instant::now();
    let steady = [(vm("a"), 100 * GIB), (vm("bb"), GIB)];
    for second in 0..300 {
        let shrinking = [(vm("a"), 100 * GIB - second * MIB), (vm("bb"), GIB + second * 1024)];
        let measured = if second % 2 == 0 { &steady } else { &shrinking };
        assert_eq!(guard.judge(true, measured, start + Duration::from_secs(second)), None);
    }
}

#[test]
fn slow_growth_below_the_reserve_adds_up() {
    let mut guard = HostDiskGuard::default();
    let start = Instant::now();
    let stopped = (0..60).find(|second| {
        guard
            .judge(true, &[(vm("a"), second * MIB)], start + Duration::from_secs(*second))
            .is_some()
    });
    assert_eq!(stopped, Some(16));
}

#[test]
fn growth_across_a_restart_or_a_stale_sample_is_not_counted() {
    let mut guard = HostDiskGuard::default();
    let start = Instant::now();
    guard.judge(false, &[(vm("a"), 0)], start);
    let resumed = ("a".to_string(), uuid::Uuid::from_u128(99));
    assert_eq!(
        guard.judge(true, &[(resumed.clone(), GIB)], start + LOW_CHECK_INTERVAL),
        None
    );

    // Space was freed in between, so checks stopped.
    assert!(!guard.observe(&reserve(), free(12 * GIB)).below_reserve);
    let stale = start + SAMPLE_LIFETIME + Duration::from_secs(5);
    assert_eq!(guard.judge(true, &[(resumed.clone(), 2 * GIB)], stale), None);
    assert!(guard
        .judge(true, &[(resumed, 3 * GIB)], stale + LOW_CHECK_INTERVAL)
        .is_some());
}

#[test]
fn launches_resume_only_with_a_margin_above_the_reserve() {
    let mut guard = HostDiskGuard::default();
    let reserve = reserve();
    assert!(!guard.refuses_launch(&reserve, free(5 * GIB)));
    assert!(guard.refuses_launch(&reserve, free(5 * GIB - 1)));
    assert!(guard.refuses_launch(&reserve, free(5 * GIB + 100 * MIB)));
    assert!(!guard.refuses_launch(&reserve, free(5 * GIB + 512 * MIB)));
    assert!(!guard.refuses_launch(&reserve, free(5 * GIB)));
}

#[test]
fn slow_measurement_spaces_out_the_checks() {
    let check = HostDiskGuard::default().observe(&reserve(), free(GIB));
    assert_eq!(next_check(check, Duration::from_millis(10)), LOW_CHECK_INTERVAL);
    assert_eq!(next_check(check, Duration::from_secs(3)), Duration::from_secs(12));
}

/// Measuring for 13 s spaces the checks 65 s apart, further than a sample
/// used to live, so a guest that made measuring slow was never judged.
#[test]
fn a_vm_that_is_slow_to_measure_is_still_stopped() {
    let mut guard = HostDiskGuard::default();
    let measuring = Duration::from_secs(13);
    let mut now = Instant::now();
    let stopped = (0..5).find(|round| {
        let check = guard.observe(&reserve(), free(GIB));
        now += measuring;
        let chosen = guard.judge(check.below_reserve, &[(vm("filler"), round * GIB)], now);
        now += next_check(check, measuring);
        chosen.is_some()
    });
    assert_eq!(stopped, Some(1), "the second measurement shows the growth");
}
