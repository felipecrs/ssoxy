//! The colors of the extension's own pages (`crates/extension/extension/ssoxy.css`), light and dark.
//! `tests` there and here check that the two stay equal: change a color in both.
use tiny_skia::Color;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn with_alpha(self, alpha: f32) -> Color {
        let a = alpha.clamp(0.0, 1.0);
        Color::from_rgba8(self.0, self.1, self.2, (a * 255.0).round() as u8)
    }
    pub fn color(self) -> Color {
        self.with_alpha(1.0)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub surface: Rgb,
    pub fg: Rgb,
    pub muted: Rgb,
    pub border: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
    pub dark: bool,
}

pub const LIGHT: Palette = Palette {
    surface: Rgb(0xf6, 0xf8, 0xfa),
    fg: Rgb(0x1f, 0x23, 0x28),
    muted: Rgb(0x59, 0x63, 0x6e),
    border: Rgb(0xd1, 0xd9, 0xe0),
    accent: Rgb(0x1a, 0x5f, 0xb4),
    on_accent: Rgb(0xff, 0xff, 0xff),
    ok: Rgb(0x1a, 0x7f, 0x37),
    warn: Rgb(0x9a, 0x67, 0x00),
    bad: Rgb(0xcf, 0x22, 0x2e),
    dark: false,
};

pub const DARK: Palette = Palette {
    surface: Rgb(0x16, 0x1b, 0x22),
    fg: Rgb(0xe6, 0xed, 0xf3),
    muted: Rgb(0x91, 0x98, 0xa1),
    border: Rgb(0x3d, 0x44, 0x4d),
    accent: Rgb(0x1f, 0x6f, 0xeb),
    on_accent: Rgb(0xff, 0xff, 0xff),
    ok: Rgb(0x3f, 0xb9, 0x50),
    warn: Rgb(0xd2, 0x99, 0x22),
    bad: Rgb(0xf8, 0x51, 0x49),
    dark: true,
};

impl Palette {
    pub fn of(dark: bool) -> Self {
        if dark { DARK } else { LIGHT }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The extension's stylesheet is the source of the colors: the first `:root` block is the light
    /// palette, the one inside `prefers-color-scheme: dark` the dark.
    #[test]
    fn the_colors_are_the_extensions() {
        let css = include_str!("../../extension/extension/ssoxy.css");
        let (light, dark) = css
            .split_once("@media (prefers-color-scheme: dark)")
            .unwrap();
        let hex = |block: &str, name: &str| {
            let at = block
                .find(&format!("--{name}:"))
                .unwrap_or_else(|| panic!("--{name}"));
            let v = block[at..].split(['#', ';']).nth(1).unwrap().trim();
            Rgb(
                u8::from_str_radix(&v[0..2], 16).unwrap(),
                u8::from_str_radix(&v[2..4], 16).unwrap(),
                u8::from_str_radix(&v[4..6], 16).unwrap(),
            )
        };
        for (block, p) in [(light, LIGHT), (dark, DARK)] {
            assert_eq!(hex(block, "surface"), p.surface);
            assert_eq!(hex(block, "fg"), p.fg);
            assert_eq!(hex(block, "muted"), p.muted);
            assert_eq!(hex(block, "border"), p.border);
            assert_eq!(hex(block, "accent"), p.accent);
            assert_eq!(hex(block, "on-accent"), p.on_accent);
            assert_eq!(hex(block, "ok"), p.ok);
            assert_eq!(hex(block, "warn"), p.warn);
            assert_eq!(hex(block, "bad"), p.bad);
        }
    }
}
