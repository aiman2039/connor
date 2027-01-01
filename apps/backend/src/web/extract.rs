//! HTML into readable text: the main content of the page, as Markdown or as plain text.
//!
//! The whole page is not what the model needs: menus, headers, footers, sidebars and
//! scripts are noise and cost tokens. `main`, `article` or `[role=main]` replaces the
//! `body` when one of them holds text, and the noise elements are taken out before the
//! text is made.

use scraper::{ElementRef, Html, Node, Selector};

use super::{WebFormat, tidy};

/// Elements taken out before the text is made: they never hold the page's content.
const NOISE: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "canvas", "iframe", "form", "button",
    "input", "select", "nav", "footer", "header", "aside",
];
/// Elements that hold the page's own content, the largest one used.
const MAIN: &[&str] = &["main", "article", "[role=main]"];
/// Elements that start a new line in plain text.
const BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "li",
    "ul",
    "ol",
    "tr",
    "table",
    "blockquote",
    "pre",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "br",
    "hr",
    "dt",
    "dd",
    "figcaption",
    "caption",
];

/// The `<title>` and the main text of an HTML page in `format`.
pub(super) fn html(html: &str, format: WebFormat) -> (Option<String>, String) {
    let mut doc = Html::parse_document(html);
    let title = title(&doc);
    detach_noise(&mut doc);
    let root = main(&doc);
    let text = match format {
        WebFormat::Markdown => blank_lines(&markdown(root)),
        WebFormat::Text => tidy(&plain(root)),
    };
    (title, text)
}

/// The text of the first `<title>`, when it has one.
fn title(doc: &Html) -> Option<String> {
    let selector = Selector::parse("title").ok()?;
    let text: String = doc
        .select(&selector)
        .next()?
        .text()
        .collect::<Vec<_>>()
        .join(" ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(text).filter(|text| !text.is_empty())
}

/// Removes the noise elements from the tree.
fn detach_noise(doc: &mut Html) {
    let ids: Vec<_> = doc
        .tree
        .nodes()
        .filter(|node| matches!(node.value(), Node::Element(el) if NOISE.contains(&el.name())))
        .map(|node| node.id())
        .collect();
    for id in ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
}

/// The element that holds the page's content: the largest of `main`, `article` and
/// `[role=main]` that has text, else `body`, else the root element.
fn main(doc: &Html) -> ElementRef<'_> {
    let mut best: Option<(usize, ElementRef<'_>)> = None;
    for selector in MAIN {
        let Ok(selector) = Selector::parse(selector) else {
            continue;
        };
        for element in doc.select(&selector) {
            let size: usize = element.text().map(str::len).sum();
            if size > 0 && best.as_ref().is_none_or(|(top, _)| size > *top) {
                best = Some((size, element));
            }
        }
    }
    if let Some((_, element)) = best {
        return element;
    }
    Selector::parse("body")
        .ok()
        .and_then(|selector| doc.select(&selector).next())
        .unwrap_or_else(|| doc.root_element())
}

/// The element's HTML as Markdown.
fn markdown(root: ElementRef<'_>) -> String {
    htmd::HtmlToMarkdown::new()
        .convert(root.inner_html())
        .unwrap_or_default()
}

/// The element's text, with a new line around each block element.
fn plain(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    walk(root, &mut out);
    out
}

/// The text of the element's children; a new line around each block element.
///
/// `root_element` of an HTML document has no parent, so the walk starts below it.
fn walk(element: ElementRef<'_>, out: &mut String) {
    for child in element.children() {
        if let Node::Text(text) = child.value() {
            out.push_str(&text.text);
            continue;
        }
        let Some(child) = ElementRef::wrap(child) else {
            continue;
        };
        let block = BLOCK.contains(&child.value().name());
        if block {
            out.push('\n');
        }
        walk(child, out);
        if block {
            out.push('\n');
        }
    }
}

/// Blank line runs to one, and the ends trimmed. Markdown keeps its own spacing.
fn blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank = true;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank {
                out.push('\n');
            }
        }
        blank = false;
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}
