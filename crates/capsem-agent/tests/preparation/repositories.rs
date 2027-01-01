//! First checkouts by the real helper and the real Git, from a local upstream.
use super::*;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

const ORIGIN: &str = "https://example.com/approved.git";

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(arguments)
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{arguments:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Fixture {
    _directory: tempfile::TempDir,
    workspace: PathBuf,
    outside: PathBuf,
    path: String,
    commit: String,
}

impl Fixture {
    /// The helper accepts only HTTPS, so its `git` maps the approved address
    /// to a local repository. Everything else is what runs in a sandbox.
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let [upstream, workspace, outside, bin] =
            ["upstream", "workspace", "outside", "bin"].map(|name| directory.path().join(name));
        for path in [&upstream, &workspace, &outside, &bin] {
            std::fs::create_dir(path).unwrap();
        }
        git(&upstream, &["init", "-q"]);
        std::fs::write(upstream.join("AGENTS.md"), "approved instructions").unwrap();
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", "one"]);
        let commit = git(&upstream, &["rev-parse", "HEAD"]);

        let path = std::env::var("PATH").unwrap();
        let wrapper = bin.join("git");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nPATH='{path}' GIT_ALLOW_PROTOCOL=file exec git -c 'url.file://{}.insteadOf={ORIGIN}' \"$@\"\n",
                upstream.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            path: format!("{}:{path}", bin.display()),
            _directory: directory,
            workspace,
            outside,
            commit,
        }
    }

    fn prepare(&self, commit: &str, destination: &str) -> Status {
        let arguments = [
            "--repositories",
            self.workspace.to_str().unwrap(),
            "1",
            ORIGIN,
            commit,
            destination,
            "0",
            "",
            "--",
            "/bin/true",
        ];
        let (child, _output, mut status) = spawn_with_path(&arguments, &self.workspace, &self.path);
        assert_eq!(event(&mut status), Status::Preparing);
        let result = event(&mut status);
        eof(&mut status);
        assert_eq!(
            child.wait_with_output().unwrap().status.success(),
            result == Status::Entrypoint
        );
        result
    }
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn failed(failure: Failure) -> Status {
    Status::Failed { failure }
}

#[test]
fn a_first_clone_checks_out_the_approved_commit_and_a_restart_keeps_the_work_in_it() {
    let fixture = Fixture::new();
    assert_eq!(fixture.prepare(&fixture.commit, "nested/project"), Status::Entrypoint);

    let project = fixture.workspace.join("nested/project");
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), fixture.commit);
    assert_eq!(git(&project, &["config", "remote.origin.url"]), ORIGIN);
    assert_eq!(git(&project, &["status", "--porcelain"]), "");
    assert_eq!(
        names(&fixture.workspace.join("nested")),
        ["project"],
        "nothing is left behind"
    );

    std::fs::write(project.join("AGENTS.md"), "my change").unwrap();
    assert_eq!(fixture.prepare(&fixture.commit, "nested/project"), Status::Entrypoint);
    assert_eq!(std::fs::read_to_string(project.join("AGENTS.md")).unwrap(), "my change");
}

#[test]
fn a_clone_that_fails_leaves_nothing_behind_and_can_be_tried_again() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.prepare(&"0".repeat(40), "project"),
        failed(Failure::RepositoryCheckout)
    );
    assert!(names(&fixture.workspace).is_empty());
    assert_eq!(fixture.prepare(&fixture.commit, "project"), Status::Entrypoint);
}

#[test]
fn a_destination_through_a_symbolic_link_is_refused_and_nothing_is_written_there() {
    for destination in ["link", "link/project"] {
        for target in ["outside", "missing"] {
            let fixture = Fixture::new();
            let target = fixture.outside.with_file_name(target);
            symlink(&target, fixture.workspace.join("link")).unwrap();
            assert_eq!(
                fixture.prepare(&fixture.commit, destination),
                failed(Failure::RepositoryDestination),
                "{destination} -> {}",
                target.display()
            );
            assert!(names(&fixture.outside).is_empty());
            assert!(!fixture.outside.with_file_name("missing").exists());
            assert_eq!(names(&fixture.workspace), ["link"]);
        }
    }
}
