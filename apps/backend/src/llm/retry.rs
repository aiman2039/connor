//! Bounded retries for model calls.
//!
//! The body of a reply is read in full before anything looks at it. A failure therefore
//! never leaves part of a reply in use, and a retry starts clean. A reply that was read in
//! full is never retried, even when it cannot be decoded.
//!
//! A streamed call ([`RetryHelpers::open`]) is retried the same way until the header of a
//! 2xx reply arrives. `super::sse` decides what happens when the stream breaks after that.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;

use super::{LlmError, RateLimit};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const SECONDS_PER_DAY: i64 = 86_400;

pub(super) struct RetryPolicy {
    /// All tries, including the first.
    pub(super) max_attempts: u32,
    pub(super) base_delay: Duration,
    pub(super) max_delay: Duration,
    /// A server that asks for a longer wait gets no retry: the error goes to the user.
    pub(super) max_retry_after: Duration,
    /// A stream that sends nothing for this long has stalled. Models that think can be
    /// silent for minutes.
    pub(super) idle: Duration,
}

impl RetryPolicy {
    pub(super) const STANDARD: Self = Self {
        max_attempts: 4,
        base_delay: Duration::from_millis(500),
        max_delay: Duration::from_secs(8),
        max_retry_after: Duration::from_mins(1),
        idle: Duration::from_mins(5),
    };

    /// How long to wait before the next try, or `None` to stop. `attempt` counts from 0.
    fn delay(&self, hint: &RetryHint, attempt: u32) -> Option<Duration> {
        if attempt + 1 >= self.max_attempts {
            return None;
        }
        match hint {
            RetryHint::Never => None,
            RetryHint::Backoff => Some(self.backoff(attempt)),
            RetryHint::After(wait) if *wait > self.max_retry_after => None,
            RetryHint::After(wait) => Some(*wait + self.base_delay.mul_f64(RetryHelpers::jitter())),
        }
    }

    /// Exponential, capped, with jitter over the upper half of the window.
    fn backoff(&self, attempt: u32) -> Duration {
        let window = self
            .base_delay
            .saturating_mul(2u32.saturating_pow(attempt))
            .min(self.max_delay);
        window / 2 + (window / 2).mul_f64(RetryHelpers::jitter())
    }
}

/// What a failed try says about the next one.
enum RetryHint {
    Never,
    Backoff,
    After(Duration),
}

struct Failure {
    error: LlmError,
    hint: RetryHint,
}

/// A 2xx reply: read in full, or open with its body unread.
enum Reply {
    Text(String),
    Open(reqwest::Response),
}

pub(super) struct RetryHelpers;

impl RetryHelpers {
    /// Sends `request` up to the policy's limit and returns the full body of a 2xx reply.
    pub(super) async fn send(
        request: reqwest::RequestBuilder,
        url: &str,
        policy: &RetryPolicy,
    ) -> Result<String, LlmError> {
        match Self::run(request, url, policy, true).await? {
            Reply::Text(text) => Ok(text),
            Reply::Open(response) => response.text().await.map_err(|err| LlmError::Transport {
                url: url.to_string(),
                reason: err.to_string(),
            }),
        }
    }

    /// Sends `request` up to the policy's limit and returns a 2xx reply with its body
    /// unread (a stream). A non-2xx reply is read in full and handled as in [`Self::send`].
    pub(super) async fn open(
        request: reqwest::RequestBuilder,
        url: &str,
        policy: &RetryPolicy,
    ) -> Result<reqwest::Response, LlmError> {
        match Self::run(request, url, policy, false).await? {
            Reply::Open(response) => Ok(response),
            Reply::Text(_) => Err(LlmError::Decode {
                reason: "the reply was read in full where a stream was asked for".to_string(),
            }),
        }
    }

