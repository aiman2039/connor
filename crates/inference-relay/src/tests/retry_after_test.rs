//! Table adapted from TanStack AI `packages/ai/tests/retry-after.test.ts` (MIT).

use std::time::{Duration, SystemTime};

use super::parse_retry_after;

fn now() -> SystemTime {
    httpdate::parse_http_date("Wed, 21 Oct 2026 07:27:30 GMT").expect("date")
}

#[test]
fn retry_after_seconds_parse() {
    assert_eq!(
        parse_retry_after(None, Some("7"), now()),
        Some(Duration::from_secs(7))
    );
}

#[test]
fn retry_after_http_date_gives_the_remaining_wait() {
    assert_eq!(
        parse_retry_after(None, Some("Wed, 21 Oct 2026 07:28:00 GMT"), now()),
        Some(Duration::from_secs(30))
    );
}

#[test]
fn retry_after_ms_wins_over_retry_after() {
    assert_eq!(
        parse_retry_after(Some("1500"), Some("7"), now()),
        Some(Duration::from_millis(1500))
    );
}

#[test]
fn junk_negative_empty_past_and_missing_values_give_none() {
    for (ms, seconds) in [
        (None, Some("soon")),
        (None, Some("-3")),
        (Some(""), None),
        (None, Some("Wed, 21 Oct 2026 07:00:00 GMT")),
        (None, None),
    ] {
        assert_eq!(
            parse_retry_after(ms, seconds, now()),
            None,
            "{ms:?} {seconds:?}"
        );
    }
}

#[test]
fn invalid_retry_after_ms_falls_back_to_retry_after() {
    assert_eq!(
        parse_retry_after(Some("-1"), Some("2"), now()),
        Some(Duration::from_secs(2))
    );
}
