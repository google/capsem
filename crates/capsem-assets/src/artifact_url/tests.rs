use super::*;

const REMOTE: &str = "https://release.capsem.org/assets/stable/manifest.json?v=1#top";
const LOCAL: &str = "file:///tmp/dist/assets/stable/manifest.json";

#[test]
fn a_remote_channel_never_names_a_local_file() {
    for channel in [REMOTE, "http://127.0.0.1:8080/assets/stable/manifest.json"] {
        for artifact in [
            "file:///etc/passwd",
            "FILE:///etc/passwd",
            "file:/etc/passwd",
            " file:///etc/passwd",
            "file\t:///etc/passwd",
        ] {
            assert!(
                resolve_release_channel_artifact_url(channel, artifact).is_err(),
                "{channel} accepted {artifact:?}"
            );
        }
    }
}

#[test]
fn only_fetchable_schemes_and_non_empty_references_resolve() {
    for artifact in ["", "  ", "ftp://example.com/kernel", "javascript:alert(1)", "data:,x"] {
        assert!(
            resolve_release_channel_artifact_url(REMOTE, artifact).is_err(),
            "{artifact:?}"
        );
    }
    assert!(resolve_release_channel_artifact_url("not a url", "/runtime/v1/kernel").is_err());
}

#[test]
fn references_resolve_like_links_on_the_channel_site() {
    for (channel, artifact, expected) in [
        (REMOTE, "https://github.com/p.deb", "https://github.com/p.deb"),
        (REMOTE, "http://127.0.0.1:48761/p.deb", "http://127.0.0.1:48761/p.deb"),
        (
            REMOTE,
            "/runtime/v1/kernel",
            "https://release.capsem.org/runtime/v1/kernel",
        ),
        (REMOTE, "kernel", "https://release.capsem.org/assets/stable/kernel"),
        (LOCAL, "/runtime/v1/kernel", "file:///tmp/dist/runtime/v1/kernel"),
        (LOCAL, "file:///tmp/kernel", "file:///tmp/kernel"),
        (LOCAL, "https://github.com/p.deb", "https://github.com/p.deb"),
        ("file:///tmp/manifest.json", "/tmp/kernel", "file:///tmp/kernel"),
    ] {
        assert_eq!(
            resolve_release_channel_artifact_url(channel, artifact).unwrap(),
            expected,
            "{channel} {artifact}"
        );
    }
}
