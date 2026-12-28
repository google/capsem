//! HTML-to-text and HTML-to-markdown extraction for the built-in HTTP tools.

use std::time::{Duration, Instant};

use ego_tree::NodeRef;
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::{StrTendril, TendrilSink};
use scraper::{Html, HtmlTreeSink, Node};

use super::MAX_FETCH_BODY_BYTES;

/// The most elements, texts and attributes a parsed page may hold. Large real
/// pages hold tens of thousands. The page's size is no limit: every paragraph
/// re-opens the formatting tags left open before it, with their attributes.
const MAX_PARSED_ITEMS: usize = 500_000;

/// The longest a page may take to parse. Megabytes of ordinary page take well
/// under a second; a page built for it could take days.
const MAX_PARSE_TIME: Duration = Duration::from_secs(10);

/// How much of one long tag is read between two looks at the clock.
const MAX_PIECE_CHARS: usize = 4096;

/// Written after a page that was cut because it grew past the limits here.
pub(super) const TRUNCATED: &str = "\n[capsem: page cut here: the rest is too large to extract]";

/// Extract visible text from HTML using scraper (html5ever).
/// Skips script, style, noscript, svg, and template elements.
/// Inserts newlines around block elements.
pub fn extract_text_from_html(html: &str) -> String {
    extract(html, |element, _, output| {
        if BLOCK_TAGS.contains(&element.name.local.as_ref()) {
            output.push('\n');
            Close::Text("\n")
        } else {
            Close::Text("")
        }
    })
}

/// Convert HTML to markdown, preserving headings, links, lists, bold/italic,
/// code blocks, and blockquotes.
pub fn extract_markdown_from_html(html: &str) -> String {
    extract(html, open_markdown)
}

/// An element whose children are being written.
struct Open<'a> {
    next: Option<NodeRef<'a, Node>>,
    ordered: bool,
    items: usize,
    close: Close<'a>,
}

/// What follows an element's children. A link borrows its address: many open
/// elements can share one long address.
enum Close<'a> {
    Text(&'static str),
    Link(&'a str),
}

/// Parse a page until it ends, its tree is full or its time is up. Returns
/// whether it was cut.
pub(super) fn parse(html: &str, time: Duration) -> (Html, bool) {
    let started = Instant::now();
    let mut parser = driver::parse_document(HtmlTreeSink::new(Html::new_document()), ParseOpts::default());
    let mut rest = html;
    let (mut counted, mut items) = (0, 0);
    while !rest.is_empty() {
        // At most one tag at a time: a tag can at most double the tree, by
        // re-opening every element in it.
        let end = rest
            .char_indices()
            .enumerate()
            .skip(1)
            .find(|(count, (_, c))| *c == '<' || *count == MAX_PIECE_CHARS)
            .map_or(rest.len(), |(_, (at, _))| at);
        let (tag, after) = rest.split_at(end);
        parser.process(StrTendril::from_slice(tag));
        rest = after;
        let page = parser.tokenizer.sink.sink.0.borrow();
        let nodes = page.tree.values();
        let total = nodes.len();
        items += nodes
            .rev()
            .take(total - counted)
            .map(|node| 1 + node.as_element().map_or(0, |element| element.attrs.len()))
            .sum::<usize>();
        counted = total;
        if items > MAX_PARSED_ITEMS || started.elapsed() > time {
            break;
        }
    }
    (parser.finish(), !rest.is_empty())
}

/// Write the document body: `open` writes what comes before an element's
/// children and returns what comes after. The third-party page decides how
/// deep the tree is, so open elements live on the heap: recursion let a page
/// of nested tags overflow the worker's stack and abort it.
fn extract(
    html: &str,
    open: impl for<'a> Fn(&'a scraper::node::Element, Option<usize>, &mut String) -> Close<'a>,
) -> String {
    let (doc, mut cut) = parse(html, MAX_PARSE_TIME);
    let mut output = String::new();
    // Prefer <body> if present, otherwise use the root.
    let start = scraper::Selector::parse("body")
        .ok()
        .and_then(|selector| doc.select(&selector).next())
        .unwrap_or_else(|| doc.root_element());
    let mut stack = vec![Open {
        next: start.first_child(),
        ordered: false,
        items: 0,
        close: Close::Text(""),
    }];
    while let Some(parent) = stack.last_mut() {
        if output.len() > MAX_FETCH_BODY_BYTES {
            cut = true;
            break;
        }
        let Some(node) = parent.next else {
            match parent.close {
                Close::Text(text) => output.push_str(text),
                Close::Link(address) => {
                    output.push_str("](");
                    output.push_str(address);
                    output.push(')');
                }
            }
            stack.pop();
            continue;
        };
        parent.next = node.next_sibling();
        match node.value() {
            Node::Text(text) => output.push_str(text),
            Node::Element(element) => {
                let tag = element.name.local.as_ref();
                if tag == "li" {
                    parent.items += 1;
                }
                if SKIP_TAGS.contains(&tag) {
                    continue;
                }
                let number = parent.ordered.then_some(parent.items);
                let close = open(element, number, &mut output);
                stack.push(Open {
                    next: node.first_child(),
                    ordered: tag == "ol",
                    items: 0,
                    close,
                });
            }
            _ => {}
        }
    }
    let mut text = collapse_whitespace(&output);
    if cut {
        text.truncate(text.floor_char_boundary(MAX_FETCH_BODY_BYTES));
        text.push_str(TRUNCATED);
    }
    text
}

