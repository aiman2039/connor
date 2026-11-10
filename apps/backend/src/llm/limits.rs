//! Rate limits: a provider refused a call because a limit was hit, and when it resets.
//!
//! Sources, first match wins for the reset time:
//! - `retry-after-ms` / `retry-after` (seconds or an HTTP date);
//! - the reset header of each exhausted limit (its `remaining` is `0`), the latest one:
//!   Anthropic `anthropic-ratelimit-<kind>-reset` (RFC 3339), OpenAI
//!   `x-ratelimit-reset-<kind>` (`6m0s`), OpenRouter `x-ratelimit-reset` (ms);
//! - the text of a CLI agent's error (`usage limit reached|<epoch>`, `try again in 2 hours`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::retry::RetryHelpers;

/// Longest provider message kept, in characters.
const MAX_MESSAGE_CHARS: usize = 300;
/// A limit without a reset time counts as active this long after it was hit.
const UNKNOWN_RESET_MS: u64 = 15 * 60_000;
/// Limit families: Anthropic, then OpenAI, each `(remaining header, reset header)`.
const FAMILIES: [(&str, &str); 6] = [
    (
        "anthropic-ratelimit-requests-remaining",
        "anthropic-ratelimit-requests-reset",
    ),
    (
        "anthropic-ratelimit-tokens-remaining",
        "anthropic-ratelimit-tokens-reset",
    ),
    (
        "anthropic-ratelimit-input-tokens-remaining",
        "anthropic-ratelimit-input-tokens-reset",
    ),
    (
        "anthropic-ratelimit-output-tokens-remaining",
        "anthropic-ratelimit-output-tokens-reset",
    ),
    (
        "x-ratelimit-remaining-requests",
        "x-ratelimit-reset-requests",
    ),
    ("x-ratelimit-remaining-tokens", "x-ratelimit-reset-tokens"),
];
/// Words that name a limit in an error text (lowercase).
const LIMIT_WORDS: [&str; 10] = [
    "rate limit",
    "rate_limit",
    "ratelimit",
    "usage limit",
    "hit your limit",
    "limit reached",
    "too many requests",
    "insufficient_quota",
    "quota exceeded",
    "http 429",
];

/// A rate limit a provider reported. Kept in the thread's state record until its next run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RateLimit {
    /// The HTTP status, when the limit came from an HTTP reply (429).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub status: Option<u16>,
    /// When the limit resets, in ms since the epoch; `None` = the provider did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub reset_ms: Option<u64>,
    /// When the limit was hit, in ms since the epoch.
    pub at_ms: u64,
    /// What the provider said, on one line, cut to 300 characters.
    pub message: String,
}

impl std::fmt::Display for RateLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text(None))
    }
}

impl RateLimit {
    /// A limit from an HTTP reply: `None` unless the status is 429 or the body names a
    /// rate limit or quota error.
    pub(super) fn from_http(
        status: u16,
        headers: &HeaderMap,
        body: &str,
        now: SystemTime,
    ) -> Option<Self> {
        let parsed: Option<Value> = serde_json::from_str(body).ok();
        if status != 429 && !parsed.as_ref().is_some_and(Self::is_limit_body) {
            return None;
        }
        let at_ms = Self::ms(now);
        let reset_ms = RetryHelpers::retry_after(headers, now)
            .map(|wait| at_ms + Self::duration_ms(wait))
            .or_else(|| Self::header_reset(headers, now));
        let message = parsed
            .as_ref()
            .and_then(Self::body_message)
            .unwrap_or_else(|| body.to_string());
        Some(Self {
            status: Some(status),
            reset_ms,
            at_ms,
            message: Self::clip(&message),
        })
    }

    /// A limit in a 2xx JSON body (OpenRouter sends `{"error": {"code": 429}}`).
    pub(super) fn from_json(value: &Value, now: SystemTime) -> Option<Self> {
        if !Self::is_limit_body(value) {
            return None;
        }
        Some(Self {
            status: None,
            reset_ms: None,
            at_ms: Self::ms(now),
            message: Self::clip(&Self::body_message(value).unwrap_or_default()),
        })
    }

    /// A limit named in a CLI agent's error text; `None` when the text names none.
    pub fn from_text(text: &str, now_ms: u64) -> Option<Self> {
        let lower = text.to_ascii_lowercase();
        if !LIMIT_WORDS.iter().any(|w| lower.contains(w)) {
            return None;
        }
        Some(Self {
            status: None,
            reset_ms: Self::text_reset(&lower, now_ms),
            at_ms: now_ms,
            message: Self::clip(text),
        })
    }

