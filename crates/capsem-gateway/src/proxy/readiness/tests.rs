use super::*;

#[test]
fn approved_timeout_domain_is_preserved_without_overflow() {
    for (seconds, total) in [(0, 830_u64), (600, 1430), (u32::MAX, 4_294_968_125)] {
        assert_eq!(preparation_deadline(seconds), Duration::from_secs(total));
    }
}
