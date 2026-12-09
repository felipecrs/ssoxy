//! The look of the pages ssoxy serves: the sign-in page and the "can't sign in" page. They follow
//! the system's light or dark setting. The extension's own pages carry the same palette in
//! `crates/extension/extension/ssoxy.css`; the two can't share a file, so a test fails when the
//! palettes differ.

/// The palette, then the few rules the pages use. Keep the palette block as it is in `ssoxy.css`.
pub(super) const CSS: &str = r#":root {
  color-scheme: light dark;
  --bg: #ffffff;
  --surface: #f6f8fa;
  --fg: #1f2328;
  --muted: #59636e;
  --border: #d1d9e0;
  --accent: #1a5fb4;
  --on-accent: #ffffff;
  --accent-hover: #174f96;
  --link: #0969da;
  --ok: #1a7f37;
  --warn: #9a6700;
  --bad: #cf222e;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0d1117;
    --surface: #161b22;
    --fg: #e6edf3;
    --muted: #9198a1;
    --border: #3d444d;
    --accent: #1f6feb;
    --on-accent: #ffffff;
    --accent-hover: #1a5fd0;
    --link: #4493f8;
    --ok: #3fb950;
    --warn: #d29922;
    --bad: #f85149;
  }
}
body { max-width: 36em; margin: 3em auto; padding: 0 1em; background: var(--bg); color: var(--fg); font: 16px/1.5 system-ui, sans-serif; }
a { color: var(--link); }
code { font: .9em ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; background: var(--surface); border: 1px solid var(--border); border-radius: 4px; padding: .05em .35em; }
.small { color: var(--muted); font-size: .9em; }
button { font: inherit; padding: .5em 1.2em; margin-right: .5em; border-radius: 8px; border: 1px solid var(--border); background: var(--bg); color: var(--fg); cursor: pointer; }
button:hover { border-color: var(--muted); }
button.primary { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 600; }
button.primary:hover { background: var(--accent-hover); border-color: var(--accent-hover); }
:is(a, button):focus-visible { outline: 2px solid var(--link); outline-offset: 2px; }
"#;

#[cfg(test)]
mod tests {
    use super::CSS;
    use std::collections::BTreeMap;

    const EXTENSION_CSS: &str = include_str!("../../../extension/extension/ssoxy.css");

    type Vars<'a> = BTreeMap<&'a str, &'a str>;

    /// The custom properties declared in `css`, such as `--bg: #fff;`.
    fn vars(css: &str) -> Vars<'_> {
        css.split(';')
            .filter_map(|d| {
                // Past the last brace, so a rule's first declaration isn't glued to its selector.
                let (name, value) = d.rsplit(['{', '}']).next()?.split_once(':')?;
                name.trim()
                    .starts_with("--")
                    .then(|| (name.trim(), value.trim()))
            })
            .collect()
    }

    /// The light palette, and the dark one: the custom properties before the dark media query, and
    /// those inside it.
    fn palettes(css: &str) -> (Vars<'_>, Vars<'_>) {
        let at = css
            .find("@media (prefers-color-scheme: dark)")
            .expect("a dark palette");
        let mut depth = 0;
        let mut end = css.len();
        for (i, c) in css[at..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = at + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        (vars(&css[..at]), vars(&css[at..end]))
    }

    #[test]
    fn the_pages_ssoxy_serves_and_the_extension_share_one_palette() {
        for css in [CSS, EXTENSION_CSS] {
            assert!(
                css.contains("color-scheme: light dark"),
                "forms follow the theme too"
            );
        }
        let (light, dark) = palettes(CSS);
        assert!(light.len() >= 10, "{light:?}");
        assert_eq!(
            light.keys().collect::<Vec<_>>(),
            dark.keys().collect::<Vec<_>>(),
            "the dark palette sets every color the light one does"
        );
        let (ext_light, ext_dark) = palettes(EXTENSION_CSS);
        assert_eq!(
            light, ext_light,
            "light palettes differ: serve/theme.rs and ssoxy.css"
        );
        assert_eq!(
            dark, ext_dark,
            "dark palettes differ: serve/theme.rs and ssoxy.css"
        );
    }

    /// WCAG relative luminance of `#rrggbb`.
    fn luminance(hex: &str) -> f64 {
        let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap();
        let channel = |shift: u32| {
            let c = f64::from((n >> shift) & 255) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_and_controls_are_readable_in_light_and_dark() {
        // Pairs that carry text must reach 4.5 (WCAG AA), body text 7; the status dots and
        // borders are not text, and a dot always has its words beside it.
        let pairs = [
            ("fg", "bg", 7.0),
            ("fg", "surface", 7.0),
            ("muted", "bg", 4.5),
            ("muted", "surface", 4.5),
            ("link", "bg", 4.5),
            ("link", "surface", 4.5),
            ("on-accent", "accent", 4.5),
            ("on-accent", "accent-hover", 4.5),
            ("ok", "surface", 3.0),
            ("warn", "surface", 3.0),
            ("bad", "surface", 3.0),
            ("accent", "bg", 3.0),
        ];
        let (light, dark) = palettes(CSS);
        for (name, palette) in [("light", light), ("dark", dark)] {
            for (a, b, min) in pairs {
                let ratio = contrast(
                    palette[format!("--{a}").as_str()],
                    palette[format!("--{b}").as_str()],
                );
                assert!(
                    ratio >= min,
                    "{name}: {a} on {b} is {ratio:.2}, wanted {min}"
                );
            }
        }
    }
}