    /// A limit in a CLI agent's reply text: only a short reply that says the account's
    /// limit is used up (a reply that talks about rate limits is not one).
    pub fn from_agent_reply(text: &str, now_ms: u64) -> Option<Self> {
        let lower = text.to_ascii_lowercase();
        let says = [
            "usage limit reached",
            "hit your limit",
            "hit your usage limit",
        ]
        .iter()
        .any(|w| lower.contains(w));
        if !says || text.chars().count() > 2 * MAX_MESSAGE_CHARS {
            return None;
        }
        Self::from_text(text, now_ms)
    }

    /// `true` while the limit holds: until its reset, or 15 minutes when no reset was given.
    pub fn is_active(&self, now_ms: u64) -> bool {
        match self.reset_ms {
            Some(reset) => reset > now_ms,
            None => self.at_ms + UNKNOWN_RESET_MS > now_ms,
        }
    }

    /// The thread notice: what was hit, when it resets and how long that is from now.
    pub fn notice(&self, now_ms: u64) -> String {
        let text = self.text(Some(now_ms));
        format!("R{}", &text[1..])
    }

    /// `rate limit hit (HTTP 429), resets at … (in 12 min): message`; the span only with
    /// `now_ms`.
    fn text(&self, now_ms: Option<u64>) -> String {
        let mut out = "rate limit hit".to_string();
        if let Some(status) = self.status {
            out.push_str(&format!(" (HTTP {status})"));
        }
        match self.reset_ms {
            Some(reset) => {
                out.push_str(&format!(", resets at {}", Self::utc(reset)));
                if let Some(now) = now_ms {
                    out.push_str(&format!(" (in {})", Self::span(reset.saturating_sub(now))));
                }
            }
            None => out.push_str(", reset time not given"),
        }
        if !self.message.is_empty() {
            out.push_str(&format!(": {}", self.message));
        }
        out
    }

    /// `2026-11-10 14:05 UTC`.
    pub fn utc(ms: u64) -> String {
        let secs = i64::try_from(ms / 1000).unwrap_or(i64::MAX);
        let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        let (year, month, day) = Self::civil(days);
        format!(
            "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
            rest / 3600,
            rest % 3600 / 60
        )
    }

    /// `45 s`, `12 min`, `3 h 5 min`, `2 d 4 h`.
    pub fn span(ms: u64) -> String {
        let secs = ms.div_ceil(1000);
        let (mins, hours, days) = (secs.div_ceil(60), secs / 3600, secs / 86_400);
        if secs < 60 {
            format!("{secs} s")
        } else if hours == 0 {
            format!("{mins} min")
        } else if days == 0 {
            format!("{hours} h {} min", secs % 3600 / 60)
        } else {
            format!("{days} d {} h", secs % 86_400 / 3600)
        }
    }

    fn is_limit_body(value: &Value) -> bool {
        let error = value.get("error").unwrap_or(value);
        let text = |key: &str| {
            error
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase()
        };
        let code_429 = error.get("code").and_then(Value::as_u64) == Some(429);
        code_429
            || [
                "rate_limit_error",
                "rate_limit_exceeded",
                "insufficient_quota",
            ]
            .iter()
            .any(|kind| text("type") == *kind || text("code") == *kind)
    }

