//! Bounded deterministic text and genuinely streamed fixtures for content filters.

use super::{response, response_with_header, streams::pieces, RespBody};
use bytes::Bytes;
use flate2::{write::GzEncoder, Compression};
use hyper::{HeaderMap, Method, Response, StatusCode};
use std::io::Write;
use std::time::Duration;

pub(crate) const ENDPOINTS: &[&str] = &["/content/echo", "/content/text", "/content/stream"];

/// Longest wait a fixture inserts between two pieces.
const MAX_DELAY_MS: usize = 1000;

pub(crate) fn route(
    method: &Method,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    request: Bytes,
) -> Response<RespBody> {
    if *method == Method::GET && matches!(path, "/chunked" | "/delayed-chunks") {
        let default = if path == "/chunked" { 0 } else { 10 };
        let Some(gap) = parameter(&parameters(query), "delay_ms", default, MAX_DELAY_MS) else {
            return response(StatusCode::BAD_REQUEST, Bytes::new(), "text/plain");
        };
        const CHUNK: usize = "chunk-0\n".len();
        return pieces(
            Bytes::from_static(b"chunk-0\nchunk-1\nchunk-2\nchunk-3\n"),
            (0..4).map(|index| index * CHUNK..(index + 1) * CHUNK).collect(),
            Duration::from_millis(gap as u64),
            "text/plain; charset=utf-8",
        );
    }
    if *method == Method::POST && path == "/content/echo" {
        let media = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream");
        if query == Some("gzip=1") {
            let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
            gzip.write_all(&request).expect("in-memory compression");
            return response_with_header(
                StatusCode::OK,
                Bytes::from(gzip.finish().expect("finish in-memory gzip")),
                media,
                "content-encoding",
                "gzip",
            );
        }
        return response(StatusCode::OK, request, media);
    }
    if *method != Method::GET || !matches!(path, "/content/text" | "/content/stream") {
        return response(StatusCode::NOT_FOUND, Bytes::new(), "text/plain");
    }
    let parameters = parameters(query);
    let size = parameter(&parameters, "bytes", 4096, super::limits::MAX_GENERATED_BYTES);
    let delay = parameter(&parameters, "delay_ms", 50, MAX_DELAY_MS);
    let (Some(size), Some(delay)) = (size, delay) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new(), "text/plain");
    };
    if path == "/content/text" {
        return response(
            StatusCode::OK,
            Bytes::from(vec![b'x'; size]),
            "text/plain; charset=utf-8",
        );
    }
    // First chunk is immediately ready, the final event is deliberately delayed.
    // Both carry no secret or PII; enabled filters must buffer the complete stream.
    let mut generated = Vec::with_capacity(size + 32);
    generated.extend_from_slice(b"data: begin\n\ndata: ");
    generated.resize(generated.len() + size, b'x');
    generated.extend_from_slice(b"\n\ndata: end\n\n");
    let logged = Bytes::from(generated);
    let first = b"data: begin\n\n".len();
    let whole = logged.len();
    pieces(
        logged,
        vec![0..first, first..whole],
        Duration::from_millis(delay as u64),
        "text/event-stream",
    )
}

fn parameters(query: Option<&str>) -> Vec<(&str, &str)> {
    query
        .unwrap_or("")
        .split('&')
        .filter_map(|part| part.split_once('='))
        .collect()
}

fn parameter(parameters: &[(&str, &str)], name: &str, default: usize, cap: usize) -> Option<usize> {
    let selected: Vec<_> = parameters.iter().filter(|(key, _)| *key == name).collect();
    match selected.as_slice() {
        [] => Some(default),
        [(_, value)] => value.parse::<usize>().ok().filter(|n| *n <= cap),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
