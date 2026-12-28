//! Markdown extraction tests for `extract_markdown_from_html`.

use super::*;

// -----------------------------------------------------------------------
// Fixture-based markdown extraction tests
// -----------------------------------------------------------------------

#[test]
fn markdown_elie_about_has_structure() {
    let html = load_fixture("elie_about.html");
    let md = extract_markdown_from_html(&html);
    // Must contain key content
    assert!(md.contains("Bursztein"), "must contain 'Bursztein'");
    assert!(md.contains("Google"), "must contain 'Google'");
    // Must have markdown headings
    assert!(md.contains("# ") || md.contains("## "), "must have markdown headings");
    // Must have markdown links
    assert!(md.contains("]("), "must have markdown links [text](url)");
    // Must NOT contain script/style content
    assert!(!md.contains("<script"), "must not contain script tags");
    assert!(!md.contains("<style"), "must not contain style tags");
}

#[test]
fn markdown_preserves_headings() {
    let html = "<h1>Title</h1><h2>Subtitle</h2><p>Body text</p>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("# Title"), "h1 -> '# Title', got: {md:?}");
    assert!(md.contains("## Subtitle"), "h2 -> '## Subtitle', got: {md:?}");
    assert!(md.contains("Body text"), "body preserved");
}

#[test]
fn markdown_preserves_links() {
    let html = r#"<a href="https://example.com">Example</a>"#;
    let md = extract_markdown_from_html(html);
    assert!(md.contains("[Example](https://example.com)"), "link preserved: {md:?}");
}

#[test]
fn markdown_preserves_bold_italic() {
    let html = "<strong>Bold</strong> and <em>Italic</em>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("**Bold**"), "bold preserved: {md:?}");
    assert!(md.contains("_Italic_"), "italic preserved: {md:?}");
}

#[test]
fn markdown_preserves_lists() {
    let html = "<ul><li>One</li><li>Two</li></ul>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("- One"), "unordered list: {md:?}");
    assert!(md.contains("- Two"), "unordered list: {md:?}");
}

#[test]
fn markdown_preserves_ordered_lists() {
    let html = "<ol><li>First</li><li>Second</li></ol>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("1. First"), "ordered list: {md:?}");
    assert!(md.contains("2. Second"), "ordered list: {md:?}");
}

#[test]
fn markdown_preserves_code() {
    let html = "<code>let x = 1;</code>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("`let x = 1;`"), "inline code: {md:?}");
}

