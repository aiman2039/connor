//! HTML into readable text: the main content of the page, as Markdown or as plain text.
//!
//! The whole page is not what the model needs: menus, headers, footers, sidebars and
//! scripts are noise and cost tokens. `main`, `article` or `[role=main]` replaces the
//! `body` when one of them holds text, and the noise elements are taken out before the
//! text is made.
//!
//! The Markdown converter calls itself for each nesting level, and a stack overflow aborts
//! the process. So a page nested deeper than [`MAX_DEPTH`] is refused while it is parsed,
//! before any step that depends on the depth; the walks here use no recursion.

use htmd::options::{NestingDepthLimit, Options};
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use scraper::{ElementRef, Html, HtmlTreeSink, Node, Selector};

use super::{WebFormat, tidy};

/// Levels of nesting a page may have.
const MAX_DEPTH: usize = 256;
/// Bytes parsed between two checks of the depth. The parser looks through all open elements
/// for a new one, so a check only at the end would come after a very slow parse.
const PARSE_CHUNK: usize = 16 * 1024;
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

/// The `<title>` and the main text of an HTML page in `format`; an error for a page nested
/// deeper than [`MAX_DEPTH`].
pub(super) fn html(html: &str, format: WebFormat) -> Result<(Option<String>, String), String> {
    let mut doc = parse(html)?;
    let title = title(&doc);
    detach_noise(&mut doc);
    let root = main(&doc);
    let text = match format {
        WebFormat::Markdown => markdown(root)?,
        WebFormat::Text => plain(root),
    };
    Ok((title, tidy(&text)))
}

/// The page as a tree at most [`MAX_DEPTH`] levels deep.
fn parse(html: &str) -> Result<Html, String> {
    let sink = HtmlTreeSink::new(Html::new_document());
    let mut parser = driver::parse_document(sink, ParseOpts::default());
    let mut rest = html;
    while !rest.is_empty() {
        let (chunk, tail) = rest.split_at(rest.floor_char_boundary(PARSE_CHUNK));
        parser.process(chunk.into());
        rest = tail;
        if too_deep(&parser.tokenizer.sink.sink.0.borrow()) {
            return Err(depth_error());
        }
    }
    Ok(parser.finish())
}

fn too_deep(doc: &Html) -> bool {
    let mut stack = vec![(doc.tree.root(), 0_usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return true;
        }
        stack.extend(node.children().map(|child| (child, depth + 1)));
    }
    false
}

fn depth_error() -> String {
    format!("has HTML nested deeper than {MAX_DEPTH} levels; web_fetch does not read such a page")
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

/// The element's HTML as Markdown. The converter parses it again, so it checks the depth too.
fn markdown(root: ElementRef<'_>) -> Result<String, String> {
    htmd::HtmlToMarkdown::builder()
        .options(Options {
            nesting_depth_limit: NestingDepthLimit::Error(MAX_DEPTH),
            ..Options::default()
        })
        .build()
        .convert(root.inner_html())
        .map_err(|_| depth_error())
}

/// The element's text, with a new line around each block element. `pre` keeps its text as it
/// is; elsewhere the indentation is the layout of the HTML source, not of the page.
fn plain(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    // The nodes still to visit, the next one last, and whether each is in a `pre`. `None`
    // ends a block element.
    let mut stack: Vec<_> = root
        .children()
        .rev()
        .map(|child| Some((child, false)))
        .collect();
    while let Some(next) = stack.pop() {
        let Some((node, in_pre)) = next else {
            out.push('\n');
            continue;
        };
        match node.value() {
            Node::Text(text) if in_pre => out.push_str(&text.text),
            Node::Text(text) => push_collapsed(&mut out, &text.text),
            Node::Element(element) => {
                let in_pre = in_pre || element.name() == "pre";
                if BLOCK.contains(&element.name()) {
                    out.push('\n');
                    stack.push(None);
                }
                // The cells of a row stay on its line.
                if matches!(element.name(), "td" | "th") {
                    push_collapsed(&mut out, " ");
                }
                stack.extend(node.children().rev().map(|child| Some((child, in_pre))));
            }
            _ => {}
        }
    }
    out
}

/// Adds `text` with each run of spaces and tabs as one space, and none at a line's start.
fn push_collapsed(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch != ' ' && ch != '\t' {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    }
}
