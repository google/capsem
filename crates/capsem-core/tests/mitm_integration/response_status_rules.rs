//! A rule on `http.status` holds for every response, not only those of a model.

use super::http_framing::exchange;

fn get(port: u16) -> Vec<u8> {
    format!("GET /page HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").into_bytes()
}

fn rule(action: &str, condition: &str) -> String {
    format!("[profiles.rules.on_status]\nname = \"on_status\"\naction = \"{action}\"\nmatch = '{condition}'\n")
}

#[tokio::test]
async fn a_status_rule_stops_the_response_it_names() {
    for (action, condition) in [
        ("block", r#"http.status == "200""#),
        ("block", r#"http.path == "/page" && http.status == "200""#),
        // Nobody is there to answer, so an ask refuses.
        ("ask", r#"http.status == "200""#),
    ] {
        let (response, upstream) = exchange(&rule(action, condition), get).await;
        assert!(upstream.is_some(), "the status is known only once the server answered");
        assert!(response.starts_with("HTTP/1.1 403"), "{action} {condition}: {response}");
        assert!(response.contains("on_status"), "the refusal names the rule: {response}");
    }
}

#[tokio::test]
async fn a_status_rule_leaves_other_responses_alone() {
    for condition in [
        r#"http.status == "500""#,
        r#"http.host == "elsewhere.example" && http.status == "200""#,
        r#"http.status == "200" && http.body.contains("not in the answer")"#,
    ] {
        let (response, _) = exchange(&rule("block", condition), get).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{condition}: {response}");
    }
}
