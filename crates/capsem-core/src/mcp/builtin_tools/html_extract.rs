//! HTML-to-text and HTML-to-markdown extraction for the built-in HTTP tools.

use std::borrow::Cow;

use ego_tree::NodeRef;
use scraper::Node;

/// Extract visible text from HTML using scraper (html5ever).
/// Skips script, style, noscript, svg, and template elements.
/// Inserts newlines around block elements.
pub fn extract_text_from_html(html: &str) -> String {
    extract(html, |element, _, output| {
        if BLOCK_TAGS.contains(&element.name.local.as_ref()) {
            output.push('\n');
            "\n".into()
        } else {
            "".into()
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
    close: Cow<'static, str>,
}

/// Write the document body: `open` writes what comes before an element's
/// children and returns what comes after. The third-party page decides how
/// deep the tree is, so open elements live on the heap: recursion let a page
/// of nested tags overflow the worker's stack and abort it.
fn extract(
    html: &str,
    open: impl Fn(&scraper::node::Element, Option<usize>, &mut String) -> Cow<'static, str>,
) -> String {
    let doc = scraper::Html::parse_document(html);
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
        close: "".into(),
    }];
    while let Some(parent) = stack.last_mut() {
        let Some(node) = parent.next else {
            output.push_str(&parent.close);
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
    collapse_whitespace(&output)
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
fn open_markdown(element: &scraper::node::Element, number: Option<usize>, output: &mut String) -> Cow<'static, str> {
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
            return format!("]({})", element.attr("href").unwrap_or("")).into();
        }
        "strong" | "b" => ("**", "**"),
        "em" | "i" => ("_", "_"),
        "code" => ("`", "`"),
        "pre" => ("\n```\n", "\n```\n"),
        "blockquote" => ("\n> ", "\n"),
        "li" => match number {
            Some(number) => {
                output.push_str(&format!("\n{number}. "));
                return "".into();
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
            return "".into();
        }
        _ if BLOCK_TAGS.contains(&tag) => ("\n", "\n"),
        _ => ("", ""),
    };
    output.push_str(before);
    after.into()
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
