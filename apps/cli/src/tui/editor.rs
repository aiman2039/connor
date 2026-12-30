//! The multi-line message input.

/// Text and a cursor (a byte index on a char boundary).
#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    cursor: usize,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The cursor as a byte index into [`Self::text`].
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Replaces `text[start..self.cursor]` with `with` and puts the cursor after it
    /// (`@` mention picks). `start` must be a char boundary before the cursor.
    pub fn replace_before_cursor(&mut self, start: usize, with: &str) {
        let start = start.min(self.cursor);
        self.text.replace_range(start..self.cursor, with);
        self.cursor = start + with.len();
    }

    pub fn insert(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    pub fn insert_text(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    pub fn backspace(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(c) = self.text[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    /// Start of the cursor's line.
    pub fn home(&mut self) {
        self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
    }

    /// End of the cursor's line.
    pub fn end(&mut self) {
        self.cursor += self.text[self.cursor..]
            .find('\n')
            .unwrap_or(self.text.len() - self.cursor);
    }

    /// True when the cursor is on the first line (↑ there recalls history).
    pub fn on_first_line(&self) -> bool {
        !self.text[..self.cursor].contains('\n')
    }

    /// True when the cursor is on the last line (↓ there recalls history).
    pub fn on_last_line(&self) -> bool {
        !self.text[self.cursor..].contains('\n')
    }

    /// The cursor one line up, at the same column or the line end.
    pub fn up(&mut self) {
        let (line, column) = self.cursor_position();
        if line > 0 {
            self.move_to(line - 1, column);
        }
    }

    /// The cursor one line down, at the same column or the line end.
    pub fn down(&mut self) {
        let (line, column) = self.cursor_position();
        if !self.on_last_line() {
            self.move_to(line + 1, column);
        }
    }

    fn move_to(&mut self, line: usize, column: usize) {
        let start: usize = self.text.split('\n').take(line).map(|l| l.len() + 1).sum();
        let text = self.text[start..].split('\n').next().unwrap_or("");
        let offset = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(at, _)| at);
        self.cursor = start + offset;
    }

    /// Takes the text and clears the input.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Puts text back (e.g. a message that could not be sent).
    pub fn restore(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
    }

    /// Cursor as (line, column in chars).
    pub fn cursor_position(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.matches('\n').count();
        let column = before
            .rfind('\n')
            .map_or(before, |i| &before[i + 1..])
            .chars()
            .count();
        (line, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_lines_and_tracks_the_cursor() {
        let mut e = Editor::default();
        for c in "ab\ncé".chars() {
            e.insert(c);
        }
        assert_eq!(e.cursor_position(), (1, 2));
        e.backspace();
        e.left();
        e.insert('x');
        assert_eq!(e.text(), "ab\nxc");
        e.home();
        assert_eq!(e.cursor_position(), (1, 0));
        e.left();
        e.home();
        e.delete();
        e.end();
        assert_eq!(e.cursor_position(), (0, 1));
        assert_eq!(e.take(), "b\nxc");
        assert_eq!((e.text(), e.cursor_position()), ("", (0, 0)));
    }

    #[test]
    fn moves_between_lines_and_knows_the_first_and_last_line() {
        let mut e = Editor::default();
        e.restore("abcd\né\nxyz".to_string());
        assert!(e.on_last_line() && !e.on_first_line());
        e.up();
        assert_eq!(e.cursor_position(), (1, 1));
        e.up();
        assert_eq!(e.cursor_position(), (0, 1));
        assert!(e.on_first_line());
        e.up();
        assert_eq!(e.cursor_position(), (0, 1));
        e.end();
        e.down();
        assert_eq!(e.cursor_position(), (1, 1));
        e.down();
        e.down();
        assert_eq!(e.cursor_position(), (2, 1));
    }
}
