//! A schedule's timer (#784): an interval (`every 30m`, `every 2h`), a daily time
//! (`daily 09:00`) or a weekly time (`weekly mon 09:00`), in the local time zone of the
//! machine that runs `connor serve`. Nothing more: no cron fields, no lists.

use std::fmt;

use jiff::civil::{Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

/// The shortest interval: a schedule cannot call the model more often than this.
pub const MIN_INTERVAL_MINUTES: u32 = 15;
/// The longest interval (one week); a longer gap is a weekly time.
const MAX_INTERVAL_MINUTES: u32 = 7 * 24 * 60;
const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;

/// When a schedule comes due. Saved and sent as its text (`daily 09:00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Timer {
    /// Every `minutes`, counted from the last time it came due (or from when it was made).
    Every { minutes: u32 },
    /// Each day at `hour:minute`, local time.
    Daily { hour: u8, minute: u8 },
    /// Each week on `day` at `hour:minute`, local time.
    Weekly { day: Weekday, hour: u8, minute: u8 },
}

impl Timer {
    /// Parses `every <n>m|h`, `daily HH:MM` or `weekly <day> HH:MM` (day: `mon` … `sun`
    /// or the full name). Case and extra spaces do not matter.
    pub fn parse(text: &str) -> Result<Self, String> {
        let lower = text.trim().to_ascii_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let timer = match words.as_slice() {
            ["every", span] => Self::every(span)?,
            ["daily", time] => {
                let (hour, minute) = Self::clock(time)?;
                Self::Daily { hour, minute }
            }
            ["weekly", day, time] => {
                let (hour, minute) = Self::clock(time)?;
                Self::Weekly {
                    day: Self::weekday(day)?,
                    hour,
                    minute,
                }
            }
            _ => {
                return Err(format!(
                    "`{}` is not a timer; use `every 30m`, `every 2h`, `daily 09:00` or `weekly mon 09:00`",
                    text.trim()
                ));
            }
        };
        Ok(timer)
    }

    fn every(span: &str) -> Result<Self, String> {
        let bad =
            || format!("`every {span}`: give minutes or hours, such as `every 30m` or `every 2h`");
        let (number, unit) = span.split_at(span.len().saturating_sub(1));
        let count: u32 = number.parse().map_err(|_| bad())?;
        let minutes = match unit {
            "m" => count,
            "h" => count.checked_mul(60).ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        if minutes < MIN_INTERVAL_MINUTES {
            return Err(format!(
                "`every {span}` is too often; the shortest interval is {MIN_INTERVAL_MINUTES} minutes"
            ));
        }
        if minutes > MAX_INTERVAL_MINUTES {
            return Err(format!(
                "`every {span}` is longer than a week; use `weekly <day> HH:MM`"
            ));
        }
        Ok(Self::Every { minutes })
    }

    fn clock(text: &str) -> Result<(u8, u8), String> {
        let bad = || format!("`{text}` is not a time; use 24-hour `HH:MM`, such as `09:00`");
        let (hour, minute) = text.split_once(':').ok_or_else(bad)?;
        let hour: u8 = hour.parse().map_err(|_| bad())?;
        let minute: u8 = minute.parse().map_err(|_| bad())?;
        if hour > 23 || minute > 59 {
            return Err(bad());
        }
        Ok((hour, minute))
    }

    fn weekday(text: &str) -> Result<Weekday, String> {
        let day = match text {
            "mon" | "monday" => Weekday::Monday,
            "tue" | "tuesday" => Weekday::Tuesday,
            "wed" | "wednesday" => Weekday::Wednesday,
            "thu" | "thursday" => Weekday::Thursday,
            "fri" | "friday" => Weekday::Friday,
            "sat" | "saturday" => Weekday::Saturday,
            "sun" | "sunday" => Weekday::Sunday,
            _ => return Err(format!("`{text}` is not a day; use `mon` … `sun`")),
        };
        Ok(day)
    }

    fn day_name(day: Weekday) -> &'static str {
        match day {
            Weekday::Monday => "mon",
            Weekday::Tuesday => "tue",
            Weekday::Wednesday => "wed",
            Weekday::Thursday => "thu",
            Weekday::Friday => "fri",
            Weekday::Saturday => "sat",
            Weekday::Sunday => "sun",
        }
    }

    /// The first time after `now_ms` (strictly later) that the timer comes due, in ms.
    /// Daily and weekly times are local times in `tz`; a time that a clock change skips
    /// comes due just after the change.
    pub fn next_after(self, now_ms: u64, tz: &TimeZone) -> u64 {
        match self {
            Self::Every { minutes } => now_ms + u64::from(minutes) * MINUTE_MS,
            Self::Daily { hour, minute } => Self::next_local(now_ms, tz, None, (hour, minute)),
            Self::Weekly { day, hour, minute } => {
                Self::next_local(now_ms, tz, Some(day), (hour, minute))
            }
        }
    }

