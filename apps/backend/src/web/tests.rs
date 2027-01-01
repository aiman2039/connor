//! The `web_fetch` component reads its own server on the loopback address, so no test
//! needs the network.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use super::*;

/// One answer of the test server.
#[derive(Clone)]
struct Reply {
    status: &'static str,
    content_type: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn ok(content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: "200 OK",
            content_type,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn status(status: &'static str) -> Self {
        Self {
            status,
            content_type: "text/plain",
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn redirect(to: &str) -> Self {
        Self {
            status: "302 Found",
            content_type: "text/plain",
            headers: vec![("Location", to.to_string())],
            body: Vec::new(),
        }
    }

    fn charset(mut self, charset: &str) -> Self {
        self.headers.push((
            "Content-Type",
            format!("{}; charset={charset}", self.content_type),
        ));
        self
    }
}

/// A server on the loopback address: the routes given, 404 for the rest.
struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(routes: Vec<(&'static str, Reply)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !running.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // macOS lets the accepted socket inherit the listener's non-blocking
                        // flag, so the stream is made blocking again here.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut head = String::new();
                        let mut request = [0_u8; 4096];
                        while !head.contains("\r\n\r\n") && head.len() < 4096 {
                            match stream.read(&mut request) {
                                Ok(0) | Err(_) => break,
                                Ok(read) => {
                                    head.push_str(&String::from_utf8_lossy(&request[..read]));
                                }
                            }
                        }
                        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let reply = routes.iter().find(|(route, _)| *route == path).map_or_else(
                            || Reply::status("404 Not Found"),
                            |(_, reply)| reply.clone(),
                        );
                        let _ = stream.write_all(&answer(&reply));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn answer(reply: &Reply) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    if reply
        .headers
        .iter()
        .all(|(name, _)| !name.eq_ignore_ascii_case("content-type"))
    {
        out.push_str(&format!("Content-Type: {}\r\n", reply.content_type));
    }
    for (name, value) in &reply.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&reply.body);
    bytes
}

const ARTICLE: &str = "<html><head><title>  My  Page </title></head><body>\
<nav>MENU ITEM</nav>\
<main><h1>Real Heading</h1><p>Body text with <a href=\"https://example.com/x\">a link</a>.</p>\
<p>Second paragraph.</p></main>\
<footer>FOOTER TEXT</footer></body></html>";

#[tokio::test]
async fn local_private_and_metadata_addresses_are_refused() {
    for url in [
        "http://127.0.0.1:9/",
        "http://10.0.0.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://192.168.1.1/",
        "http://100.64.0.1/",
        "http://[::1]/",
        "http://[fd00::1]/",
        "http://[fe80::1]/",
    ] {
        let err = WebFetchHelpers::fetch(url, WebFormat::Markdown)
            .await
            .unwrap_err();
        assert!(err.contains("not a public address"), "{url}: {err}");
    }
    for url in ["file:///etc/passwd", "ftp://example.com/x", "not a url"] {
        assert!(
            WebFetchHelpers::fetch(url, WebFormat::Markdown)
                .await
                .is_err(),
            "{url}"
        );
    }
}

#[tokio::test]
async fn a_page_comes_back_as_its_main_content() {
    let server = Server::start(vec![("/page", Reply::ok("text/html", ARTICLE))]);
    let page = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/page"),
        WebFormat::Markdown,
    )
    .await
    .unwrap();
    assert_eq!(page.status, 200);
    assert_eq!(page.title.as_deref(), Some("My Page"));
    assert!(page.text.contains("# Real Heading"), "{}", page.text);
    assert!(page.text.contains("Body text with"), "{}", page.text);
    assert!(page.text.contains("a link"), "{}", page.text);
    assert!(page.text.contains("Second paragraph."), "{}", page.text);
    assert!(!page.text.contains("MENU ITEM"), "{}", page.text);
    assert!(!page.text.contains("FOOTER TEXT"), "{}", page.text);
    assert_eq!(page.total_chars, page.text.chars().count());
}

#[tokio::test]
async fn plain_text_format_has_no_markdown() {
    let server = Server::start(vec![("/page", Reply::ok("text/html", ARTICLE))]);
    let page =
        WebFetchHelpers::fetch_in(FetchPolicy::local(), &server.url("/page"), WebFormat::Text)
            .await
            .unwrap();
    assert!(page.text.contains("Real Heading"), "{}", page.text);
    assert!(page.text.contains("a link"), "{}", page.text);
    assert!(!page.text.contains('#'), "{}", page.text);
    assert!(!page.text.contains("]("), "{}", page.text);
}

#[tokio::test]
async fn redirects_are_followed_and_reported() {
    let server = Server::start(vec![
        ("/old", Reply::redirect("/new")),
        ("/new", Reply::ok("text/plain", "new place")),
    ]);
    let page = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/old"),
        WebFormat::Markdown,
    )
    .await
    .unwrap();
    assert!(page.url.ends_with("/new"), "{}", page.url);
    assert_eq!(page.redirects, vec![server.url("/new")]);
    assert_eq!(page.text, "new place");
}

#[tokio::test]
async fn too_many_redirects_is_an_error() {
    let server = Server::start(vec![("/loop", Reply::redirect("/loop"))]);
    let err = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/loop"),
        WebFormat::Markdown,
    )
    .await
    .unwrap_err();
    assert!(err.contains("redirects more than"), "{err}");
}

