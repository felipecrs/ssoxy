//! Cleaning the text that came from outside before it is drawn.
//!
//! A host name, an error's words or a reason can come from outside ssoxy (a site, an extension, an
//! agent's arguments). [`clean`] turns every control character into a visible escape, so text never
//! changes what is drawn around it. The card cuts what is left to the room it has.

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
                || matches!(
                    c,
                    '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                ) =>
            {
                c.escape_unicode().to_string()
            }
            c => c.to_string(),
        })
        .collect()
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
}
