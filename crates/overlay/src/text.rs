//! Text: cleaning what came from outside, the embedded font, and laying lines out in a width.
//!
//! A host name, an error's words or a reason can come from outside ssoxy (a site, an extension, an
//! agent's arguments). [`clean`] turns every control character into a visible escape, so text
//! never changes what is drawn around it, and [`Fonts::wrap`] cuts it to the room it has.
use fontdue::{Font, FontSettings};
use std::{cell::RefCell, collections::HashMap};

/// Inter, subset to Latin (SIL OFL 1.1, `assets/Inter-LICENSE.txt`), regular and semibold.
const REGULAR: &[u8] = include_bytes!("../assets/Inter-Regular-subset.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../assets/Inter-SemiBold-subset.ttf");

/// The most characters of any text taken from outside, before layout: the rest is cut, so a huge
/// string costs nothing.
pub const MAX_CHARS: usize = 400;

/// `text` with its control characters escaped (`\u{1b}`), line breaks and tabs as spaces, and cut to
/// [`MAX_CHARS`]. Bidirectional controls and zero-width characters are escaped too: they would
/// reorder or hide what is drawn next to them. A cookie value never reaches this function; a caller
/// passes only words.
pub fn clean(text: &str) -> String {
    text.chars()
        .take(MAX_CHARS)
        .map(|c| match c {
            '\n' | '\r' | '\t' => " ".to_owned(),
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}') =>
            {
                c.escape_unicode().to_string()
            }
            c => c.to_string(),
        })
        .collect()
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Semibold,
}

/// A glyph's coverage, as the rasterizer made it.
pub struct Glyph {
    pub width: usize,
    pub height: usize,
    pub xmin: i32,
    pub ymin: i32,
    pub advance: f32,
    pub coverage: Vec<u8>,
}

/// The two fonts and a cache of the glyphs rasterized so far.
pub struct Fonts {
    regular: Font,
    semibold: Font,
    cache: RefCell<HashMap<(Weight, char, u32), std::rc::Rc<Glyph>>>,
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    pub fn new() -> Self {
        let load = |bytes| {
            Font::from_bytes(bytes, FontSettings::default()).expect("the embedded font is valid")
        };
        Self {
            regular: load(REGULAR),
            semibold: load(SEMIBOLD),
            cache: RefCell::default(),
        }
    }

    fn font(&self, weight: Weight) -> &Font {
        match weight {
            Weight::Regular => &self.regular,
            Weight::Semibold => &self.semibold,
        }
    }

    /// `c` as the font has it, or `?` when the subset has no glyph for it.
    fn known(&self, weight: Weight, c: char) -> char {
        if self.font(weight).lookup_glyph_index(c) == 0 && c != ' ' {
            '?'
        } else {
            c
        }
    }

    /// The glyph of `c` at `px` pixels (rounded to a quarter pixel).
    pub fn glyph(&self, weight: Weight, c: char, px: f32) -> std::rc::Rc<Glyph> {
        let c = self.known(weight, c);
        let key = (weight, c, (px * 4.0).round() as u32);
        self.cache
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let (m, coverage) = self.font(weight).rasterize(c, px);
                std::rc::Rc::new(Glyph {
                    width: m.width,
                    height: m.height,
                    xmin: m.xmin,
                    ymin: m.ymin,
                    advance: m.advance_width,
                    coverage,
                })
            })
            .clone()
    }

    /// How wide `text` is at `px` pixels.
    pub fn width(&self, weight: Weight, text: &str, px: f32) -> f32 {
        text.chars()
            .map(|c| self.glyph(weight, c, px).advance)
            .sum()
    }

    /// `text` cut to fit `max_width`, ending in `…` when something was left out.
    pub fn ellipsize(&self, weight: Weight, text: &str, px: f32, max_width: f32) -> String {
        if self.width(weight, text, px) <= max_width {
            return text.to_owned();
        }
        let dots = self.width(weight, "…", px);
        let (mut out, mut used) = (String::new(), 0.0);
        for c in text.chars() {
            let w = self.glyph(weight, c, px).advance;
            if used + w + dots > max_width {
                break;
            }
            out.push(c);
            used += w;
        }
        out.truncate(out.trim_end().len());
        out.push('…');
        out
    }

    /// `text` broken at spaces into at most `max_lines` lines of at most `max_width`; what does not
    /// fit ends the last line with `…`. A word longer than a line is cut where the line ends.
    pub fn wrap(
        &self,
        weight: Weight,
        text: &str,
        px: f32,
        max_width: f32,
        max_lines: usize,
    ) -> Vec<String> {
        let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
        let (mut lines, mut line, mut i) = (Vec::new(), String::new(), 0);
        while i < words.len() && lines.len() < max_lines {
            let tried = if line.is_empty() {
                words[i].to_owned()
            } else {
                format!("{line} {}", words[i])
            };
            if self.width(weight, &tried, px) <= max_width {
                line = tried;
                i += 1;
            } else if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            } else {
                // A word that does not fit a line of its own.
                lines.push(self.ellipsize(weight, words[i], px, max_width));
                i += 1;
            }
        }
        if !line.is_empty() && lines.len() < max_lines {
            lines.push(line);
        }
        if i < words.len()
            && let Some(last) = lines.last_mut()
            && !last.ends_with('…')
        {
            *last = self.ellipsize(weight, &format!("{last} …"), px, max_width);
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_and_bidi_are_escaped_not_drawn() {
        assert_eq!(clean("a\u{1b}[31mb"), "a\\u{1b}[31mb");
        assert_eq!(clean("a\u{202e}b"), "a\\u{202e}b");
        assert_eq!(clean("one\ntwo\tthree\r"), "one two three ");
        assert_eq!(clean("zero\u{200b}width"), "zero\\u{200b}width");
        assert_eq!(clean(&"x".repeat(MAX_CHARS * 3)).chars().count(), MAX_CHARS);
    }

    #[test]
    fn a_glyph_the_font_lacks_is_a_question_mark() {
        let f = Fonts::new();
        let (a, b) = (
            f.glyph(Weight::Regular, '日', 13.0),
            f.glyph(Weight::Regular, '?', 13.0),
        );
        assert_eq!(
            (a.width, a.height, a.advance),
            (b.width, b.height, b.advance)
        );
    }

    #[test]
    fn text_is_cut_to_its_room() {
        let f = Fonts::new();
        let long = "grafana.internal.example.com/".repeat(10);
        let cut = f.ellipsize(Weight::Semibold, &long, 13.0, 200.0);
        assert!(
            cut.ends_with('…') && f.width(Weight::Semibold, &cut, 13.0) <= 200.0,
            "{cut}"
        );
        assert_eq!(f.ellipsize(Weight::Semibold, "short", 13.0, 200.0), "short");
    }

    #[test]
    fn wrapping_ends_in_an_ellipsis_when_text_is_left() {
        let f = Fonts::new();
        let text = "ssoxy looked in Brave for a cookie that marks a login and found none, so keep signing in there and it carries on by itself when one shows up in the profile";
        let lines = f.wrap(Weight::Regular, text, 12.0, 250.0, 2);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].ends_with('…'), "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|l| f.width(Weight::Regular, l, 12.0) <= 250.0),
            "{lines:?}"
        );
        let short = f.wrap(Weight::Regular, "two words", 12.0, 250.0, 2);
        assert_eq!(short, ["two words"]);
        let one_word = f.wrap(Weight::Regular, &"w".repeat(200), 12.0, 250.0, 2);
        assert!(
            one_word.len() <= 2 && one_word[0].ends_with('…'),
            "{one_word:?}"
        );
    }
}
