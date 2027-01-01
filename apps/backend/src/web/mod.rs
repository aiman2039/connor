//! `web_fetch`: one public web page as Markdown or plain text.
//!
//! A shell command (`curl`) reads a page too, but with no limits and with the user's
//! network. This module reads a page for the model with these limits:
//! - `http` and `https` only;
//! - every address the host resolves to must be public: loopback, private, link-local,
//!   carrier-grade NAT, documentation and the cloud metadata addresses are refused, and
//!   each redirect hop is checked again (`FetchPolicy`, at most [`MAX_REDIRECTS`] hops);
//! - at most [`MAX_BODY_BYTES`] bytes and [`TIMEOUT`] per request; the HTTP client follows
//!   no redirect by itself, so the guard sees every hop;
//! - text only: HTML comes back as its main content (Markdown or plain text), other text
//!   types as they are; a PDF, an image or an archive is an error that names the type;
//! - the page stays in the process for [`CACHE_TTL`], so a second read sends nothing;
//! - a thread cannot turn the checks off: [`FetchPolicy`] is not public API.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};
use url::{Host, Url};

mod extract;
#[cfg(test)]
mod tests;

/// Redirect hops followed at most.
const MAX_REDIRECTS: usize = 5;
/// Bytes of a page body read at most.
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Bytes of a failed answer that go into its message.
const MAX_ERROR_BYTES: usize = 600;
/// Time limit of one request, redirects and body included.
const TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a page stays in the process cache.
const CACHE_TTL: Duration = Duration::from_mins(15);
/// Pages the cache holds; the oldest is dropped first.
const CACHE_MAX: usize = 16;
/// What `web_fetch` asks for, in the order it prefers it.
const ACCEPT_HEADER: &str = "text/markdown;q=1.0, text/html;q=0.9, text/plain;q=0.8, */*;q=0.1";

/// What a fetch may reach. A thread always gets [`FetchPolicy::public`]; tests pass
/// [`FetchPolicy::local`] to read their own server on the loopback address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FetchPolicy {
    /// Read loopback and private addresses too (tests only).
    allow_local: bool,
}

impl FetchPolicy {
    /// Only public addresses: the policy of every tool call.
    pub(crate) const fn public() -> Self {
        Self { allow_local: false }
    }

    /// Loopback and private addresses too, for a test server on this machine.
    #[cfg(test)]
    pub(crate) const fn local() -> Self {
        Self { allow_local: true }
    }
}

/// How the text of a page comes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFormat {
    /// HTML as Markdown, its main content only; other text as it is.
    Markdown,
    /// Plain text: no Markdown syntax.
    Text,
}

impl WebFormat {
    /// The format named here (`markdown` or `text`), or `None`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "markdown" => Some(Self::Markdown),
            "text" => Some(Self::Text),
            _ => None,
        }
    }
}

/// One fetched page.
#[derive(Clone, Debug)]
pub struct WebPage {
    /// The URL that answered, after the redirects.
    pub url: String,
    /// The HTTP status code (2xx).
    pub status: u16,
    /// The `Content-Type` header as it came.
    pub content_type: String,
    /// The `<title>` of an HTML page.
    pub title: Option<String>,
    /// The text in the requested format. The caller cuts it.
    pub text: String,
    /// Characters in [`WebPage::text`].
    pub total_chars: usize,
    /// True when the body was larger than [`MAX_BODY_BYTES`] and was cut.
    pub cut: bool,
    /// The URLs passed through, in order.
    pub redirects: Vec<String>,
    /// True when the answer came from the cache, not the network.
    pub from_cache: bool,
}

pub struct WebFetchHelpers;

impl WebFetchHelpers {
    /// Reads `url` and returns its text: public addresses only.
    pub async fn fetch(url: &str, format: WebFormat) -> Result<WebPage, String> {
        Self::fetch_in(FetchPolicy::public(), url, format).await
    }