#[tokio::test]
async fn a_second_read_comes_from_the_cache() {
    let server = Server::start(vec![("/page", Reply::ok("text/plain", "same text"))]);
    let url = server.url("/page");
    let first = WebFetchHelpers::fetch_in(FetchPolicy::local(), &url, WebFormat::Markdown)
        .await
        .unwrap();
    assert!(!first.from_cache);
    let second = WebFetchHelpers::fetch_in(FetchPolicy::local(), &url, WebFormat::Markdown)
        .await
        .unwrap();
    assert!(second.from_cache);
    assert_eq!(second.text, first.text);
}

#[tokio::test]
async fn a_large_body_is_cut_at_the_byte_limit() {
    let big = "a".repeat(MAX_BODY_BYTES + 1024);
    let server = Server::start(vec![("/big", Reply::ok("text/plain", big))]);
    let page = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/big"),
        WebFormat::Markdown,
    )
    .await
    .unwrap();
    assert!(page.cut);
    assert_eq!(page.total_chars, MAX_BODY_BYTES);
}

#[tokio::test]
async fn other_content_types_are_errors_that_name_the_type() {
    let server = Server::start(vec![(
        "/doc.pdf",
        Reply::ok("application/pdf", "%PDF-1.7".as_bytes().to_vec()),
    )]);
    let err = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/doc.pdf"),
        WebFormat::Markdown,
    )
    .await
    .unwrap_err();
    assert!(err.contains("application/pdf"), "{err}");
}

#[tokio::test]
async fn an_error_status_is_reported_with_its_body() {
    let server = Server::start(vec![]);
    let err = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/gone"),
        WebFormat::Markdown,
    )
    .await
    .unwrap_err();
    assert!(err.contains("HTTP 404"), "{err}");
}

#[tokio::test]
async fn a_one_byte_charset_is_decoded() {
    let mut body = b"caf".to_vec();
    body.push(0xe9);
    let reply = Reply::ok("text/plain", body).charset("iso-8859-1");
    let server = Server::start(vec![("/latin", reply)]);
    let page = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/latin"),
        WebFormat::Markdown,
    )
    .await
    .unwrap();
    assert_eq!(page.text, "café");
}

#[tokio::test]
async fn the_meta_charset_is_used_when_the_headers_name_none() {
    // Shift_JIS for "日本語" (0x93 0xFA 0x96 0x7B 0x8C 0xEA) in a page whose header has
    // no charset.
    let mut body =
        b"<html><head><meta charset=\"shift_jis\"><title>t</title></head><body><p>".to_vec();
    body.extend_from_slice(&[0x93, 0xFA, 0x96, 0x7B, 0x8C, 0xEA]);
    body.extend_from_slice(b"</p></body></html>");
    let server = Server::start(vec![("/jp", Reply::ok("text/html", body))]);
    let page = WebFetchHelpers::fetch_in(
        FetchPolicy::local(),
        &server.url("/jp"),
        WebFormat::Markdown,
    )
    .await
    .unwrap();
    assert!(page.text.contains("日本語"), "{}", page.text);
    assert!(!page.text.contains('\u{fffd}'), "{}", page.text);
}

#[test]
fn any_encoding_label_follows_the_encoding_standard() {
    // Windows-1252 0x93/0x94 are curly quotes; Latin-1 has no such characters there.
    assert_eq!(decode(&[0x93, b'a', 0x94], Some("iso-8859-1")), "“a”");
    // GBK "中文": 0xD6 0xD0 0xCE 0xC4.
    assert_eq!(decode(&[0xd6, 0xd0, 0xce, 0xc4], Some("gbk")), "中文");
    // A byte-order mark wins over the label.
    let utf8_bom = b"\xef\xbb\xbfhi";
    assert_eq!(decode(utf8_bom, Some("windows-1251")), "hi");
    // An unknown label falls back to UTF-8.
    assert_eq!(decode(b"ok", Some("no-such-charset")), "ok");
}

#[test]
fn only_public_addresses_pass_the_guard() {
    for public in [
        "8.8.8.8",
        "1.1.1.1",
        "93.184.216.34",
        "2606:2800:220:1:248:1893:25c8:1946",
    ] {
        assert!(is_public(public.parse().unwrap()), "{public}");
    }
    for blocked in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.0.1",
        "169.254.169.254",
        "100.127.0.1",
        "0.0.0.0",
        "::1",
        "fd00::1",
        "::ffff:127.0.0.1",
        "::",
        "::7f00:1",
        "::10.0.0.1",
        "2002:7f00:1::",
        "2002:808:808::1",
        "fec0::1",
        "feff::1",
    ] {
        assert!(!is_public(blocked.parse().unwrap()), "{blocked}");
    }
}

