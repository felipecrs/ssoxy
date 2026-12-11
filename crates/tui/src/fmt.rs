//! Small text helpers shared by the tabs. Everything that came from a file goes through [`clean`]
//! before it is drawn: a log line or a config value must not drive the terminal.
use ssoxy_core::log::Timestamp;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// `text` on one line, its control characters escaped (ADR 0051: what a file says never drives the
/// terminal).
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(' '),
            // Bidirectional overrides and isolates would reorder what is drawn around them.
            c if c.is_control() || is_bidi(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Whether `c` may be typed or pasted into a prompt: not a control character, and not one that
/// reorders what is drawn around it.
pub fn plain(c: char) -> bool {
    !c.is_control() && !is_bidi(c)
}

fn is_bidi(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `text` cut to `max` characters, with `…`.
pub fn clip(text: &str, max: usize) -> String {
    ssoxy_core::log::clip(text, max)
}

/// `text` broken into lines of at most `width` cells, at spaces where it can be and in the
/// middle of a word that is longer than a line. What the help and the questions are drawn from, so
/// that the number of lines is known and the last one is never cut.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut len = 0;
    for word in text.split_whitespace() {
        let mut word = word;
        loop {
            let n = word.width();
            let gap = usize::from(len > 0);
            if len + gap + n <= width {
                if gap > 0 {
                    line.push(' ');
                }
                line.push_str(word);
                len += gap + n;
                break;
            }
            if len > 0 {
                lines.push(std::mem::take(&mut line));
                len = 0;
                continue;
            }
            // A word longer than a line, which is cut where the line ends (never to nothing: a
            // character wider than the line goes on a line of its own).
            let mut used = 0;
            let mut at = word.len();
            for (i, c) in word.char_indices() {
                let w = c.width().unwrap_or(0);
                if used + w > width && i > 0 {
                    at = i;
                    break;
                }
                used += w;
            }
            lines.push(word[..at].to_owned());
            word = &word[at..];
        }
    }
    if len > 0 || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// `5s`, `3m`, `2h` or `4d`: how long before `now` it was.
pub fn ago(now: Timestamp, at: Timestamp) -> String {
    let s = (now.as_second() - at.as_second()).max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// `850ms`, `1.2s` or `3m`: how long something took.
pub fn took(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.0),
        _ => format!("{}m", ms / 60_000),
    }
}

/// The time of day, in UTC as the log writes it.
pub fn clock(at: Timestamp) -> String {
    at.strftime("%H:%M:%S").to_string()
}

/// The date and time, in UTC.
pub fn stamp(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_wrapped_to_the_width_and_nothing_is_lost() {
        assert_eq!(wrap("a bb ccc dddd", 6), ["a bb", "ccc", "dddd"]);
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("abcdefghij kl", 4), ["abcd", "efgh", "ij", "kl"]);
        let text = "Take the host under the cursor out of allow, after a y (Enter also confirms)";
        for width in 1..40 {
            let lines = wrap(text, width);
            assert!(lines.iter().all(|l| l.chars().count() <= width), "{width}");
            let joined: String = lines.concat().split_whitespace().collect();
            assert_eq!(joined, text.split_whitespace().collect::<String>());
        }
    }

    #[test]
    fn short_forms() {
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let at = |t: &str| t.parse::<Timestamp>().unwrap();
        assert_eq!(ago(now, at("2026-12-10T11:59:30Z")), "30s");
        assert_eq!(ago(now, at("2026-12-10T11:55:00Z")), "5m");
        assert_eq!(ago(now, at("2026-12-10T09:00:00Z")), "3h");
        assert_eq!(ago(now, at("2026-12-08T12:00:00Z")), "2d");
        assert_eq!(ago(now, at("2026-12-11T12:00:00Z")), "0s");
        assert_eq!(took(850), "850ms");
        assert_eq!(took(1200), "1.2s");
        assert_eq!(took(180_000), "3m");
        assert_eq!(clean("a\x1b[31mb\nc"), "a\\u{1b}[31mb c");
        assert_eq!(clean("a\u{202e}b"), "a\\u{202e}b");
        assert_eq!(clip("abcdefgh", 5), "abcde…");
    }
}
