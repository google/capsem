use super::*;
use axum::http::Method;

#[test]
fn every_row_is_unique_and_absent_rows_are_refused() {
    for (index, (method, path, _)) in ROUTES.iter().enumerate() {
        assert!(
            !ROUTES[..index].iter().any(|(m, p, _)| m == method && p == path),
            "{method} {path}"
        );
    }
    assert!(classify(&Method::GET, None).is_none());
    assert!(classify(&Method::HEAD, Some("/vms/list")).is_none());
    assert!(classify(&Method::GET, Some("/vms/{id}/not-registered")).is_none());
}

#[test]
fn only_reviewed_routes_have_a_delegated_scope() {
    let delegated: Vec<_> = ROUTES
        .iter()
        .filter(|(_, _, access)| *access != Access::Operator)
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect();
    for forbidden in [
        "approve",
        "asks",
        "promote",
        "apply",
        "settings",
        "corp",
        "inject",
        "login",
        "grants",
        "fork",
        "exposures",
        "networks",
        "images",
        "purge",
        "stream",
        "host-logs",
        "triage",
        "panics",
        "internal",
    ] {
        assert!(
            !delegated.iter().any(|route| route.contains(forbidden)),
            "{forbidden}: {delegated:?}"
        );
    }
    assert!(!delegated.iter().any(|route| route == "POST /agent-access"));
    assert!(!delegated.iter().any(|route| route == "DELETE /agent-access/{id}"));
}