const SKIP_TAGS: &[&str] = &["script", "style", "noscript", "svg", "template"];
const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "tr",
    "br",
    "hr",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "main",
    "blockquote",
    "pre",
    "table",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "figcaption",
    "figure",
    "details",
    "summary",
];

/// Write an element's opening markdown and return its closing markdown.
/// `number` is a list item's position in an ordered list.
fn open_markdown<'a>(element: &'a scraper::node::Element, number: Option<usize>, output: &mut String) -> Close<'a> {
    let tag = element.name.local.as_ref();
    let (before, after) = match tag {
        "h1" => ("\n# ", "\n"),
        "h2" => ("\n## ", "\n"),
        "h3" => ("\n### ", "\n"),
        "h4" => ("\n#### ", "\n"),
        "h5" => ("\n##### ", "\n"),
        "h6" => ("\n###### ", "\n"),
        "a" => {
            output.push('[');
            return Close::Link(element.attr("href").unwrap_or(""));
        }
        "strong" | "b" => ("**", "**"),
        "em" | "i" => ("_", "_"),
        "code" => ("`", "`"),
        "pre" => ("\n```\n", "\n```\n"),
        "blockquote" => ("\n> ", "\n"),
        "li" => match number {
            Some(number) => {
                output.push_str(&format!("\n{number}. "));
                return Close::Text("");
            }
            None => ("\n- ", ""),
        },
        "br" => ("\n", ""),
        "hr" => ("\n---\n", ""),
        "img" => {
            let alt = element.attr("alt").unwrap_or("");
            if !alt.is_empty() {
                output.push_str(&format!("[image: {alt}]"));
            }
            return Close::Text("");
        }
        _ if BLOCK_TAGS.contains(&tag) => ("\n", "\n"),
        _ => ("", ""),
    };
    output.push_str(before);
    Close::Text(after)
}

/// Collapse runs of whitespace and newlines into single space/newline, then trim.
pub fn collapse_whitespace(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut prev_was_newline = false;
    let mut prev_was_space = false;

    for ch in input.chars() {
        if ch == '\n' {
            if !prev_was_newline {
                result.push('\n');
            }
            prev_was_newline = true;
            prev_was_space = false;
        } else if ch.is_whitespace() {
            if !prev_was_space && !prev_was_newline {
                result.push(' ');
            }
            prev_was_space = true;
        } else {
            prev_was_newline = false;
            prev_was_space = false;
            result.push(ch);
        }
    }

    result.trim().to_string()
}