    fn body_message(value: &Value) -> Option<String> {
        let error = value.get("error").unwrap_or(value);
        error
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| error.as_str().map(str::to_string))
    }

    /// The latest reset of the exhausted limits.
    fn header_reset(headers: &HeaderMap, now: SystemTime) -> Option<u64> {
        let text = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        };
        let now_ms = Self::ms(now);
        let mut resets: Vec<u64> = FAMILIES
            .iter()
            .filter(|(remaining, _)| text(remaining) == Some("0"))
            .filter_map(|(_, reset)| {
                let value = text(reset)?;
                Self::rfc3339_ms(value)
                    .or_else(|| Self::go_duration(value).map(|d| now_ms + Self::duration_ms(d)))
            })
            .collect();
        if text("x-ratelimit-remaining") == Some("0")
            && let Some(ms) = text("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok())
        {
            // OpenRouter sends ms; a value in seconds is far in the past as ms.
            resets.push(if ms < 100_000_000_000 { ms * 1000 } else { ms });
        }
        resets.into_iter().max()
    }

    /// `usage limit reached|1731250800` (seconds or ms), or `in 2 hours 5 minutes` after
    /// `try again`, `resets` or `retry`.
    fn text_reset(lower: &str, now_ms: u64) -> Option<u64> {
        if let Some((_, rest)) = lower.split_once('|') {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return Some(if digits.len() <= 10 { n * 1000 } else { n });
            }
        }
        let start = ["try again in ", "resets in ", "retry in ", "retry after "]
            .iter()
            .find_map(|cue| lower.find(cue).map(|at| at + cue.len()))?;
        let mut total = 0u64;
        let mut words = lower[start..].split_whitespace().peekable();
        while let Some(word) = words.next() {
            let Ok(n) = word
                .trim_matches(|c: char| !c.is_ascii_digit())
                .parse::<u64>()
            else {
                break;
            };
            let unit = words.next().unwrap_or("seconds");
            let secs = match unit.trim_end_matches([',', '.', ';']) {
                u if u.starts_with("sec") || u == "s" => 1,
                u if u.starts_with("min") || u == "m" => 60,
                u if u.starts_with("hour") || u.starts_with("hr") || u == "h" => 3600,
                u if u.starts_with("day") || u == "d" => 86_400,
                _ => break,
            };
            total += n * secs;
            if words.peek() == Some(&"and") {
                words.next();
            }
        }
        (total > 0).then(|| now_ms + total * 1000)
    }

    /// `2026-11-10T14:05:00Z`, `2026-11-10T14:05:00.5+01:00`.
    fn rfc3339_ms(value: &str) -> Option<u64> {
        let (date, time) = value.split_once(['T', 't', ' '])?;
        let mut ymd = date.split('-').map(str::parse::<i64>);
        let (year, month, day) = (ymd.next()?.ok()?, ymd.next()?.ok()?, ymd.next()?.ok()?);
        let (clock, offset) = time.split_at(time.find(['Z', 'z', '+', '-'])?);
        let mut hms = clock.split(':');
        let (h, m) = (
            hms.next()?.parse::<i64>().ok()?,
            hms.next()?.parse::<i64>().ok()?,
        );
        let s: f64 = hms.next()?.parse().ok()?;
        let offset_secs = match offset.chars().next()? {
            'Z' | 'z' => 0,
            sign => {
                let (oh, om) = offset[1..].split_once(':')?;
                let secs = oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60;
                if sign == '-' { -secs } else { secs }
            }
        };
        let days = RetryHelpers::days_from_epoch(year, month, day);
        let secs = days * 86_400 + h * 3600 + m * 60 - offset_secs;
        let ms = secs * 1000 + (s * 1000.0) as i64;
        u64::try_from(ms).ok()
    }

    /// Go-style durations as OpenAI sends them: `1s`, `6m0s`, `20ms`, `1h2m3.5s`.
    fn go_duration(value: &str) -> Option<Duration> {
        let mut total = 0f64;
        let mut number = String::new();
        let mut chars = value.chars().peekable();
        let mut any = false;
        while let Some(c) = chars.next() {
            if c.is_ascii_digit() || c == '.' {
                number.push(c);
                continue;
            }
            let n: f64 = number.parse().ok()?;
            number.clear();
            let unit = match (c, chars.peek()) {
                ('m', Some('s')) => {
                    chars.next();
                    0.001
                }
                ('h', _) => 3600.0,
                ('m', _) => 60.0,
                ('s', _) => 1.0,
                _ => return None,
            };
            total += n * unit;
            any = true;
        }
        (any && number.is_empty()).then(|| Duration::from_secs_f64(total))
    }

    /// Days since the epoch to `(year, month, day)` (proleptic Gregorian).
    fn civil(days: i64) -> (i64, i64, i64) {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        (year, month, day)
    }

    fn clip(text: &str) -> String {
        let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.chars().count() <= MAX_MESSAGE_CHARS {
            return one_line;
        }
        let cut: String = one_line.chars().take(MAX_MESSAGE_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    }

    fn ms(time: SystemTime) -> u64 {
        time.duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn duration_ms(wait: Duration) -> u64 {
        u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    /// 2026-11-10 14:00:00 UTC.
    const NOW_MS: u64 = 1_794_319_200_000;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(NOW_MS)
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn times_are_shown_in_utc_and_as_a_span() {
        assert_eq!(RateLimit::utc(NOW_MS), "2026-11-10 14:00 UTC");
        assert_eq!(RateLimit::utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(RateLimit::span(45_000), "45 s");
        assert_eq!(RateLimit::span(12 * 60_000), "12 min");
        assert_eq!(RateLimit::span(3 * 3_600_000 + 5 * 60_000), "3 h 5 min");
        assert_eq!(RateLimit::span(2 * 86_400_000 + 4 * 3_600_000), "2 d 4 h");
    }

    #[test]
    fn a_429_reads_retry_after_first() {
        let limit = RateLimit::from_http(
            429,
            &headers(&[("retry-after", "120")]),
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#,
            now(),
        )
        .unwrap();
        assert_eq!(limit.status, Some(429));
        assert_eq!(limit.reset_ms, Some(NOW_MS + 120_000));
        assert!(
            limit.message.starts_with("Number of request tokens"),
            "{limit:?}"
        );
        assert_eq!(
            limit.notice(NOW_MS),
            "Rate limit hit (HTTP 429), resets at 2026-11-10 14:02 UTC (in 2 min): Number of request tokens has exceeded your per-minute rate limit"
        );
    }

    #[test]
    fn reset_headers_of_exhausted_limits_give_the_latest_reset() {
        let anthropic = headers(&[
            ("anthropic-ratelimit-requests-remaining", "10"),
            ("anthropic-ratelimit-requests-reset", "2026-11-10T15:00:00Z"),
            ("anthropic-ratelimit-tokens-remaining", "0"),
            ("anthropic-ratelimit-tokens-reset", "2026-11-10T14:05:00Z"),
            ("anthropic-ratelimit-input-tokens-remaining", "0"),
            (
                "anthropic-ratelimit-input-tokens-reset",
                "2026-11-10T15:06:30+01:00",
            ),
        ]);
        let limit = RateLimit::from_http(429, &anthropic, "{}", now()).unwrap();
        assert_eq!(limit.reset_ms, Some(NOW_MS + 6 * 60_000 + 30_000));
        let openai = headers(&[
            ("x-ratelimit-remaining-requests", "0"),
            ("x-ratelimit-reset-requests", "6m0s"),
            ("x-ratelimit-remaining-tokens", "0"),
            ("x-ratelimit-reset-tokens", "20ms"),
        ]);
        let limit = RateLimit::from_http(429, &openai, "slow down", now()).unwrap();
        assert_eq!(limit.reset_ms, Some(NOW_MS + 6 * 60_000));
        assert_eq!(limit.message, "slow down");
        let openrouter = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1794319260000"),
        ]);
        let limit = RateLimit::from_http(429, &openrouter, "", now()).unwrap();
        assert_eq!(limit.reset_ms, Some(NOW_MS + 60_000));
        let unknown = RateLimit::from_http(429, &HeaderMap::new(), "", now()).unwrap();
        assert_eq!(unknown.reset_ms, None);
        assert!(unknown.to_string().contains("reset time not given"));
    }

    #[test]
    fn only_limit_replies_are_limits() {
        let none = HeaderMap::new();
        assert!(RateLimit::from_http(500, &none, "busy", now()).is_none());
        assert!(
            RateLimit::from_http(
                529,
                &none,
                r#"{"error":{"type":"overloaded_error"}}"#,
                now()
            )
            .is_none()
        );
        let quota = r#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#;
        let limit = RateLimit::from_http(403, &none, quota, now()).unwrap();
        assert_eq!(limit.message, "You exceeded your current quota");
        let body = serde_json::json!({"error": {"code": 429, "message": "Rate limit exceeded"}});
        assert_eq!(
            RateLimit::from_json(&body, now()).unwrap().message,
            "Rate limit exceeded"
        );
        assert!(RateLimit::from_json(&serde_json::json!({"output": []}), now()).is_none());
    }

    #[test]
    fn cli_texts_give_the_limit_and_its_reset() {
        let claude =
            RateLimit::from_text("Claude AI usage limit reached|1794322800", NOW_MS).unwrap();
        assert_eq!(claude.reset_ms, Some(NOW_MS + 3_600_000));
        let codex = RateLimit::from_text(
            "You've hit your usage limit. Upgrade to Pro or try again in 2 hours 5 minutes.",
            NOW_MS,
        )
        .unwrap();
        assert_eq!(codex.reset_ms, Some(NOW_MS + 2 * 3_600_000 + 5 * 60_000));
        let plain =
            RateLimit::from_text("the adapter failed: 429 Too Many Requests", NOW_MS).unwrap();
        assert_eq!(plain.reset_ms, None);
        assert!(plain.is_active(NOW_MS + 60_000));
        assert!(!plain.is_active(NOW_MS + UNKNOWN_RESET_MS));
        assert!(RateLimit::from_text("the adapter failed: broken pipe", NOW_MS).is_none());
        assert!(
            RateLimit::from_agent_reply("You've hit your limit · resets 3pm", NOW_MS).is_some()
        );
        assert!(
            RateLimit::from_agent_reply("I added a rate limit to the API handler.", NOW_MS)
                .is_none()
        );
    }

    #[test]
    fn durations_and_dates_parse() {
        assert_eq!(
            RateLimit::go_duration("1h2m3.5s"),
            Some(Duration::from_secs_f64(3723.5))
        );
        assert_eq!(
            RateLimit::go_duration("20ms"),
            Some(Duration::from_millis(20))
        );
        assert_eq!(RateLimit::go_duration("soon"), None);
        assert_eq!(RateLimit::go_duration("12"), None);
        assert_eq!(RateLimit::rfc3339_ms("2026-11-10T14:00:00Z"), Some(NOW_MS));
        assert_eq!(
            RateLimit::rfc3339_ms("2026-11-10T09:00:00-05:00"),
            Some(NOW_MS)
        );
        assert_eq!(RateLimit::rfc3339_ms("tomorrow"), None);
    }
}
