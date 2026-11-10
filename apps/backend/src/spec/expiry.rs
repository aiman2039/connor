//! `until YYYY-MM-DD` and `issue <ref>` after the reason of an `allow`, and the calendar
//! dates they need. Dates are UTC days; the text `YYYY-MM-DD` sorts like the date.

use std::time::{SystemTime, UNIX_EPOCH};

/// Calendar dates written `YYYY-MM-DD`, with no date library.
pub struct SpecDate;

impl SpecDate {
    /// `text` when it is a real date `YYYY-MM-DD` (years 1970 to 9999).
    pub fn parse(text: &str) -> Option<String> {
        let days = Self::days(text)?;
        (Self::from_days(days) == text).then(|| text.to_string())
    }

    /// Days since 1970-01-01 of a `YYYY-MM-DD` text. Does not check the day of the month;
    /// [`SpecDate::parse`] does.
    pub fn days(text: &str) -> Option<i64> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let number = |range: std::ops::Range<usize>| -> Option<i64> {
            let part = text.get(range)?;
            part.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| part.parse().ok())?
        };
        let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
        if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        // Days from civil, after Howard Hinnant's algorithm (proleptic Gregorian).
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(era * 146_097 + doe - 719_468)
    }

    /// The `YYYY-MM-DD` text of a day count since 1970-01-01.
    pub fn from_days(days: i64) -> String {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}")
    }

    /// Today's UTC date from the system clock. `connor check` reads it once per run and
    /// passes it in, so the check itself stays a pure function of its input.
    pub fn today() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self::from_days(i64::try_from(secs / 86_400).unwrap_or(0))
    }
}

/// `until` and `issue` of one `allow`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct AllowTail {
    pub until: Option<String>,
    pub issue: Option<String>,
}

impl AllowTail {
    /// The text after the reason: `until <date>` and `issue <ref>`, each at most once, in
    /// any order. `<ref>` is `#<number>` or an `http(s)://` link.
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut tail = Self::default();
        let mut words = text.split_whitespace();
        while let Some(keyword) = words.next() {
            let value = words.next();
            match (keyword, value) {
                ("until", _) if tail.until.is_some() => return Err("`until` appears twice".into()),
                ("issue", _) if tail.issue.is_some() => return Err("`issue` appears twice".into()),
                ("until", Some(date)) => {
                    tail.until = Some(SpecDate::parse(date).ok_or_else(|| {
                        format!("`until {date}` is not a date; write `until YYYY-MM-DD`")
                    })?);
                }
                ("issue", Some(link)) if Self::is_issue(link) => {
                    tail.issue = Some(link.to_string());
                }
                ("issue", _) => {
                    return Err("expected `issue #<number>` or `issue https://…`".into());
                }
                _ => {
                    return Err(format!(
                        "unexpected `{keyword}` after the reason; expected `until YYYY-MM-DD` or `issue #<number>`"
                    ));
                }
            }
        }
        Ok(tail)
    }

    fn is_issue(link: &str) -> bool {
        let number = link
            .strip_prefix('#')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        number || link.starts_with("https://") || link.starts_with("http://")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_and_bad_dates_fail() {
        for date in ["1970-01-01", "2024-02-29", "2027-01-31", "2000-12-31"] {
            assert_eq!(SpecDate::parse(date).as_deref(), Some(date));
        }
        assert_eq!(SpecDate::days("1970-01-02"), Some(1));
        assert_eq!(
            SpecDate::from_days(SpecDate::days("2027-03-01").unwrap() - 1),
            "2027-02-28"
        );
        for bad in [
            "2027-02-29",
            "2027-13-01",
            "2027-1-01",
            "27-01-01",
            "2027/01/01",
            "x",
            "1969-12-31",
        ] {
            assert_eq!(SpecDate::parse(bad), None, "{bad}");
        }
        assert!(SpecDate::parse(&SpecDate::today()).is_some());
    }

    #[test]
    fn tail_takes_until_and_issue_in_any_order() {
        let both = AllowTail {
            until: Some("2027-01-31".into()),
            issue: Some("#123".into()),
        };
        assert_eq!(AllowTail::parse("until 2027-01-31 issue #123"), Ok(both));
        let swapped = AllowTail::parse("issue #123 until 2027-01-31").unwrap();
        assert_eq!(swapped.until.as_deref(), Some("2027-01-31"));
        assert_eq!(AllowTail::parse(""), Ok(AllowTail::default()));
        assert!(AllowTail::parse("issue https://x.org/i/1").is_ok());
        for bad in [
            "until 2027-02-30",
            "until",
            "issue 12",
            "issue",
            "until 2027-01-01 until 2027-01-02",
            "later",
        ] {
            assert!(AllowTail::parse(bad).is_err(), "{bad}");
        }
    }
}
