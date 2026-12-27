//! The colors, which fall back to what the terminal can show: 24-bit, the 256-color cube, or none
//! at all with `NO_COLOR` (<https://no-color.org>), where weight and underline say what color
//! would (ADR 0051).
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType};

/// How many colors the terminal can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    /// 24-bit.
    True,
    /// The 256-color cube.
    Indexed,
    /// The 16 colors every terminal has, which the user's own palette maps.
    Ansi16,
}

#[derive(Clone, Copy)]
pub struct Theme {
    /// No color at all (`NO_COLOR`): weight and underline say what color would.
    pub mono: bool,
    /// Only ASCII is drawn: borders, marks and the chart's bars have plain stand-ins.
    pub ascii: bool,
    accent: Color,
    ok: Color,
    warn: Color,
    err: Color,
    faint: Color,
}

fn rgb(truecolor: bool, r: u8, g: u8, b: u8) -> Color {
    if truecolor {
        return Color::Rgb(r, g, b);
    }
    let level = |c: u8| (u16::from(c) * 5 + 127) / 255;
    Color::Indexed((16 + 36 * level(r) + 6 * level(g) + level(b)) as u8)
}

impl Theme {
    /// From the environment: `NO_COLOR`, how many colors the terminal says it has, and whether it
    /// can be trusted with more than ASCII.
    pub fn detect() -> Theme {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        Theme::from_env(&var, cfg!(windows))
    }

    /// As [`Theme::detect`], from `var` (the environment) on a system that is `windows` or not.
    pub fn from_env(var: &dyn Fn(&str) -> String, windows: bool) -> Theme {
        let mono = !var("NO_COLOR").is_empty();
        let term = var("TERM");
        let depth = if windows
            || ["truecolor", "24bit"].contains(&var("COLORTERM").as_str())
            || !var("WT_SESSION").is_empty()
        {
            Depth::True
        } else if term.contains("256") {
            Depth::Indexed
        } else {
            Depth::Ansi16
        };
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .map(|k| var(k))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
            .to_lowercase();
        let plain_locale =
            !windows && !locale.is_empty() && !locale.contains("utf-8") && !locale.contains("utf8");
        let ascii =
            !var("SSOXY_TUI_ASCII").is_empty() || term == "dumb" || term == "linux" || plain_locale;
        Theme::with(mono, depth, ascii)
    }

    #[cfg(test)]
    pub fn new(mono: bool, truecolor: bool) -> Theme {
        let depth = if truecolor {
            Depth::True
        } else {
            Depth::Indexed
        };
        Theme::with(mono, depth, false)
    }

    pub fn with(mono: bool, depth: Depth, ascii: bool) -> Theme {
        let c = |r, g, b, ansi: Color| {
            if mono {
                Color::Reset
            } else if depth == Depth::Ansi16 {
                ansi
            } else {
                rgb(depth == Depth::True, r, g, b)
            }
        };
        Theme {
            mono,
            ascii,
            accent: c(122, 162, 247, Color::Cyan),
            ok: c(158, 206, 106, Color::Green),
            warn: c(224, 175, 104, Color::Yellow),
            err: c(247, 118, 142, Color::Red),
            faint: c(115, 122, 162, Color::DarkGray),
        }
    }

    fn fg(&self, c: Color) -> Style {
        Style::new().fg(c)
    }
    pub fn accent(&self) -> Style {
        self.fg(self.accent)
    }
    pub fn ok(&self) -> Style {
        self.fg(self.ok)
    }
    pub fn warn(&self) -> Style {
        let s = self.fg(self.warn);
        if self.mono {
            s.add_modifier(Modifier::UNDERLINED)
        } else {
            s
        }
    }
    pub fn err(&self) -> Style {
        let s = self.fg(self.err);
        if self.mono {
            s.add_modifier(Modifier::BOLD)
        } else {
            s
        }
    }
    pub fn faint(&self) -> Style {
        let s = self.fg(self.faint);
        if self.mono {
            s.add_modifier(Modifier::DIM)
        } else {
            s
        }
    }
    pub fn bold(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
    pub fn selected(&self) -> Style {
        Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    }

    /// The style of how something ended.
    pub fn outcome(&self, outcome: &str) -> Style {
        match outcome {
            "done" => self.ok(),
            "running" | "acting" | "waiting" => self.accent(),
            "needs_user" | "declined" | "unknown" => self.warn(),
            "failed" | "exited" => self.err(),
            _ => self.faint(),
        }
    }

    /// The last thing done to a frame: with only ASCII to draw, every mark that is not ASCII is
    /// turned into a stand-in for it.
    pub fn finish(&self, buf: &mut Buffer) {
        if !self.ascii {
            return;
        }
        for cell in buf.content.iter_mut() {
            if !cell.symbol().is_ascii() {
                let plain = ascii_of(cell.symbol());
                cell.set_symbol(plain);
            }
        }
    }

    /// Whether weight and a mark must say what color or reverse video would: where there is no
    /// color, or nothing but ASCII, the cursor line and the open tab get a mark in the text.
    pub fn marks(&self) -> bool {
        self.mono || self.ascii
    }

    pub fn block<'a>(&self, title: impl Into<ratatui::text::Line<'a>>) -> Block<'a> {
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(self.faint())
            .title(title.into())
    }
}

