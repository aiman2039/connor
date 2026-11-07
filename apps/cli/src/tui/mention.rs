//! The `@` file picker over the input. Pure: the controller fills it from
//! [`FileSearch`](connor_backend::agent::FileSearch).

/// Open while the word at the cursor is `@query` (not `@@`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MentionPicker {
    /// Byte index of the `@` in the input.
    pub start: usize,
    pub query: String,
    /// Best files first.
    pub items: Vec<String>,
    pub selected: usize,
}

impl MentionPicker {
    /// The `@` mention the cursor is in: `(byte index of '@', text after it up to the
    /// cursor)`. `None` when the word at the cursor is not a mention (or is `@@…`).
    pub fn active(text: &str, cursor: usize) -> Option<(usize, String)> {
        let before = text.get(..cursor)?;
        let word_start = before
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(at, c)| at + c.len_utf8());
        let word = &before[word_start..];
        let query = word.strip_prefix('@')?;
        if query.starts_with('@') {
            return None;
        }
        Some((word_start, query.to_string()))
    }

    pub fn selection(&self) -> Option<&str> {
        self.items
            .get(self.selected.min(self.items.len().saturating_sub(1)))
            .map(String::as_str)
    }

    /// Moves the selection, wrapping at the ends.
    pub fn move_by(&mut self, delta: isize) {
        let count = self.items.len();
        if count == 0 {
            return;
        }
        let current = self.selected.min(count - 1);
        self.selected = (current as isize + delta).rem_euclid(count as isize) as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_mention_at_the_cursor() {
        let text = "fix @src/ma and more";
        assert_eq!(
            MentionPicker::active(text, 11),
            Some((4, "src/ma".to_string()))
        );
        assert_eq!(MentionPicker::active(text, 5), Some((4, String::new())));
        assert_eq!(MentionPicker::active(text, 3), None);
        assert_eq!(MentionPicker::active(text, 15), None);
        assert_eq!(MentionPicker::active("@@x", 3), None);
        assert_eq!(MentionPicker::active("a@b", 3), None);
        assert_eq!(MentionPicker::active("é @x", 5), Some((3, "x".to_string())));
    }

    #[test]
    fn selection_wraps() {
        let mut picker = MentionPicker {
            items: vec!["a".into(), "b".into()],
            ..MentionPicker::default()
        };
        picker.move_by(-1);
        assert_eq!(picker.selection(), Some("b"));
        picker.move_by(1);
        assert_eq!(picker.selection(), Some("a"));
    }
}
