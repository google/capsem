use super::*;

fn authorization() -> HttpCredentialPlacement {
    HttpCredentialPlacement::Header("authorization".into())
}

#[test]
fn operator_can_bind_an_unlisted_https_service() {
    let binding = HttpCredentialBinding::new("https://tickets.example", authorization()).unwrap();
    let target = Url::parse("https://tickets.example:443/api/issues?q=open").unwrap();
    assert!(binding.permits(&target, &authorization()));
}

#[test]
fn a_binding_is_exact_for_origin_and_placement() {
    let binding = HttpCredentialBinding::new("https://tickets.example", authorization()).unwrap();
    for destination in [
        "http://tickets.example/api/issues",
        "https://tickets.example:8443/api/issues",
        "https://other.example/api/issues",
        "https://team.tickets.example/api/issues",
    ] {
        let target = Url::parse(destination).unwrap();
        assert!(!binding.permits(&target, &authorization()));
    }
    let target = Url::parse("https://tickets.example/api/issues").unwrap();
    assert!(!binding.permits(&target, &HttpCredentialPlacement::Query("authorization".into())));
}

#[test]
fn an_origin_must_be_https_and_contain_only_the_service_authority() {
    for origin in [
        "http://tickets.example",
        "https://operator@tickets.example",
        "https://tickets.example/api",
        "https://tickets.example/?q=open",
        "https://tickets.example/#status",
        "https://tickets.example/api/..",
    ] {
        assert!(HttpCredentialBinding::new(origin, authorization()).is_err(), "{origin}");
    }
}
