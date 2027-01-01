use super::*;
use crate::net::mitm_proxy::hooks::{ConnMeta, HookState};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::Write;
use std::sync::Arc;

fn rewrite() -> CredentialResponseRewrite {
    CredentialResponseRewrite {
        credential_ref: "credential:blake3:safe-reference".into(),
        raw_value: "github/pat/reflection_secret".into(),
    }
}

#[test]
fn rewrites_raw_and_encoded_secrets_across_chunk_boundaries() {
    let hook = CredentialRewriterHook;
    let mut state = HookState::default();
    state.set(CredentialResponseRewrites(vec![rewrite()]));
    let conn = ConnMeta::default();
    let mut ctx = ChunkCtx {
        state: &mut state,
        conn: &conn,
        trace_id: None,
    };
    let mut first = Bytes::from_static(b"before github/pat/reflec");
    let mut second = Bytes::from_static(b"tion_secret and github%2Fpat%2Freflection_secret after");

    hook.on_response_chunk(&mut first, &mut ctx);
    hook.on_response_chunk(&mut second, &mut ctx);
    let tail = hook.take_response_tail(&mut ctx);
    let output = [first, second, tail].concat();
    let output = String::from_utf8(output).unwrap();

    assert_eq!(output.matches("credential:blake3:safe-reference").count(), 2);
    assert!(!output.contains("reflection_secret"));
    assert!(output.starts_with("before "));
    assert!(output.ends_with(" after"));
}

#[test]
fn rewrites_reflected_response_headers() {
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::LOCATION,
        http::HeaderValue::from_static("https://example.test/?token=github/pat/reflection_secret"),
    );
    headers.insert(http::header::CONTENT_LENGTH, http::HeaderValue::from_static("99"));
    headers.insert(http::header::ETAG, http::HeaderValue::from_static("\"stale\""));
    headers.insert("content-digest", http::HeaderValue::from_static("sha-256=:stale:"));
    sanitize_response_headers(&mut headers, &[rewrite()]);
    let location = headers[http::header::LOCATION].to_str().unwrap();
    assert!(location.contains("credential:blake3:safe-reference"));
    assert!(!location.contains("reflection_secret"));
    assert!(!headers.contains_key(http::header::CONTENT_LENGTH));
    assert!(!headers.contains_key(http::header::ETAG));
    assert!(!headers.contains_key("content-digest"));
}

#[test]
fn rewrites_common_encoded_reflection_forms() {
    let rewrite = CredentialResponseRewrite {
        credential_ref: "credential:blake3:safe-reference".into(),
        raw_value: "github pat/reflection_secret".into(),
    };
    for reflected in [
        "github%20pat%2Freflection_secret",
        "github%20pat%2freflection_secret",
        "github+pat%2Freflection_secret",
        r"github pat\/reflection_secret",
    ] {
        let output = rewrite_complete_body(reflected.as_bytes(), std::slice::from_ref(&rewrite));
        assert_eq!(output, b"credential:blake3:safe-reference", "{reflected}");
    }
}

#[test]
fn production_order_decompresses_then_restores_across_stream_chunks() {
    let plaintext = b"before github/pat/reflection_secret after";
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(plaintext).unwrap();
    let compressed = encoder.finish().unwrap();
    let pipeline = super::super::pipeline::Pipeline::builder()
        .register_chunk(Arc::new(super::super::decompression_hook::DecompressionHook::new()))
        .register_chunk(Arc::new(CredentialRewriterHook))
        .build();
    let mut state = HookState::default();
    state.set(super::super::decompression_hook::DecompressionConfig { gzip: true });
    state.set(CredentialResponseRewrites(vec![rewrite()]));
    let conn = ConnMeta::default();
    let mut output = Vec::new();

    for byte in compressed {
        let mut chunk = Bytes::from(vec![byte]);
        pipeline.dispatch_response_chunk(&mut chunk, &mut state, &conn, None);
        output.extend_from_slice(&chunk);
    }
    let end = pipeline.dispatch_response_end(&mut state, &conn, None);
    output.extend_from_slice(&end.tail);

    assert_eq!(
        output, b"before credential:blake3:safe-reference after",
        "the guest-facing decompressed stream must contain only the broker reference"
    );
}