#[test]
fn text_keeps_its_single_newlines_and_its_indentation() {
    let json = "{\n  \"a\": [\n    1\n  ]\n}";
    assert_eq!(tidy(json), json);
    let table = "| a | b |\n| --- | --- |\n| 1 | 2 |";
    assert_eq!(tidy(table), table);
    let code = "```\nfn f() {\n    g(1,  2);\n}\n```";
    assert_eq!(tidy(code), code);
    assert_eq!(tidy("\n\n    a  \r\n\n\n\n\tb\n\n"), "    a\n\n\tb");
}

const RICH: &str = "<html><body><main>
    <p>one
       two</p>
    <table><thead><tr><th>h1</th><th>h2</th></tr></thead>
      <tbody><tr><td>a</td><td>b</td></tr></tbody></table>
    <pre><code>fn f() {
    g(1,  2);
}</code></pre>
    <ul><li>x<ul><li>y</li></ul></li></ul>
</main></body></html>";

#[test]
fn a_table_and_a_code_block_of_a_page_keep_their_lines() {
    let (_, markdown) = extract::html(RICH, WebFormat::Markdown).unwrap();
    let rows: Vec<&str> = markdown.lines().filter(|l| l.starts_with('|')).collect();
    assert_eq!(rows.len(), 3, "{markdown}");
    assert!(markdown.contains(&rows.join("\n")), "{markdown}");
    assert!(
        markdown.contains("```\nfn f() {\n    g(1,  2);\n}\n```"),
        "{markdown}"
    );
    let (_, text) = extract::html(RICH, WebFormat::Text).unwrap();
    assert!(text.contains("one\ntwo"), "{text}");
    assert!(text.contains("h1 h2\n"), "{text}");
    assert!(text.contains("a b\n"), "{text}");
    assert!(text.contains("fn f() {\n    g(1,  2);\n}"), "{text}");
}

#[test]
fn a_page_nested_too_deep_is_an_error_and_a_page_at_the_limit_is_read() {
    for format in [WebFormat::Markdown, WebFormat::Text] {
        for tag in ["div", "b", "ul><li", "blockquote", "span"] {
            let html = format!("<{tag}>").repeat(MAX_BODY_BYTES / (tag.len() + 2));
            let err = extract::html(&html, format).unwrap_err();
            assert!(err.contains("nested deeper"), "{tag}: {err}");
            // `html`, `body` and the text are levels too.
            let levels = if tag.contains('>') { 126 } else { 253 };
            let html = format!("{}deep", format!("<{tag}>").repeat(levels));
            let (_, text) = extract::html(&html, format).unwrap();
            assert!(text.contains("deep"), "{tag}: {text}");
        }
    }
}

#[test]
fn a_read_does_not_keep_a_page_in_the_cache_longer() {
    let page = WebPage {
        url: "https://example.com/".to_string(),
        status: 200,
        content_type: "text/plain".to_string(),
        title: None,
        text: "x".to_string(),
        total_chars: 1,
        cut: false,
        redirects: Vec::new(),
        from_cache: false,
    };
    cache_put("ttl", &page);
    let fetched = Instant::now();
    let minute = Duration::from_mins(1);
    assert!(cache_get("ttl", fetched + CACHE_TTL / 2).is_some());
    assert!(cache_get("ttl", fetched + CACHE_TTL + minute).is_none());
}

#[tokio::test]
async fn a_redirect_to_a_host_the_user_did_not_allow_stops() {
    let page = Server::start(vec![("/page", Reply::ok("text/plain", "other host"))]);
    let other = format!("http://localhost:{}/page", page.addr.port());
    let server = Server::start(vec![("/go", Reply::redirect(&other))]);
    let url = server.url("/go");
    let mut hosts = BTreeSet::from(["127.0.0.1".to_string()]);
    let err = WebFetchHelpers::fetch_in(FetchPolicy::local().within(&hosts), &url, WebFormat::Text)
        .await
        .unwrap_err();
    assert!(
        err.contains(&other) && err.contains("another host"),
        "{err}"
    );
    hosts.insert("localhost".to_string());
    let read =
        WebFetchHelpers::fetch_in(FetchPolicy::local().within(&hosts), &url, WebFormat::Text)
            .await
            .unwrap();
    assert_eq!(read.text, "other host");
    // The page is in the cache now; the hosts still count.
    hosts.remove("localhost");
    let cached =
        WebFetchHelpers::fetch_in(FetchPolicy::local().within(&hosts), &url, WebFormat::Text).await;
    assert!(cached.is_err(), "{cached:?}");
}
