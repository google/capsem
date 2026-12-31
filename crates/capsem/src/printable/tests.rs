use super::{line, text};

#[test]
fn ordinary_text_is_not_touched() {
    let log = "[capsem-init] ready\n\tcafé ☃\n";
    assert!(matches!(text(log), std::borrow::Cow::Borrowed(same) if same == log));
}

#[test]
fn escape_sequences_never_reach_the_terminal() {
    for (guest, shown) in [
        ("\u{1b}[2J\u{1b}[Hwelcome", "welcome"),
        ("\u{1b}[?2004hroot@vm:~# \u{1b}[0;90mhi\u{1b}[0m", "root@vm:~# hi"),
        ("a\u{1b}]52;c;cm0gLXJm\u{7}b", "ab"),
        ("a\u{1b}]0;title\u{1b}\\b", "ab"),
        ("a\u{1b}(Bb\u{1b}cc", "abc"),
        ("a\u{9b}31mb\u{8}\u{7f}\u{0}", "a31mb"),
        ("50%\r100%\r\ndone", "50%\n100%\ndone"),
        ("cut\u{1b}", "cut"),
    ] {
        assert_eq!(text(guest), shown, "{guest:?}");
        assert!(!text(guest).chars().any(|c| c.is_control() && c != '\n'));
    }
}

#[test]
fn an_unfinished_string_cannot_hide_the_rest_of_the_log() {
    assert_eq!(text("\u{1b}]0;x\nKernel panic\u{7}"), "]0;x\nKernel panic");
}

#[test]
fn a_cell_stays_on_its_row() {
    assert_eq!(line("sh -c 'a\nb\tc\u{1b}[1A'"), "sh -c 'a b c'");
}
