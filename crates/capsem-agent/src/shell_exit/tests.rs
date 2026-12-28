use super::*;

#[test]
fn only_a_sandbox_without_an_image_ends_with_its_shell() {
    let env = |value: &str| {
        vec![
            ("TERM".to_string(), "xterm".to_string()),
            (WORKLOAD_ENV.into(), value.into()),
        ]
    };
    assert!(ends_sandbox_with(&[], false));
    assert!(ends_sandbox_with(&env(""), false));
    assert!(!ends_sandbox_with(&env("1"), false), "the image is still being set up");
    assert!(!ends_sandbox_with(&[], true), "an image was added later");
}