    /// The next local `hour:minute` (on `day`, when given) after `now_ms`. A time zone
    /// error (out of range) falls back to one day later.
    fn next_local(now_ms: u64, tz: &TimeZone, day: Option<Weekday>, at: (u8, u8)) -> u64 {
        let fallback = now_ms + DAY_MS;
        let Ok(now) = Timestamp::from_millisecond(now_ms as i64) else {
            return fallback;
        };
        let Ok(time) = Time::new(at.0 as i8, at.1 as i8, 0, 0) else {
            return fallback;
        };
        let today = now.to_zoned(tz.clone()).date();
        // Eight days cover every weekday once more after today.
        for offset in 0..=8_i64 {
            let Ok(date) = today.checked_add(offset.days()) else {
                return fallback;
            };
            if day.is_some_and(|d| d != date.weekday()) {
                continue;
            }
            let Ok(when) = date.to_datetime(time).to_zoned(tz.clone()) else {
                continue;
            };
            let ms = when.timestamp().as_millisecond();
            if ms > now_ms as i64 {
                return ms as u64;
            }
        }
        fallback
    }
}

impl fmt::Display for Timer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Every { minutes } if minutes % 60 == 0 => write!(f, "every {}h", minutes / 60),
            Self::Every { minutes } => write!(f, "every {minutes}m"),
            Self::Daily { hour, minute } => write!(f, "daily {hour:02}:{minute:02}"),
            Self::Weekly { day, hour, minute } => {
                write!(f, "weekly {} {hour:02}:{minute:02}", Self::day_name(day))
            }
        }
    }
}

impl TryFrom<String> for Timer {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

impl From<Timer> for String {
    fn from(timer: Timer) -> Self {
        timer.to_string()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// 2026-11-11 (a Wednesday) at `hh:mm` UTC, in ms.
    pub(in crate::agent::schedules) fn at(hh: i64, mm: i64) -> u64 {
        let day: Timestamp = "2026-11-11T00:00:00Z".parse().unwrap();
        (day.as_millisecond() + hh * 3_600_000 + mm * 60_000) as u64
    }

    #[test]
    fn timers_parse_and_print_back() {
        for text in ["every 30m", "every 2h", "daily 09:05", "weekly mon 18:00"] {
            assert_eq!(Timer::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(
            Timer::parse(" Every 120m ").unwrap().to_string(),
            "every 2h"
        );
        assert_eq!(
            Timer::parse("weekly Friday 7:30").unwrap().to_string(),
            "weekly fri 07:30"
        );
        assert!(Timer::parse("every 5m").unwrap_err().contains("too often"));
        assert!(Timer::parse("every 9d").is_err());
        assert!(Timer::parse("daily 24:00").is_err());
        assert!(Timer::parse("weekly someday 09:00").is_err());
        assert!(Timer::parse("* * * * *").is_err());
    }

    #[test]
    fn the_next_time_is_always_later_than_now() {
        let utc = TimeZone::UTC;
        let now = at(10, 0);
        let every = Timer::parse("every 30m").unwrap();
        assert_eq!(every.next_after(now, &utc), now + 30 * MINUTE_MS);
        let daily = Timer::parse("daily 09:00").unwrap();
        assert_eq!(daily.next_after(now, &utc), at(9, 0) + DAY_MS, "tomorrow");
        let later = Timer::parse("daily 10:30").unwrap();
        assert_eq!(later.next_after(now, &utc), at(10, 30), "later today");
        let exact = Timer::parse("daily 10:00").unwrap();
        assert_eq!(
            exact.next_after(now, &utc),
            at(10, 0) + DAY_MS,
            "not now itself"
        );
        // 2026-11-11 is a Wednesday.
        let friday = Timer::parse("weekly fri 08:00").unwrap();
        assert_eq!(friday.next_after(now, &utc), at(8, 0) + 2 * DAY_MS);
        let wednesday = Timer::parse("weekly wed 09:00").unwrap();
        assert_eq!(wednesday.next_after(now, &utc), at(9, 0) + 7 * DAY_MS);
    }

    #[test]
    fn daily_times_are_local_times() {
        let plus_two = TimeZone::fixed(jiff::tz::Offset::constant(2));
        let daily = Timer::parse("daily 09:00").unwrap();
        // 06:00 UTC is 08:00 at +02:00, so 09:00 local is 07:00 UTC the same day.
        assert_eq!(daily.next_after(at(6, 0), &plus_two), at(7, 0));
    }
}
