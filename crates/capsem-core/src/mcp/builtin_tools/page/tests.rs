//! A grep page is the page of the full output, without the full output.

use super::super::paginate;
use super::*;

/// The whole output, rendered the direct way.
fn full_output(lines: &[&str], shown: &[usize], context: usize) -> String {
    let mut output = String::new();
    for (index, &at) in shown.iter().enumerate() {
        output.push_str(&format!("--- Match {} ---\n", index + 1));
        for (line, text) in lines.iter().enumerate() {
            if line.abs_diff(at) <= context {
                let marker = if line == at { ">>>" } else { "   " };
                output.push_str(&format!("{marker} {}: {text}\n", line + 1));
            }
        }
        output.push('\n');
    }
    output
}

fn page(lines: &[&str], shown: &[usize], context: usize, start: usize, max: usize) -> (String, usize, bool) {
    let mut out = PageWriter::new(start, max);
    for (index, &at) in shown.iter().enumerate() {
        write_match(&mut out, index + 1, lines, at, context);
    }
    out.finish()
}

#[test]
fn every_page_equals_the_same_page_of_the_full_output() {
    let lines = [
        "a hit",
        "é",
        "",
        "wörld",
        "hit ✓",
        "x",
        "hit",
        "日本語",
        "y",
        "a hit",
        "end",
    ];
    let re = regex::Regex::new("hit").unwrap();
    let (shown, total) = matching_lines(&lines, &re, usize::MAX);
    assert_eq!((shown.as_slice(), total), (&[0, 4, 6, 9][..], 4));
    for context in [0, 1, 3, usize::MAX] {
        let full = full_output(&lines, &shown, context);
        for start in (0..=full.len() + 2).chain([usize::MAX]) {
            for max in [0, 1, 2, 3, 7, 40, 200, full.len(), usize::MAX] {
                assert_eq!(
                    page(&lines, &shown, context, start, max),
                    paginate(&full, start, max),
                    "context={context} start={start} max={max}"
                );
            }
        }
    }
}

#[test]
fn every_match_is_counted_and_only_the_first_are_shown() {
    let re = regex::Regex::new("hit").unwrap();
    let lines = ["hit", "x", "hit", "hit", "y", "hit", "hit"];
    assert_eq!(matching_lines(&lines, &re, 2), (vec![0, 2], 5));
    assert_eq!(matching_lines(&lines, &re, 10), (vec![0, 2, 3, 5, 6], 5));
}

/// The clamps alone let 10,000 matches each repeat 2,001 lines. The page
/// must cost what the page holds, and still report the true length.
#[test]
fn overlapping_context_windows_cost_only_the_page() {
    let line = format!("hit {}", "x".repeat(2_500));
    let lines = vec![line.as_str(); 10_000];
    let shown: Vec<usize> = (0..lines.len()).collect();
    let mut out = PageWriter::new(5_000, 5_000);
    for (index, &at) in shown.iter().enumerate() {
        write_match(&mut out, index + 1, &lines, at, 1_000);
        assert!(out.page.capacity() <= 10_000, "held {} bytes", out.page.capacity());
    }
    let (page, total, has_more) = out.finish();
    assert_eq!(page.len(), 5_000);
    assert!(has_more);
    assert!(total > 40_000_000_000, "the full output is {total} bytes");
}