    async fn fetch_in(
        policy: FetchPolicy,
        url: &str,
        format: WebFormat,
    ) -> Result<WebPage, String> {
        let mut current =
            Url::parse(url.trim()).map_err(|err| format!("`{url}` is not a URL: {err}"))?;
        let key = format!("{} {current}", format_name(format));
        if let Some(page) = cache_get(&key) {
            return Ok(WebPage {
                from_cache: true,
                ..page
            });
        }
        let mut redirects = Vec::new();
        loop {
            Self::check_scheme(&current)?;
            let (host, addrs) = Self::resolve(&current, policy).await?;
            let response = Self::send(&current, &host, &addrs).await?;
            let status = response.status();
            if status.is_redirection() {
                let Some(next) = Self::location(&current, &response) else {
                    return Err(format!(
                        "`{current}` answered HTTP {status} with no `Location` header"
                    ));
                };
                if redirects.len() >= MAX_REDIRECTS {
                    return Err(format!(
                        "`{url}` redirects more than {MAX_REDIRECTS} times: {}",
                        redirects.join(" -> ")
                    ));
                }
                redirects.push(next.to_string());
                current = next;
                continue;
            }
            if !status.is_success() {
                let body = read_capped(response, MAX_ERROR_BYTES).await?.0;
                let excerpt = String::from_utf8_lossy(&body);
                return Err(format!(
                    "`{current}` answered HTTP {status}{}",
                    excerpt_line(&excerpt)
                ));
            }
            let content_type = header(&response, CONTENT_TYPE.as_str());
            let kind = kind_of(&current, &content_type)?;
            let (body, cut) = read_capped(response, MAX_BODY_BYTES).await?;
            let decoded = decode(&body, charset_of(&content_type, &body).as_deref());
            let (title, text) = match kind {
                Kind::Html => extract::html(&decoded, format),
                Kind::Text => (None, normalize(&decoded)),
            };
            let text = text.trim().to_string();
            let total_chars = text.chars().count();
            let page = WebPage {
                url: current.to_string(),
                status: status.as_u16(),
                content_type,
                title,
                text,
                total_chars,
                cut,
                redirects: redirects.clone(),
                from_cache: false,
            };
            cache_put(&key, &page);
            return Ok(page);
        }
    }

    /// `http` and `https` only: a URL names a page, not a file or a local service.
    fn check_scheme(url: &Url) -> Result<(), String> {
        match url.scheme() {
            "http" | "https" => Ok(()),
            other => Err(format!(
                "`{url}` uses `{other}`; web_fetch reads `http` and `https` pages only"
            )),
        }
    }

    /// The host and the addresses it resolves to, all of them checked against the policy.
    async fn resolve(url: &Url, policy: FetchPolicy) -> Result<(String, Vec<SocketAddr>), String> {
        let port = url
            .port_or_known_default()
            .ok_or_else(|| format!("`{url}` has no port"))?;
        let host = url
            .host_str()
            .ok_or_else(|| format!("`{url}` has no host"))?
            .to_string();
        let addrs: Vec<SocketAddr> = match url.host() {
            Some(Host::Ipv4(ip)) => vec![SocketAddr::new(IpAddr::V4(ip), port)],
            Some(Host::Ipv6(ip)) => vec![SocketAddr::new(IpAddr::V6(ip), port)],
            _ => tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|err| format!("cannot look up `{host}`: {err}"))?
                .collect(),
        };
        if addrs.is_empty() {
            return Err(format!("`{host}` has no address"));
        }
        if !policy.allow_local
            && let Some(blocked) = addrs.iter().find(|a| !is_public(a.ip()))
        {
            return Err(format!(
                "`{host}` resolves to {}, not a public address: web_fetch reads public pages only. Ask the user for the page, or for a copy of it.",
                blocked.ip()
            ));
        }
        Ok((host, addrs))
    }

    /// One request, no redirect followed. The client may only reach the checked addresses.
    async fn send(
        url: &Url,
        host: &str,
        addrs: &[SocketAddr],
    ) -> Result<reqwest::Response, String> {
        let mut builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("connor/", env!("CARGO_PKG_VERSION")));
        if !matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_))) {
            builder = builder.resolve_to_addrs(host, addrs);
        }
        let client = builder
            .build()
            .map_err(|err| format!("cannot build the HTTP client: {err}"))?;
        client
            .get(url.clone())
            .header(ACCEPT, ACCEPT_HEADER)
            .send()
            .await
            .map_err(|err| format!("cannot fetch `{url}`: {err}"))
    }

    /// The next URL of a redirect, resolved against the one that answered.
    fn location(current: &Url, response: &reqwest::Response) -> Option<Url> {
        let location = response.headers().get(LOCATION)?.to_str().ok()?;
        current.join(location.trim()).ok()
    }
}

/// Text pages come back; anything else is an error that names its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Html,
    Text,
}

fn kind_of(url: &Url, content_type: &str) -> Result<Kind, String> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let html = ["text/html", "application/xhtml+xml"].contains(&mime.as_str());
    let text = mime.starts_with("text/")
        || [
            "application/json",
            "application/xml",
            "application/javascript",
        ]
        .contains(&mime.as_str())
        || mime.ends_with("+json")
        || mime.ends_with("+xml");
    if html {
        Ok(Kind::Html)
    } else if text {
        Ok(Kind::Text)
    } else {
        Err(format!(
            "`{url}` is `{}`, not text: web_fetch reads HTML, plain text, JSON and XML pages",
            if mime.is_empty() { "unknown" } else { &mime }
        ))
    }
}

