//! The path a server is likely to act on, whatever way it was spelled.

use crate::{PolicySubject, PolicySubjectValue};
use std::borrow::Cow;

pub(super) const FIELD: &str = "http.path";

/// A subject whose request path is replaced by its plain spelling.
pub(super) struct PlainPath<'a, S: ?Sized> {
    subject: &'a S,
    path: String,
}

impl<'a, S: PolicySubject + ?Sized> PlainPath<'a, S> {
    /// `None` when the path is already plain, as nearly all are.
    pub(super) fn of(subject: &'a S) -> Option<Self> {
        let Some(PolicySubjectValue::String(path)) = subject.get_policy_field(FIELD) else {
            return None;
        };
        let path = plain(&path)?;
        Some(Self { subject, path })
    }
}

impl<S: PolicySubject + ?Sized> PolicySubject for PlainPath<'_, S> {
    fn get_policy_field(&self, field: &str) -> Option<PolicySubjectValue<'_>> {
        if field == FIELD {
            return Some(PolicySubjectValue::String(Cow::Borrowed(&self.path)));
        }
        self.subject.get_policy_field(field)
    }
}

/// `path` with escapes decoded once, empty and dot segments resolved, and a
/// backslash read as a slash. `None` when that changes nothing.
fn plain(path: &str) -> Option<String> {
    let suspicious = path.contains(['%', '\\']) || path.contains("//") || path.contains("/.");
    if !path.starts_with('/') || !suspicious {
        return None;
    }
    let decoded = decode(path);
    let mut segments: Vec<&str> = Vec::new();
    let mut open = false;
    for segment in decoded.split(['/', '\\']) {
        open = matches!(segment, "" | "." | "..");
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            segment => segments.push(segment),
        }
    }
    let mut plain = String::with_capacity(decoded.len());
    for segment in &segments {
        plain.push('/');
        plain.push_str(segment);
    }
    if open || plain.is_empty() {
        plain.push('/');
    }
    (plain != path).then_some(plain)
}

fn decode(path: &str) -> String {
    let hex = |byte: Option<&u8>| byte.and_then(|byte| char::from(*byte).to_digit(16));
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if let (b'%', Some(high), Some(low)) = (bytes[at], hex(bytes.get(at + 1)), hex(bytes.get(at + 2))) {
            decoded.push((high * 16 + low) as u8);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}
