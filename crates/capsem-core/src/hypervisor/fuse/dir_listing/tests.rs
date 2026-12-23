use super::*;

#[test]
fn entries_round_trip_from_any_offset() {
    let mut listing = DirListing::default();
    for (index, name) in [&b"."[..], b"..", b"alpha", b"b"].iter().enumerate() {
        listing.push(name, index as u64, 8, usize::MAX).unwrap();
    }
    listing.shrink();
    let names = |start| listing.iter_from(start).map(|e| e.name.to_vec()).collect::<Vec<_>>();
    assert_eq!(names(0), [&b"."[..], b"..", b"alpha", b"b"]);
    assert_eq!(names(2), [&b"alpha"[..], b"b"]);
    assert!(names(4).is_empty());
    assert!(
        names(usize::MAX).is_empty(),
        "a guest offset past the end is not a panic"
    );
}

#[test]
fn push_refuses_at_the_budget_and_leaves_the_listing_unchanged() {
    let mut listing = DirListing::default();
    let one = ENTRY_BYTES + 3;
    listing.push(b"abc", 1, 8, one).unwrap();
    assert_eq!(listing.charged_bytes(), one);
    assert_eq!(listing.push(b"d", 2, 8, one), Err(DirBudgetExceeded));
    assert_eq!((listing.len(), listing.charged_bytes()), (1, one));
}