/// A header of the answer, or an empty string.
fn header(response: &reqwest::Response, name: &str) -> String {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// The `charset` of the headers, else the one in the document's `<meta>`, else `None`.
fn charset_of(content_type: &str, body: &[u8]) -> Option<String> {
    let of_header = content_type
        .split(';')
        .skip(1)
        .filter_map(|param| param.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
        .map(|(_, value)| value.trim().trim_matches('"').to_ascii_lowercase());
    if of_header.is_some() {
        return of_header;
    }
    // `<meta charset="…">` in the first 4 KB of the document.
    let head = String::from_utf8_lossy(&body[..body.len().min(4096)]).to_ascii_lowercase();
    let rest = head.split("charset").nth(1)?;
    let value = rest.split(['=', '"', '\'']).find(|part| !part.is_empty())?;
    let name: String = value
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    Some(name).filter(|name| !name.is_empty())
}

/// The text of the body in its own charset: a byte-order mark wins, else the label of
/// the headers or the `<meta>`, else UTF-8. Labels follow the Encoding Standard (WHATWG),
/// so `iso-8859-1` is Windows-1252, as it is in browsers. A byte that does not fit its
/// encoding becomes the replacement character; the read never fails.
fn decode(body: &[u8], charset: Option<&str>) -> String {
    let encoding = charset
        .and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

/// The body read at most `max` bytes, and whether it was cut.
async fn read_capped(response: reqwest::Response, max: usize) -> Result<(Vec<u8>, bool), String> {
    use futures_util::StreamExt;
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| format!("cannot read the page: {err}"))?;
        let room = max.saturating_sub(body.len());
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            return Ok((body, true));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((body, false))
}

/// A public address: not loopback, private, link-local, carrier-grade NAT, documentation,
/// reserved, multicast or unspecified.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or_else(|| is_public_v6(v6), is_public_v4),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let blocked = ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        // 100.64.0.0/10: carrier-grade NAT.
        || (a == 100 && (64..128).contains(&b))
        // 192.0.0.0/24: IETF protocol assignments.
        || (a == 192 && b == 0 && c == 0)
        // 198.18.0.0/15: benchmarking.
        || (a == 198 && (b == 18 || b == 19))
        // 192.88.99.0/24: 6to4 relay anycast.
        || (a == 192 && b == 88 && c == 99);
    !blocked
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.octets()[0];
    let blocked = ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // fc00::/7: unique local.
        || (first & 0xfe) == 0xfc
        // fe80::/10: link-local.
        || (first == 0xfe && (ip.octets()[1] & 0xc0) == 0x80)
        // 2001:db8::/32: documentation.
        || (ip.segments()[0] == 0x2001 && ip.segments()[1] == 0xdb8)
        // 64:ff9b::/96: NAT64 to an address that may be private.
        || ip.segments()[0] == 0x0064 && ip.segments()[1] == 0xff9b;
    !blocked
}

fn format_name(format: WebFormat) -> &'static str {
    match format {
        WebFormat::Markdown => "markdown",
        WebFormat::Text => "text",
    }
}

/// Trims the text of a failed answer to one short line for its message.
fn excerpt_line(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let mut out = String::from(": ");
    for (i, ch) in flat.chars().enumerate() {
        if i >= MAX_ERROR_BYTES / 4 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Collapses runs of spaces and blank lines and trims each line's end.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0_usize;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            for _ in 0..blank.min(1) {
                out.push('\n');
            }
            if blank == 0 {
                out.push('\n');
            }
        }
        blank = 0;
        let _ = writeln!(out, "{}", collapse_spaces(line));
    }
    out.trim().to_string()
}

/// Plain text from a server: lines as they are, only trimmed.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0_usize;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            let breaks = if blank == 0 { 1 } else { 2 };
            for _ in 0..breaks {
                out.push('\n');
            }
        }
        blank = 0;
        let _ = writeln!(out, "{line}");
    }
    out
}

/// Spaces and tabs inside a line to one space.
fn collapse_spaces(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut space = false;
    for ch in line.chars() {
        if ch == ' ' || ch == '\t' {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    out
}

/// The pages read in this process, newest last used.
fn cache() -> &'static Mutex<HashMap<String, (Instant, WebPage)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, WebPage)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get(key: &str) -> Option<WebPage> {
    let mut map = cache().lock().ok()?;
    let (at, page) = map.get(key)?;
    if at.elapsed() > CACHE_TTL {
        map.remove(key);
        return None;
    }
    let page = page.clone();
    map.insert(key.to_string(), (Instant::now(), page.clone()));
    Some(page)
}

fn cache_put(key: &str, page: &WebPage) {
    let Ok(mut map) = cache().lock() else {
        return;
    };
    map.retain(|_, (at, _)| at.elapsed() <= CACHE_TTL);
    while map.len() >= CACHE_MAX {
        let oldest = map
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => {
                map.remove(&key);
            }
            None => break,
        }
    }
    map.insert(key.to_string(), (Instant::now(), page.clone()));
}
