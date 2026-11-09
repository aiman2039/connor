//! Text helpers shared by the backend and the CLI.

/// Where [`TextHelpers::clip`] cuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Chars(usize),
    /// Cut at the last char boundary at or before this byte.
    Bytes(usize),
}

/// Input for [`TextHelpers::clip`].
pub struct Clip<'a> {
    pub text: &'a str,
    pub limit: Limit,
    /// Added after the head when text was cut.
    pub mark: &'a str,
}

pub struct TextHelpers;

impl TextHelpers {
    /// The text when it fits the limit; else its head followed by the mark.
    pub fn clip(input: Clip<'_>) -> String {
        let Clip { text, limit, mark } = input;
        let end = match limit {
            Limit::Chars(max) => text.char_indices().nth(max).map(|(end, _)| end),
            Limit::Bytes(max) if text.len() <= max => None,
            Limit::Bytes(max) => (0..=max).rev().find(|i| text.is_char_boundary(*i)),
        };
        match end {
            Some(end) => format!("{}{mark}", &text[..end]),
            None => text.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(text: &str, limit: Limit) -> String {
        TextHelpers::clip(Clip {
            text,
            limit,
            mark: "~",
        })
    }

    #[test]
    fn text_that_fits_is_unchanged() {
        assert_eq!(clip("abc", Limit::Chars(3)), "abc");
        assert_eq!(clip("abc", Limit::Bytes(3)), "abc");
    }

    #[test]
    fn chars_counts_chars_not_bytes() {
        assert_eq!(clip("ééé", Limit::Chars(3)), "ééé");
        assert_eq!(clip("éééé", Limit::Chars(3)), "ééé~");
    }

    #[test]
    fn bytes_cuts_at_a_char_boundary() {
        assert_eq!(clip("éé", Limit::Bytes(3)), "é~");
        assert_eq!(clip("éé", Limit::Bytes(1)), "~");
        assert_eq!(clip("abcd", Limit::Bytes(2)), "ab~");
    }
}
