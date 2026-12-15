//! Exercise the GTK dependency actually selected for the Linux tray.
#![cfg(target_os = "linux")]

use gtk::glib::{prelude::*, Variant};

#[test]
fn variant_string_iterator_reads_both_ends_and_borrowed_utf8() {
    let values = ["", "skip", "crème", "東京", "skip", "end"];
    let array = Variant::array_from_iter::<String>(values.iter().map(ToVariant::to_variant));
    let mut strings = array.array_iter_str().unwrap();
    assert_eq!(strings.next(), Some(""));
    assert_eq!(strings.next_back(), Some("end"));
    let middle = strings.nth(1);
    assert_eq!(strings.nth_back(1), Some("東京"));
    assert_eq!(strings.next(), None);
    assert_eq!(middle, Some("crème"));
    assert_eq!(array.array_iter_str().unwrap().last(), Some("end"));
}
