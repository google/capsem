//! Bodies sent in pieces, with no declared length, as a real upstream does.

use std::{convert::Infallible, ops::Range, time::Duration};

use bytes::Bytes;
use futures::stream;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use hyper::header::CONTENT_TYPE;
use hyper::{Response, StatusCode};

use super::{LogBody, RespBody};

/// Send `body` one range at a time, waiting `gap` before each but the first.
pub(crate) fn pieces(body: Bytes, ranges: Vec<Range<usize>>, gap: Duration, content_type: &str) -> Response<RespBody> {
    let logged = LogBody(body.clone());
    let frames = stream::unfold(
        (body, ranges.into_iter(), false),
        move |(body, mut rest, sent)| async move {
            let range = rest.next()?;
            if sent && !gap.is_zero() {
                tokio::time::sleep(gap).await;
            }
            let frame = Frame::data(body.slice(range));
            Some((Ok::<_, Infallible>(frame), (body, rest, true)))
        },
    );
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .body(StreamBody::new(frames).boxed())
        .expect("build streamed response");
    response.extensions_mut().insert(logged);
    response
}

/// Send server-sent events as they come: the first one whole, so a client can
/// act on it, and every other cut in the middle, as a network may. An event
/// alone is cut too.
pub(crate) fn events(body: Bytes, content_type: &str) -> Response<RespBody> {
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < body.len() {
        let end = body[start..]
            .windows(2)
            .position(|pair| pair == b"\n\n")
            .map_or(body.len(), |found| start + found + 2);
        if start > 0 || end == body.len() {
            let middle = start + (end - start) / 2;
            ranges.push(start..middle);
            ranges.push(middle..end);
        } else {
            ranges.push(start..end);
        }
        start = end;
    }
    pieces(body, ranges, Duration::ZERO, content_type)
}
