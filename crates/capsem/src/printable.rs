//! Text from inside a sandbox, made safe to print.
//!
//! Console output, command lines and process names are chosen by the guest.
//! Printed as they are, they would drive the user's own terminal: set the
//! clipboard or title, move the cursor over earlier lines, or ask the
//! terminal to type an answer back.

use std::borrow::Cow;
use std::iter::Peekable;
use std::str::Chars;

const ESC: char = '\u{1b}';
const BEL: char = '\u{7}';

/// Several lines: line breaks and tabs stay, every other control goes.
pub(crate) fn text(input: &str) -> Cow<'_, str> {
    if !input.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ESC => skip_sequence(&mut chars),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// One table cell: it cannot start another row either.
pub(crate) fn line(input: &str) -> String {
    text(input).replace(['\n', '\t'], " ")
}

/// Drop the rest of the escape sequence whose ESC was just read.
fn skip_sequence(chars: &mut Peekable<Chars<'_>>) {
    match chars.peek() {
        Some('[') => {
            chars.next();
            while chars.next_if(|c| ('\u{20}'..='\u{3f}').contains(c)).is_some() {}
            chars.next_if(|c| ('\u{40}'..='\u{7e}').contains(c));
        }
        // OSC, DCS, SOS, PM and APC carry a string up to BEL or ST. One that
        // does not end on its line is shown, or it could hide the rest of a log.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let mut ahead = chars.clone();
            while let Some(c) = ahead.next_if(|c| *c != '\n') {
                if c == BEL || (c == ESC && ahead.next_if_eq(&'\\').is_some()) {
                    *chars = ahead;
                    return;
                }
            }
        }
        Some(_) => {
            while chars.next_if(|c| ('\u{20}'..='\u{2f}').contains(c)).is_some() {}
            chars.next_if(|c| ('\u{30}'..='\u{7e}').contains(c));
        }
        None => {}
    }
}

#[cfg(test)]
mod tests;
