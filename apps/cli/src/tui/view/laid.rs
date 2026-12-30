//! The finished layout of the texts in the chat, kept from one draw to the next: only a new
//! or changed text is wrapped and read as Markdown again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use ratatui::text::Line;

type Lines = Vec<Line<'static>>;
type Texts = HashMap<u64, Lines>;
type Layout = fn(&str, usize) -> Lines;

/// Kept by what a layout is made of, so a changed text or width needs no reset.
#[derive(Debug, Default)]
pub struct Laid(RefCell<Texts>);

/// The texts of one layout of the chat. What it does not use is forgotten at its end.
pub struct LaidPass<'a> {
    kept: &'a Laid,
    old: Texts,
    new: Texts,
    width: usize,
}

impl Laid {
    pub fn pass(&self, width: usize) -> LaidPass<'_> {
        LaidPass {
            kept: self,
            old: self.0.take(),
            new: Texts::new(),
            width,
        }
    }
}

impl LaidPass<'_> {
    /// `layout` of `text`; `kind` tells two layouts of the same text apart.
    pub fn lines(&mut self, kind: &str, text: &str, layout: Layout) -> Lines {
        let mut hasher = DefaultHasher::new();
        (kind, text, self.width).hash(&mut hasher);
        let old = &mut self.old;
        let width = self.width;
        self.new
            .entry(hasher.finish())
            .or_insert_with_key(|key| old.remove(key).unwrap_or_else(|| layout(text, width)))
            .clone()
    }
}

impl Drop for LaidPass<'_> {
    fn drop(&mut self) {
        self.kept.0.replace(std::mem::take(&mut self.new));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static MADE: AtomicUsize = AtomicUsize::new(0);

    fn layout(text: &str, width: usize) -> Lines {
        MADE.fetch_add(1, Ordering::Relaxed);
        vec![Line::raw(format!("{text} {width}"))]
    }

    #[test]
    fn a_text_is_laid_out_again_only_when_it_or_the_width_changes() {
        let laid = Laid::default();
        let draw = |texts: &[&str], width| {
            let mut pass = laid.pass(width);
            let lines = texts.iter().flat_map(|t| pass.lines("user", t, layout));
            let lines: Vec<String> = lines.map(|l| l.to_string()).collect();
            drop(pass);
            (lines, MADE.swap(0, Ordering::Relaxed))
        };
        assert_eq!(draw(&["a", "b", "a"], 9).1, 2);
        assert_eq!(draw(&["a", "b"], 9), (vec!["a 9".into(), "b 9".into()], 0));
        assert_eq!(draw(&["a", "c"], 9), (vec!["a 9".into(), "c 9".into()], 1));
        assert_eq!(draw(&["a"], 5), (vec!["a 5".into()], 1));
    }
}