/// What stands for a mark that is not ASCII, when only ASCII can be drawn. A mark the dashboard
/// draws that is not in this table shows as `?`, and a test that draws every tab fails on it.
pub const STAND_INS: &[(&str, &str)] = &[
    ("│", "|"),
    ("▏", "|"),
    ("─", "-"),
    ("╭", "+"),
    ("╮", "+"),
    ("╰", "+"),
    ("╯", "+"),
    ("┌", "+"),
    ("┐", "+"),
    ("└", "+"),
    ("┘", "+"),
    ("├", "+"),
    ("┤", "+"),
    ("┬", "+"),
    ("┴", "+"),
    ("┼", "+"),
    ("◆", "*"),
    ("●", "*"),
    ("·", "."),
    ("…", "~"),
    ("✓", "+"),
    ("✗", "x"),
    ("×", "x"),
    ("↑", "^"),
    ("↓", "v"),
    ("→", ">"),
    ("←", "<"),
    ("“", "\""),
    ("”", "\""),
    ("‘", "'"),
    ("’", "'"),
    ("–", "-"),
    ("—", "-"),
    // The chart of uses per minute, from none to the most.
    ("▁", "_"),
    ("▂", "."),
    ("▃", ":"),
    ("▄", "-"),
    ("▅", "="),
    ("▆", "+"),
    ("▇", "*"),
    ("█", "#"),
];

pub fn ascii_of(symbol: &str) -> &'static str {
    STAND_INS
        .iter()
        .find(|(mark, _)| *mark == symbol)
        .map_or("?", |(_, plain)| plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(vars: &[(&str, &str)], windows: bool) -> Theme {
        let var = |k: &str| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
                .unwrap_or_default()
        };
        Theme::from_env(&var, windows)
    }

    #[test]
    fn the_terminal_says_how_many_colors_and_whether_ascii_is_all_it_can_draw() {
        let utf8 = ("LANG", "en_US.UTF-8");
        // 24-bit, the 256-color cube, and the 16 colors.
        let colors = |vars: &[(&str, &str)]| {
            let t = from(vars, false);
            (t.accent, t.ascii, t.mono)
        };
        assert_eq!(
            colors(&[("COLORTERM", "truecolor"), utf8]),
            (Color::Rgb(122, 162, 247), false, false)
        );
        assert!(matches!(
            colors(&[("TERM", "xterm-256color"), utf8]).0,
            Color::Indexed(_)
        ));
        assert_eq!(colors(&[("TERM", "xterm"), utf8]).0, Color::Cyan);
        // Windows has 24-bit and draws Unicode in every terminal it has.
        assert!(matches!(from(&[], true).accent, Color::Rgb(..)));
        assert!(!from(&[("LANG", "C")], true).ascii);
        // NO_COLOR with a value, but not empty.
        assert!(from(&[("NO_COLOR", "1")], false).mono);
        assert!(!from(&[("NO_COLOR", "")], false).mono);
        // Only ASCII: asked for, the Linux console and a dumb terminal, and a locale that is not UTF-8.
        for vars in [
            vec![("SSOXY_TUI_ASCII", "1")],
            vec![("TERM", "linux")],
            vec![("TERM", "dumb")],
            vec![("LANG", "C")],
            vec![("LC_ALL", "POSIX"), ("LANG", "en_US.UTF-8")],
        ] {
            assert!(from(&vars, false).ascii, "{vars:?}");
        }
        for vars in [vec![utf8], vec![("LC_ALL", "pt_BR.utf8")], vec![]] {
            assert!(!from(&vars, false).ascii, "{vars:?}");
        }
    }

    #[test]
    fn a_stand_in_is_ascii_and_a_mark_nobody_knows_is_a_question_mark() {
        for (mark, plain) in STAND_INS {
            assert!(
                !mark.is_ascii() && plain.is_ascii() && *plain != "?",
                "{mark}"
            );
            assert_eq!(ascii_of(mark), *plain);
        }
        assert_eq!(ascii_of("日"), "?");
    }

    #[test]
    fn color_falls_back_to_the_cube_and_to_none() {
        assert!(matches!(rgb(false, 255, 0, 0), Color::Indexed(196)));
        assert!(matches!(rgb(true, 1, 2, 3), Color::Rgb(1, 2, 3)));
        let t = Theme::new(true, true);
        assert_eq!(t.ok().fg, Some(Color::Reset));
        assert!(t.err().add_modifier.contains(Modifier::BOLD));
        assert!(t.faint().add_modifier.contains(Modifier::DIM));
        assert!(t.warn().add_modifier.contains(Modifier::UNDERLINED));
        assert!(matches!(
            Theme::new(false, false).ok().fg,
            Some(Color::Indexed(_))
        ));
    }
}