    async fn run(
        request: reqwest::RequestBuilder,
        url: &str,
        policy: &RetryPolicy,
        whole: bool,
    ) -> Result<Reply, LlmError> {
        let request = if whole {
            request.timeout(super::HttpHelpers::TIMEOUT)
        } else {
            request
        };
        // A stream's own limit covers the time until its header arrives.
        let one = async |request| {
            let call = Self::attempt(request, url, whole);
            if whole {
                return call.await;
            }
            tokio::time::timeout(policy.idle, call)
                .await
                .unwrap_or_else(|_| {
                    Err(Failure {
                        error: Self::stalled(url, policy.idle),
                        hint: RetryHint::Never,
                    })
                })
        };
        let mut attempt = 0;
        loop {
            let Some(current) = request.try_clone() else {
                return one(request).await.map_err(|f| f.error);
            };
            let failure = match one(current).await {
                Ok(reply) => return Ok(reply),
                Err(failure) => failure,
            };
            let Some(delay) = policy.delay(&failure.hint, attempt) else {
                return Err(failure.error);
            };
            tracing::warn!(
                "model call failed (try {}), retry in {delay:?}: {}",
                attempt + 1,
                failure.error
            );
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    /// The server sent nothing for `idle`.
    pub(super) fn stalled(url: &str, idle: Duration) -> LlmError {
        LlmError::Transport {
            url: url.to_string(),
            reason: format!("the model sent nothing for {} s", idle.as_secs_f32()),
        }
    }

    /// One try. `whole`: read the body of a 2xx reply too; else leave it unread.
    async fn attempt(
        request: reqwest::RequestBuilder,
        url: &str,
        whole: bool,
    ) -> Result<Reply, Failure> {
        let response = request
            .send()
            .await
            .map_err(|err| Self::transport_failure(url, &err))?;
        let status = response.status();
        if status.is_success() && !whole {
            return Ok(Reply::Open(response));
        }
        let now = SystemTime::now();
        let hint = Self::status_hint(status.as_u16(), response.headers(), now);
        let headers = response.headers().clone();
        let text = response
            .text()
            .await
            .map_err(|err| Self::transport_failure(url, &err))?;
        if status.is_success() {
            return Ok(Reply::Text(text));
        }
        let error = match RateLimit::from_http(status.as_u16(), &headers, &text, now) {
            Some(limit) => LlmError::RateLimited {
                url: url.to_string(),
                limit,
            },
            None => LlmError::Http {
                url: url.to_string(),
                status: status.as_u16(),
                body: text,
            },
        };
        Err(Failure { error, hint })
    }

    fn transport_failure(url: &str, err: &reqwest::Error) -> Failure {
        Failure {
            error: LlmError::Transport {
                url: url.to_string(),
                reason: err.to_string(),
            },
            hint: if Self::is_retryable(err) {
                RetryHint::Backoff
            } else {
                RetryHint::Never
            },
        }
    }

    /// A connect failure or a dropped connection. The total timeout is not one: it already
    /// cost the user ten minutes.
    fn is_retryable(err: &reqwest::Error) -> bool {
        !err.is_builder() && !err.is_redirect() && (err.is_connect() || !err.is_timeout())
    }

    fn status_hint(status: u16, headers: &HeaderMap, now: SystemTime) -> RetryHint {
        if !matches!(status, 408 | 429 | 500..=599) {
            return RetryHint::Never;
        }
        Self::retry_after(headers, now).map_or(RetryHint::Backoff, RetryHint::After)
    }

    pub(super) fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
        let text = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        };
        if let Some(ms) = text("retry-after-ms").and_then(|v| v.parse::<u64>().ok()) {
            return Some(Duration::from_millis(ms));
        }
        let value = text("retry-after")?;
        if let Ok(seconds) = value.parse::<u64>() {
            return Some(Duration::from_secs(seconds));
        }
        let date = Self::parse_http_date(value)?;
        Some(date.duration_since(now).unwrap_or(Duration::ZERO))
    }

