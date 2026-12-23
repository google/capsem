//! One page of a tool's output, built without building the output.
//!
//! A grep result repeats its context lines for every match, so the full text
//! can be thousands of times larger than the page it came from. The guest
//! picks both factors; only the page it asked for is ever held.

use std::fmt::{self, Write};

/// Counts everything written and keeps the bytes [`super::paginate`] would
/// have returned for the same `start` and `max`.
pub(super) struct PageWriter {
    start: usize,
    max: usize,
    /// Set once the character holding `start` has been written; the page ends
    /// `max` bytes after that character begins.
    end: Option<usize>,
    total: usize,
    page: String,
}

impl PageWriter {
    pub(super) fn new(start: usize, max: usize) -> Self {
        Self {
            start,
            max,
            end: None,
            total: 0,
            page: String::new(),
        }
    }

    pub(super) fn put(&mut self, text: fmt::Arguments<'_>) {
        self.write_fmt(text).expect("a page writer never fails");
    }

    /// Account for `len` bytes without rendering them, when none of them can
    /// reach the page. False means they must be written.
    fn skip(&mut self, len: usize) -> bool {
        let outside = match self.end {
            Some(end) => self.total >= end,
            None => self.total.saturating_add(len) <= self.start,
        };
        if outside {
            self.total = self.total.saturating_add(len);
        }
        outside
    }

    /// `(page, total_length, has_more)`, as [`super::paginate`] returns them.
    pub(super) fn finish(self) -> (String, usize, bool) {
        let has_more = self.end.is_some_and(|end| end < self.total);
        (self.page, self.total, has_more)
    }
}

impl Write for PageWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let at = self.total;
        self.total = at.saturating_add(text.len());
        if self.total <= self.start {
            return Ok(());
        }
        let (from, end) = match self.end {
            Some(end) => (0, end),
            None => {
                let from = text.floor_char_boundary(self.start - at);
                (from, *self.end.insert((at + from).saturating_add(self.max)))
            }
        };
        if at + from < end {
            let to = text.floor_char_boundary((end - at).min(text.len()));
            self.page.push_str(&text[from..to]);
            // A character the page end splits belongs to the next page.
            if to < text.len() {
                self.end = Some(at + to);
            }
        }
        Ok(())
    }
}

/// The first `max_matches` matching line numbers and the true total: every
/// match is counted so the caller can report what it left out.
pub(super) fn matching_lines(lines: &[&str], re: &regex::Regex, max_matches: usize) -> (Vec<usize>, usize) {
    let mut shown = Vec::new();
    let mut total = 0usize;
    for (at, line) in lines.iter().enumerate() {
        if re.is_match(line) {
            total += 1;
            if total <= max_matches {
                shown.push(at);
            }
        }
    }
    (shown, total)
}

/// Write one numbered match block: the matching line, marked, between
/// `context_lines` lines on either side.
pub(super) fn write_match(out: &mut PageWriter, number: usize, lines: &[&str], at: usize, context_lines: usize) {
    out.put(format_args!("--- Match {number} ---\n"));
    let first = at.saturating_sub(context_lines);
    let end = at.saturating_add(context_lines).saturating_add(1).min(lines.len());
    // "mmm N: line\n": a three-character marker and four separators.
    let block_len = (first..end)
        .map(|line| 7 + (line + 1).ilog10() as usize + 1 + lines[line].len())
        .sum();
    if !out.skip(block_len) {
        for (offset, line) in lines[first..end].iter().enumerate() {
            let line_number = first + offset;
            let marker = if line_number == at { ">>>" } else { "   " };
            out.put(format_args!("{marker} {}: {line}\n", line_number + 1));
        }
    }
    out.put(format_args!("\n"));
}

#[cfg(test)]
mod tests;
