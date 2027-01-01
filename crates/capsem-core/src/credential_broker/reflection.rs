//! Finds a known secret in bytes that came back from elsewhere.
//!
//! An answer that repeats a secret may write any of its characters as a URL,
//! JSON or HTML escape, and encoders disagree on which ones, in what case and
//! with what padding. So the secret is matched one character at a time, each in
//! any of its forms, rather than against a list of whole encodings.

/// The longest way one byte is written: `&#x002f;`.
const LONGEST_FORM: usize = 8;

pub(crate) struct Reflections {
    /// Longest secret first, so that it wins over one it starts with.
    secrets: Vec<(Vec<u8>, Vec<u8>)>,
    /// Bytes that can start a secret in any form.
    starts: [bool; 256],
}

enum Match {
    Whole(usize),
    /// The input ends before this can be decided.
    Unfinished,
    None,
}

impl Reflections {
    /// Each secret with what to write in its place.
    pub(crate) fn new<'a>(secrets: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut secrets: Vec<_> = secrets
            .into_iter()
            .filter(|(secret, _)| !secret.is_empty())
            .map(|(secret, replacement)| (secret.as_bytes().to_vec(), replacement.as_bytes().to_vec()))
            .collect();
        secrets.sort_by_key(|(secret, _)| std::cmp::Reverse(secret.len()));
        let mut starts = [false; 256];
        for (secret, _) in &secrets {
            starts[usize::from(secret[0])] = true;
            for escape in b"%\\&+" {
                starts[usize::from(*escape)] = true;
            }
        }
        Self { secrets, starts }
    }

    /// Replace the secrets in `input`. Returns the result and how much of the
    /// input it covers: the rest may be the start of a secret, and is to be
    /// passed again with what follows. With `last`, nothing follows.
    pub(crate) fn replace(&self, input: &[u8], last: bool) -> (Vec<u8>, usize) {
        let mut output = Vec::with_capacity(input.len());
        let mut copied = 0;
        let mut cursor = 0;
        while cursor < input.len() {
            if !self.starts[usize::from(input[cursor])] {
                cursor += 1;
                continue;
            }
            match self.find_at(&input[cursor..], last) {
                Ok(Some((length, replacement))) => {
                    output.extend_from_slice(&input[copied..cursor]);
                    output.extend_from_slice(replacement);
                    cursor += length;
                    copied = cursor;
                }
                Ok(None) => cursor += 1,
                Err(Undecided) => break,
            }
        }
        output.extend_from_slice(&input[copied..cursor]);
        (output, cursor)
    }

    fn find_at(&self, input: &[u8], last: bool) -> Result<Option<(usize, &[u8])>, Undecided> {
        for (secret, replacement) in &self.secrets {
            match match_secret(input, secret, last) {
                Match::Whole(length) => return Ok(Some((length, replacement))),
                Match::Unfinished => return Err(Undecided),
                Match::None => {}
            }
        }
        Ok(None)
    }
}

struct Undecided;

fn match_secret(input: &[u8], secret: &[u8], last: bool) -> Match {
    if input.starts_with(secret) {
        return Match::Whole(secret.len());
    }
    let mut position = 0;
    for &byte in secret {
        match match_byte(&input[position..], byte, last) {
            Match::Whole(length) => position += length,
            other => return other,
        }
    }
    Match::Whole(position)
}

fn match_byte(input: &[u8], byte: u8, last: bool) -> Match {
    let Some(&first) = input.first() else {
        return if last { Match::None } else { Match::Unfinished };
    };
    let mut unfinished = false;
    if matches!(first, b'%' | b'\\' | b'&') {
        for form in escaped_forms(first, byte) {
            let form = form.as_bytes();
            let compared = form.len().min(input.len());
            if input[..compared].eq_ignore_ascii_case(&form[..compared]) {
                if compared == form.len() {
                    return Match::Whole(compared);
                }
                unfinished = true;
            }
        }
    }
    if unfinished && !last {
        Match::Unfinished
    } else if first == byte || (first == b'+' && byte == b' ') {
        Match::Whole(1)
    } else {
        Match::None
    }
}

/// How `byte` is written by escapes that start with `first`. Compared without
/// regard to case.
fn escaped_forms(first: u8, byte: u8) -> Vec<String> {
    let character = char::from(byte);
    let mut forms = Vec::new();
    match first {
        b'%' => forms.push(format!("%{byte:02x}")),
        // A byte outside ASCII is part of a character, which these two escape
        // as a whole.
        _ if !byte.is_ascii() => {}
        b'\\' => {
            forms.extend([format!("\\u{byte:04x}"), format!("\\x{byte:02x}")]);
            if byte.is_ascii_punctuation() {
                forms.push(format!("\\{character}"));
            }
        }
        _ => {
            forms.extend([
                format!("&#{byte};"),
                format!("&#{byte:03};"),
                format!("&#x{byte:x};"),
                format!("&#x{byte:04x};"),
            ]);
            let name = match character {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&quot;",
                '\'' => "&apos;",
                _ => return forms,
            };
            forms.push(name.to_owned());
        }
    }
    debug_assert!(forms.iter().all(|form| form.len() <= LONGEST_FORM));
    forms
}

#[cfg(test)]
mod tests;
