//! The colors, which fall back to what the terminal can show: 24-bit, the 256-color cube, or none
//! at all with `NO_COLOR` (<https://no-color.org>), where weight and underline say what color
//! would (ADR 0050).
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType};

#[derive(Clone, Copy)]
pub struct Theme {
    pub mono: bool,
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
    /// From the environment: `NO_COLOR`, and whether the terminal says it has 24-bit color.
    pub fn detect() -> Theme {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let mono = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let truecolor = cfg!(windows)
            || ["truecolor", "24bit"].contains(&var("COLORTERM").as_str())
            || !var("WT_SESSION").is_empty();
        Theme::new(mono, truecolor)
    }

    pub fn new(mono: bool, truecolor: bool) -> Theme {
        let c = |r, g, b| {
            if mono {
                Color::Reset
            } else {
                rgb(truecolor, r, g, b)
            }
        };
        Theme {
            mono,
            accent: c(122, 162, 247),
            ok: c(158, 206, 106),
            warn: c(224, 175, 104),
            err: c(247, 118, 142),
            faint: c(115, 122, 162),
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
            "running" | "acting" => self.accent(),
            "needs_user" | "declined" => self.warn(),
            "failed" | "exited" => self.err(),
            _ => self.faint(),
        }
    }

    pub fn block<'a>(&self, title: impl Into<ratatui::text::Line<'a>>) -> Block<'a> {
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(self.faint())
            .title(title.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
