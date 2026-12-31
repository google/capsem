use super::*;

fn path_after(mut env: Vec<(String, String)>) -> String {
    activate(&mut env, "/usr/bin:/bin");
    assert!(env.contains(&("VIRTUAL_ENV".into(), VENV_DIR.into())));
    let paths: Vec<_> = env.into_iter().filter(|(key, _)| key == "PATH").collect();
    assert_eq!(paths.len(), 1);
    paths[0].1.clone()
}

#[test]
fn commands_find_the_venv_when_the_host_sends_no_path() {
    assert_eq!(path_after(vec![]), "/root/.venv/bin:/root/.local/bin:/usr/bin:/bin");
}

#[test]
fn a_path_given_to_the_sandbox_is_kept_behind_the_venv() {
    assert_eq!(
        path_after(vec![("PATH".into(), "/opt/bin".into())]),
        "/root/.venv/bin:/opt/bin"
    );
}
