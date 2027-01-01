//! Restores broker references when an upstream reflects materialized secrets.
use bytes::Bytes;

use crate::credential_broker::{reflection::Reflections, CredentialResponseRewrite};

use super::hooks::{ChunkCtx, ChunkHook};

#[derive(Debug, Clone, Default)]
pub struct CredentialResponseRewrites(pub Vec<CredentialResponseRewrite>);

struct RewriteState {
    pending: Vec<u8>,
    secrets: Reflections,
}

impl RewriteState {
    fn new(rewrites: &[CredentialResponseRewrite]) -> Self {
        Self {
            pending: Vec::new(),
            secrets: reflections(rewrites),
        }
    }
}

pub struct CredentialRewriterHook;

impl ChunkHook for CredentialRewriterHook {
    fn name(&self) -> &'static str {
        "credential_rewriter"
    }

    fn on_response_chunk(&self, chunk: &mut Bytes, ctx: &mut ChunkCtx<'_>) {
        let rewrites = ctx
            .state::<CredentialResponseRewrites>(CredentialResponseRewrites::default)
            .0
            .clone();
        if rewrites.is_empty() {
            return;
        }
        let state = ctx.state::<RewriteState>(|| RewriteState::new(&rewrites));
        let mut combined = std::mem::take(&mut state.pending);
        combined.extend_from_slice(chunk);
        let (rewritten, covered) = state.secrets.replace(&combined, false);
        state.pending = combined.split_off(covered);
        *chunk = Bytes::from(rewritten);
    }

    fn take_response_tail(&self, ctx: &mut ChunkCtx<'_>) -> Bytes {
        let rewrites = ctx
            .state::<CredentialResponseRewrites>(CredentialResponseRewrites::default)
            .0
            .clone();
        let state = ctx.state::<RewriteState>(|| RewriteState::new(&rewrites));
        if state.pending.is_empty() {
            return Bytes::new();
        }
        let pending = std::mem::take(&mut state.pending);
        Bytes::from(state.secrets.replace(&pending, true).0)
    }
}

pub fn rewrite_headers(headers: &mut http::HeaderMap, rewrites: &[CredentialResponseRewrite]) {
    let secrets = reflections(rewrites);
    for header_value in headers.values_mut() {
        let rewritten = secrets.replace(header_value.as_bytes(), true).0;
        if rewritten != header_value.as_bytes() {
            if let Ok(replacement) = http::HeaderValue::from_bytes(&rewritten) {
                *header_value = replacement;
            }
        }
    }
}

pub fn sanitize_response_headers(headers: &mut http::HeaderMap, rewrites: &[CredentialResponseRewrite]) {
    rewrite_headers(headers, rewrites);
    for name in [
        "content-length",
        "content-md5",
        "digest",
        "content-digest",
        "repr-digest",
        "etag",
    ] {
        headers.remove(name);
    }
}

pub fn rewrite_complete_body(input: &[u8], rewrites: &[CredentialResponseRewrite]) -> Vec<u8> {
    reflections(rewrites).replace(input, true).0
}

fn reflections(rewrites: &[CredentialResponseRewrite]) -> Reflections {
    Reflections::new(
        rewrites
            .iter()
            .map(|rewrite| (rewrite.raw_value.as_str(), rewrite.credential_ref.as_str())),
    )
}

#[cfg(test)]
mod tests;