#[test]
fn rewrites_escapes_used_by_json_and_html_encoders() {
    let rewrite = CredentialResponseRewrite {
        credential_ref: "credential:blake3:safe-reference".into(),
        raw_value: "ab/cd+ef==&g'h".into(),
    };
    for reflected in [
        // .NET, Go and PHP write some of these characters as JSON escapes.
        r"ab/cd\u002Bef\u003d\u003D\u0026g\u0027h",
        r"ab\/cd+ef==\u0026g'h",
        // HTML templates differ in base, case and padding.
        "ab&#x2F;cd&#43;ef&#x3D;&#x3d;&amp;g&#039;h",
        "ab&#47;cd+ef==&amp;g&#39;h",
        "ab/cd+ef==&amp;g&apos;h",
        // Every character may be escaped, not only those that need it.
        r"\u0061\u0062\u002f\u0063\u0064\u002b\u0065\u0066\u003d\u003d\u0026\u0067\u0027\u0068",
        "%61%62%2F%63%64%2B%65%66%3D%3D%26%67%27%68",
    ] {
        let output = rewrite_complete_body(format!("<{reflected}>").as_bytes(), std::slice::from_ref(&rewrite));
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "<credential:blake3:safe-reference>",
            "{reflected}"
        );
    }
}

fn through_chunks(body: &[u8], split: usize, rewrites: Vec<CredentialResponseRewrite>) -> (Vec<u8>, Vec<u8>) {
    let hook = CredentialRewriterHook;
    let mut state = HookState::default();
    state.set(CredentialResponseRewrites(rewrites));
    let conn = ConnMeta::default();
    let mut ctx = ChunkCtx {
        state: &mut state,
        conn: &conn,
        trace_id: None,
    };
    let mut first = Bytes::copy_from_slice(&body[..split]);
    let mut second = Bytes::copy_from_slice(&body[split..]);
    hook.on_response_chunk(&mut first, &mut ctx);
    hook.on_response_chunk(&mut second, &mut ctx);
    let tail = hook.take_response_tail(&mut ctx);
    (first.to_vec(), [&second[..], &tail[..]].concat())
}

#[test]
fn an_escaped_secret_is_found_wherever_the_stream_is_cut() {
    let body = br"a github\u002fpat&#x2F;reflection%5Fsecret z";
    for split in 0..=body.len() {
        let (first, rest) = through_chunks(body, split, vec![rewrite()]);
        assert_eq!(
            String::from_utf8([first, rest].concat()).unwrap(),
            "a credential:blake3:safe-reference z",
            "cut at {split}"
        );
    }
}

#[test]
fn a_chunk_that_holds_no_start_of_a_secret_is_not_held_back() {
    let (first, rest) = through_chunks(b"data: one\n\ndata: two\n\n", 11, vec![rewrite()]);
    assert_eq!(first, b"data: one\n\n");
    assert_eq!(rest, b"data: two\n\n");
}

#[test]
fn an_unfinished_secret_at_the_end_is_passed_on_unchanged() {
    for body in [&b"x github/pat/refl"[..], br"x github\u00", b"x github/pat&"] {
        let (first, rest) = through_chunks(body, body.len(), vec![rewrite()]);
        assert_eq!([first, rest].concat(), body);
    }
}

#[test]
fn a_longer_secret_wins_over_one_it_starts_with() {
    let short = CredentialResponseRewrite {
        credential_ref: "SHORT".into(),
        raw_value: "token-abc".into(),
    };
    let long = CredentialResponseRewrite {
        credential_ref: "LONG".into(),
        raw_value: "token-abc==".into(),
    };
    let body = b"token-abc== token-abc= token-abc";
    for split in 0..=body.len() {
        let (first, rest) = through_chunks(body, split, vec![short.clone(), long.clone()]);
        assert_eq!(
            String::from_utf8([first, rest].concat()).unwrap(),
            "LONG SHORT= SHORT",
            "cut at {split}"
        );
    }
}
