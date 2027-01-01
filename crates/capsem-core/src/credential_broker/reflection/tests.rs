use super::*;

fn replaced(input: &str) -> String {
    let secrets = Reflections::new([("s%2Fcret\\x", "REF")]);
    String::from_utf8(secrets.replace(input.as_bytes(), true).0).unwrap()
}

#[test]
fn a_secret_that_holds_escape_characters_is_found_raw_and_escaped() {
    assert_eq!(replaced("<s%2Fcret\\x>"), "<REF>");
    assert_eq!(replaced("<s%252Fcret%5Cx>"), "<REF>");
    assert_eq!(replaced(r"<s\u00252Fcret\\x>"), "<REF>");
    // This is the escaped form of another text.
    assert_eq!(replaced("<s/cret\\x>"), "<s/cret\\x>");
}

#[test]
fn bytes_that_are_not_text_are_kept_around_a_secret() {
    let secrets = Reflections::new([("secret", "REF")]);
    let (output, covered) = secrets.replace(b"\xff\x00secret\xfe", true);
    assert_eq!(output, b"\xff\x00REF\xfe");
    assert_eq!(covered, 9);
}

#[test]
fn a_non_ascii_secret_is_found_raw_and_percent_encoded() {
    let secrets = Reflections::new([("clé", "REF")]);
    for reflected in ["clé", "cl%C3%A9", "cl%c3%a9"] {
        assert_eq!(secrets.replace(reflected.as_bytes(), true).0, b"REF", "{reflected}");
    }
}

#[test]
fn only_what_may_start_a_secret_is_left_for_later() {
    let secrets = Reflections::new([("secret", "REF")]);
    assert_eq!(secrets.replace(b"a secret, a se", false), (b"a REF, a ".to_vec(), 12));
    assert_eq!(secrets.replace(b"nothing &amp; here", false).1, 18);
    assert_eq!(secrets.replace(b"escape &#1", false).1, 7);
}

#[test]
fn nothing_is_replaced_without_a_secret() {
    for secrets in [Reflections::new([]), Reflections::new([("", "REF")])] {
        assert_eq!(secrets.replace(b"a%20b", false), (b"a%20b".to_vec(), 5));
    }
}