#[test]
fn markdown_preserves_code_blocks() {
    let html = "<pre><code>fn main() {}</code></pre>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("```"), "code block fencing: {md:?}");
    assert!(md.contains("fn main()"), "code block content: {md:?}");
}

#[test]
fn markdown_preserves_blockquotes() {
    let html = "<blockquote>A wise quote</blockquote>";
    let md = extract_markdown_from_html(html);
    assert!(md.contains("> A wise quote"), "blockquote: {md:?}");
}

#[test]
fn markdown_vs_content_mode() {
    let html = r#"<h1>Title</h1><p>Text with <a href="/link">link</a> and <strong>bold</strong>.</p>"#;
    let md = extract_markdown_from_html(html);
    let text = extract_text_from_html(html);
    // Markdown has structure markers
    assert!(md.contains("# Title"), "markdown has heading marker");
    assert!(md.contains("](/link)"), "markdown has link");
    assert!(md.contains("**bold**"), "markdown has bold");
    // Plain text has no markers
    assert!(!text.contains("# "), "text has no heading markers");
    assert!(!text.contains("]("), "text has no link markers");
    assert!(!text.contains("**"), "text has no bold markers");
    // Both have the actual content
    assert!(text.contains("Title"), "text has title");
    assert!(text.contains("bold"), "text has bold word");
}

#[test]
fn markdown_wiki_turing_has_structure() {
    let html = load_fixture("wiki_turing_excerpt.html");
    let md = extract_markdown_from_html(&html);
    assert!(md.contains("Turing"), "must contain 'Turing'");
    assert!(!md.contains("<script"), "no script leakage");
    // Wikipedia articles have links
    assert!(md.contains("]("), "must have markdown links");
}

/// The page decides how deep its tags nest. A page of nothing but open tags
/// once overflowed the stack and took the worker down with it.
#[test]
fn deeply_nested_html_is_extracted_without_recursion() {
    let html = format!("{}deep text", "<span>".repeat(200_000));
    assert_eq!(extract_text_from_html(&html), "deep text");
    assert_eq!(extract_markdown_from_html(&html), "deep text");
}

#[test]
fn ordered_items_are_numbered_by_position_at_every_depth() {
    let html =
        "<ol><li>one<ul><li>dot</li></ul></li>text<li>two<ol><li>inner</li><li>next</li></ol></li><li>three</li></ol>";
    assert_eq!(
        extract_markdown_from_html(html),
        "1. one\n- dot\ntext\n2. two\n1. inner\n2. next\n3. three"
    );
}

/// `before`, a number and `after`, once for each number below `count`.
fn numbered(count: usize, before: &str, after: &str) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for n in 0..count {
        write!(text, "{before}{n}{after}").unwrap();
    }
    text
}

/// Peak memory of a child test process that extracts one page, so other tests
/// running in this process cannot change the number.
#[cfg(target_os = "linux")]
fn peak_kb_extracting(page: &str) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.html");
    std::fs::write(&path, page).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--nocapture",
            "mcp::builtin_tools::tests::markdown::extract_page_in_child",
        ])
        .env("CAPSEM_EXTRACT_PAGE", &path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    let peak = stdout.split("peak_kb=").nth(1).expect("the child reports its peak");
    peak.split_whitespace().next().unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn extract_page_in_child() {
    let Some(path) = std::env::var_os("CAPSEM_EXTRACT_PAGE") else {
        return;
    };
    let page = std::fs::read_to_string(path).unwrap();
    extract_text_from_html(&page);
    extract_markdown_from_html(&page);
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
    println!("\npeak_kb={peak}");
}

/// The parser re-opens every unclosed formatting tag in each later paragraph,
/// with its attributes, so a small page can ask for a tree of any size.
#[cfg(target_os = "linux")]
#[test]
fn a_page_cannot_use_unbounded_memory() {
    let distinct = numbered(4_000, "<b a=", ">");
    let attributes = numbered(3_000, " a", "");
    let pages = [
        (
            "unclosed tags",
            format!("<p>{distinct}</p>{}", "<p>x</p>".repeat(4_000)),
        ),
        (
            "copied attributes",
            format!("<p><b{attributes}></p>{}", "<p>x</p>".repeat(20_000)),
        ),
        ("one element per tag", "<b>".repeat(2 << 20)),
        ("one mistake per character", format!("<p>{}", "\0".repeat(12 << 20))),
    ];
    for (name, page) in pages {
        let peak = peak_kb_extracting(&page);
        println!("{name}: {} byte page, {peak} KB", page.len());
        assert!(peak < 250 << 10, "{name}: a {} byte page used {peak} KB", page.len());
    }
}

/// An unclosed link is re-opened in every later paragraph, and each copy wrote
/// its whole address again.
#[test]
fn a_page_cannot_expand_into_unbounded_text() {
    let href = "h".repeat(1 << 20);
    let html = format!("<p><a href=\"{href}\"></p>{}", "<p>x</p>".repeat(100));
    let markdown = extract_markdown_from_html(&html);
    assert!(markdown.len() <= MAX_FETCH_BODY_BYTES + 200, "{} bytes", markdown.len());
    assert!(
        markdown.ends_with(TRUNCATED.trim()),
        "the reader is told the page was cut"
    );
}

#[test]
fn an_ordinary_page_is_not_reported_as_cut() {
    let html = load_fixture("elie_about.html");
    assert!(!extract_markdown_from_html(&html).contains(TRUNCATED.trim()));
    assert!(!extract_text_from_html(&html).contains(TRUNCATED.trim()));
}

/// The parser compares each attribute with the others on its tag, and each end
/// tag with every open element, so these pages would run for hours.
#[test]
fn a_page_cannot_use_unbounded_time() {
    let attributes = numbered(1_000_000, " a", "");
    let pages = [
        format!("<b{attributes}>x"),
        format!("{}{}", "<span>".repeat(400_000), "</i>".repeat(1_000_000)),
    ];
    for page in pages {
        let started = std::time::Instant::now();
        let (_, cut) = html_extract::parse(&page, std::time::Duration::from_millis(200));
        assert!(cut, "the page is cut when its time is up");
        assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    }
}