    /// The HTTP-date form servers must send: `Sun, 06 Nov 1994 08:49:37 GMT`.
    fn parse_http_date(value: &str) -> Option<SystemTime> {
        let mut parts = value.split_ascii_whitespace();
        let (_weekday, day, month, year, time, zone) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if zone != "GMT" {
            return None;
        }
        let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
        let days = Self::days_from_epoch(year.parse().ok()?, month, day.parse().ok()?);
        let mut clock = time.split(':').map(str::parse::<i64>);
        let (hours, minutes, seconds) = (
            clock.next()?.ok()?,
            clock.next()?.ok()?,
            clock.next()?.ok()?,
        );
        let total = days * SECONDS_PER_DAY + hours * 3600 + minutes * 60 + seconds;
        Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(total).ok()?))
    }

    /// Days since 1970-01-01 in the proleptic Gregorian calendar.
    pub(super) fn days_from_epoch(year: i64, month: i64, day: i64) -> i64 {
        let year = if month <= 2 { year - 1 } else { year };
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let shifted_month = (month + 9) % 12;
        let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    /// A random value in `0.0..1.0`, from the random bits of a v4 UUID.
    fn jitter() -> f64 {
        f64::from(uuid::Uuid::new_v4().as_fields().0) / (f64::from(u32::MAX) + 1.0)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use reqwest::header::HeaderValue;
    use serde_json::{Value, json};

    use super::super::HttpHelpers;
    use super::*;

    const FAST: RetryPolicy = RetryPolicy {
        max_attempts: 4,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(4),
        max_retry_after: Duration::from_secs(5),
        idle: Duration::from_secs(5),
    };

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
    }

    fn read_request(stream: &mut std::net::TcpStream) {
        let mut seen = Vec::new();
        let mut chunk = [0u8; 1024];
        while let Ok(read) = stream.read(&mut chunk) {
            if read == 0 {
                break;
            }
            seen.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
            let Some(head_end) = text.find("\r\n\r\n") else {
                continue;
            };
            let length = text
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            if seen.len() >= head_end + 4 + length {
                break;
            }
        }
    }

    /// Answers one connection per item in `replies`, then stops listening. `""` closes the
    /// connection with no reply.
    fn serve(replies: Vec<String>) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, hits)
    }

    async fn call(replies: Vec<String>) -> (Result<Value, LlmError>, usize) {
        let (url, hits) = serve(replies);
        let client = HttpHelpers::client(&url).unwrap();
        let result =
            HttpHelpers::post_json_with(client.post(&url), &url, &json!({"a": 1}), &FAST).await;
        (result, hits.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn a_retryable_status_is_retried_until_it_works() {
        let (result, hits) = call(vec![
            reply("429 Too Many", "retry-after: 0\r\n", "slow"),
            reply("529 Overloaded", "", "busy"),
            reply("200 OK", "", r#"{"ok":true}"#),
        ])
        .await;
        assert_eq!(result.unwrap(), json!({"ok": true}));
        assert_eq!(hits, 3);
    }

    #[tokio::test]
    async fn retries_stop_at_the_limit_and_return_the_last_error() {
        let (result, hits) = call(vec![reply("503 Busy", "", "no"); 6]).await;
        assert!(matches!(result, Err(LlmError::Http { status: 503, .. })));
        assert_eq!(hits, 4);
    }

    #[tokio::test]
    async fn a_client_error_is_not_retried() {
        let (result, hits) =
            call(vec![reply("400 Bad", "", "bad"), reply("200 OK", "", "{}")]).await;
        assert!(matches!(result, Err(LlmError::Http { status: 400, .. })));
        assert_eq!(hits, 1);
    }

    #[tokio::test]
    async fn a_wait_over_the_cap_is_not_slept() {
        let (result, hits) = call(vec![
            reply("429 Too Many", "retry-after: 3600\r\n", "later"),
            reply("200 OK", "", "{}"),
        ])
        .await;
        let Err(LlmError::RateLimited { limit, .. }) = result else {
            panic!("{result:?}");
        };
        assert_eq!(limit.status, Some(429));
        assert!(limit.reset_ms.is_some());
        assert_eq!(hits, 1);
    }

    #[tokio::test]
    async fn a_dropped_connection_is_retried() {
        let (result, hits) = call(vec![String::new(), reply("200 OK", "", "{}")]).await;
        assert_eq!(result.unwrap(), json!({}));
        assert_eq!(hits, 2);
    }

    #[tokio::test]
    async fn a_partial_body_is_dropped_and_the_request_sent_again() {
        let cut =
            "HTTP/1.1 200 OK\r\ncontent-length: 100\r\nconnection: close\r\n\r\n{\"pa".to_string();
        let (result, hits) = call(vec![cut, reply("200 OK", "", r#"{"whole":1}"#)]).await;
        assert_eq!(result.unwrap(), json!({"whole": 1}));
        assert_eq!(hits, 2);
    }

    #[tokio::test]
    async fn a_full_reply_that_cannot_be_decoded_is_not_retried() {
        let (result, hits) = call(vec![
            reply("200 OK", "", "not json"),
            reply("200 OK", "", "{}"),
        ])
        .await;
        assert!(matches!(result, Err(LlmError::Decode { .. })));
        assert_eq!(hits, 1);
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn retry_after_reads_each_form() {
        let now = UNIX_EPOCH + Duration::from_secs(784_111_700);
        let read = |pairs: &[(&'static str, &'static str)]| {
            RetryHelpers::retry_after(&headers(pairs), now)
        };
        assert_eq!(read(&[("retry-after", "7")]), Some(Duration::from_secs(7)));
        assert_eq!(
            read(&[("retry-after-ms", "250"), ("retry-after", "7")]),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            read(&[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")]),
            Some(Duration::from_secs(77))
        );
        assert_eq!(
            read(&[("retry-after", "Sun, 06 Nov 1984 08:49:37 GMT")]),
            Some(Duration::ZERO)
        );
        assert_eq!(read(&[("retry-after", "soon")]), None);
        assert_eq!(read(&[]), None);
    }

    #[test]
    fn delays_are_bounded_and_jittered() {
        let hint = RetryHint::Backoff;
        for attempt in 0..3 {
            let delay = RetryPolicy::STANDARD.delay(&hint, attempt).unwrap();
            let window = Duration::from_millis(500 * 2u64.pow(attempt));
            assert!(delay >= window / 2 && delay <= window, "{delay:?}");
        }
        assert!(RetryPolicy::STANDARD.delay(&hint, 3).is_none());
        let huge = RetryPolicy::STANDARD.backoff(30);
        assert!(huge <= RetryPolicy::STANDARD.max_delay, "{huge:?}");
        let asked = RetryHint::After(Duration::from_secs(2));
        let delay = RetryPolicy::STANDARD.delay(&asked, 0).unwrap();
        assert!(delay >= Duration::from_secs(2), "{delay:?}");
        assert!(RetryPolicy::STANDARD.delay(&RetryHint::Never, 0).is_none());
    }
}
