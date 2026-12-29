//! The colors of the terminal UI. Each one has one meaning, and what it says is also clear
//! from the text or a mark:
//!
//! cyan = active or chosen, yellow = waits for the user, green = worked, red = failed or
//! loses data, magenta = something to type or run, gray = side text.
//!
//! These are the terminal's own colors, so they follow its theme. The indexed ones are
//! fixed: each reads on black and on white (a test checks it).

use ratatui::style::{Color, Modifier, Style};

/// Black that a terminal does not lighten when the text is bold.
const INK: Color = Color::Indexed(16);
const PAPER: Color = Color::Indexed(231);
/// The terminal's own "bright black" is the background in some themes (Solarized).
const GRAY: Color = Color::Indexed(244);
const ORANGE: Color = Color::Indexed(166);
const BLUE: Color = Color::Indexed(33);
const VIOLET: Color = Color::Indexed(99);

/// Side text: hints, ages, rules.
pub const DIM: Style = Style::new().fg(GRAY);
/// What is active: the running step, the mark of the message.
pub const ACCENT: Style = Style::new().fg(Color::Cyan);
/// The chosen row; it also has a `›`.
pub const CHOSEN: Style = ACCENT.add_modifier(Modifier::BOLD);
pub const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
pub const HEADING: Style = BOLD.add_modifier(Modifier::UNDERLINED);
pub const WAITS: Style = Style::new().fg(Color::Yellow);
pub const GOOD: Style = Style::new().fg(Color::Green);
pub const BAD: Style = Style::new().fg(Color::Red);
/// `code` in a reply, a command's name, a command to allow.
pub const CODE: Style = Style::new().fg(Color::Magenta);
/// The model's reasoning while it streams.
pub const THOUGHT: Style = DIM.add_modifier(Modifier::ITALIC);

/// Filled labels, with a blank at each end: the open view, what waits for the user, and a
/// choice that loses data. Yellow text is hard to read on white; these are not.
pub const OPEN_LABEL: Style = BOLD.fg(INK).bg(Color::Cyan);
pub const WAITS_LABEL: Style = BOLD.fg(INK).bg(Color::Yellow);
pub const DANGER_LABEL: Style = BOLD.fg(PAPER).bg(Color::Red);

/// The user's messages: a tinted row that reads on light and dark terminals.
pub const USER_ROW: Style = Style::new().fg(Color::Indexed(255)).bg(Color::Indexed(238));

pub struct Palette;

impl Palette {
    /// The color of a provider or an agent CLI by its name; bold only for other names.
    pub fn provider(name: &str) -> Style {
        let name = name.to_lowercase();
        let is = |names: [&str; 2]| names.iter().any(|n| name.starts_with(n));
        if is(["anthropic", "claude"]) {
            BOLD.fg(ORANGE)
        } else if is(["openai", "codex"]) {
            BOLD.fg(BLUE)
        } else if name.starts_with("openrouter") {
            BOLD.fg(VIOLET)
        } else {
            BOLD
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance (WCAG) of a color of the fixed part of the 256.
    fn light(color: Color) -> f64 {
        // A theme color has no fixed value: NaN fails every check.
        let Color::Indexed(n @ 16..) = color else {
            return f64::NAN;
        };
        let rgb = if n >= 232 {
            [8 + 10 * (n - 232); 3]
        } else {
            let step = |at: u8| [0, 95, 135, 175, 215, 255][usize::from(at % 6)];
            [step((n - 16) / 36), step((n - 16) / 6), step(n - 16)]
        };
        let [r, g, b] = rgb.map(|v| {
            let v = f64::from(v) / 255.0;
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn fixed_colors_read_on_dark_and_on_light_terminals() {
        for color in [GRAY, ORANGE, BLUE, VIOLET] {
            for ground in [INK, PAPER] {
                let ratio = contrast(color, ground);
                assert!(ratio >= 3.5, "{color:?} on {ground:?}: {ratio:.1}");
            }
        }
        let (text, ground) = (USER_ROW.fg.unwrap(), USER_ROW.bg.unwrap());
        assert!(contrast(text, ground) >= 7.0);
    }

    #[test]
    fn a_filled_label_sets_both_colors_and_is_bold_without_them() {
        for label in [OPEN_LABEL, WAITS_LABEL, DANGER_LABEL] {
            assert!(label.fg.is_some() && label.bg.is_some());
            assert!(label.add_modifier.contains(Modifier::BOLD));
        }
    }

    #[test]
    fn a_provider_keeps_its_color_for_each_of_its_names() {
        assert_eq!(
            Palette::provider("Anthropic, work"),
            Palette::provider("Claude (CLI)")
        );
        assert_eq!(
            Palette::provider("OpenAI"),
            Palette::provider("Codex (CLI)")
        );
        assert_ne!(Palette::provider("OpenAI"), Palette::provider("OpenRouter"));
        assert_eq!(Palette::provider("local"), BOLD);
    }
}
