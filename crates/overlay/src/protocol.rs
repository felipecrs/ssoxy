//! The messages ssoxy and the overlay process exchange: one JSON object per line, in each direction,
//! over a connection only the same user can open (ADR 0057).
//!
//! `ssoxy` says what to show (`show`, `close`) and the overlay says what happened (`click`,
//! `dismissed`, `gone`). A click is only a report: the ssoxy process that showed the card does what
//! it means, so the overlay never opens a page or runs anything, and has no message that approves.
use crate::{ButtonKind, Card};
use serde::{Deserialize, Serialize};

/// The protocol's version. `hello` carries it in both directions; a side that does not know the
/// other's closes the connection.
pub const VERSION: u32 = 1;

/// The longest line either side accepts. A longer one ends the connection.
pub const MAX_LINE: usize = 4096;

/// Most cards one connection may have on screen: an agent that loops cannot fill the screen.
pub const MAX_CARDS_PER_CONNECTION: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ToOverlay {
    /// The first line of a connection.
    Hello { v: u32 },
    /// Shows the card, or replaces the one with its id.
    Show { card: Card },
    /// The card is no longer needed: it fades out.
    Close { id: String },
    /// A message this version does not know. It is ignored, so a newer ssoxy can talk to an older
    /// overlay.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum FromOverlay {
    Hello {
        v: u32,
    },
    Click {
        id: String,
        button: ButtonKind,
    },
    Dismissed {
        id: String,
    },
    Gone {
        id: String,
    },
    #[serde(other)]
    Unknown,
}

/// A message as one line, without its newline.
pub fn encode<T: Serialize>(message: &T) -> String {
    serde_json::to_string(message).expect("a message is serializable")
}

/// A line as a message. A line over [`MAX_LINE`] is refused before it is parsed.
pub fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> Result<T, String> {
    if line.len() > MAX_LINE {
        return Err(format!(
            "a line of {} bytes (the most is {MAX_LINE})",
            line.len()
        ));
    }
    serde_json::from_str(line.trim_end()).map_err(|e| e.to_string())
}

/// The next line of `reader`, without its newline, or `None` at the end. A line over [`MAX_LINE`]
/// is an error: it is never read whole, so a peer cannot make the reader allocate without limit.
pub fn read_line(reader: &mut impl std::io::BufRead) -> std::io::Result<Option<String>> {
    use std::io::{BufRead, Read};
    let mut line = Vec::new();
    let n = reader
        .by_ref()
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') && line.len() > MAX_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a line that is too long",
        ));
    }
    String::from_utf8(line)
        .map(|l| Some(l.trim_end().to_owned()))
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "a line that is not UTF-8")
        })
}

impl From<crate::scene::Action> for FromOverlay {
    fn from(a: crate::scene::Action) -> Self {
        use crate::scene::Action::*;
        match a {
            Click { id, button } => Self::Click { id, button },
            Dismissed { id } => Self::Dismissed { id },
            Gone { id } => Self::Gone { id },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Phase;

    #[test]
    fn messages_round_trip_on_one_line() {
        let card = Card::new(
            "c1",
            "grafana.example.com",
            "Brave",
            Phase::NoCookie {
                looked_for: "its cookies".into(),
            },
        );
        let m = ToOverlay::Show { card };
        let line = encode(&m);
        assert!(!line.contains('\n'));
        assert_eq!(decode::<ToOverlay>(&line), Ok(m));
        assert_eq!(
            encode(&FromOverlay::Click {
                id: "c1".into(),
                button: ButtonKind::OpenSignIn
            }),
            r#"{"ev":"click","id":"c1","button":"open_sign_in"}"#
        );
    }

    #[test]
    fn what_this_version_does_not_know_is_ignored_not_fatal() {
        assert_eq!(
            decode::<ToOverlay>(r#"{"op":"from_the_future","x":1}"#),
            Ok(ToOverlay::Unknown)
        );
        assert_eq!(
            decode::<FromOverlay>(r#"{"ev":"later"}"#),
            Ok(FromOverlay::Unknown)
        );
        assert!(decode::<ToOverlay>("not json").is_err());
        assert!(
            decode::<ToOverlay>(&format!(
                r#"{{"op":"close","id":"{}"}}"#,
                "x".repeat(MAX_LINE)
            ))
            .is_err()
        );
    }

    #[test]
    fn a_line_is_read_whole_and_a_huge_one_is_refused() {
        let mut ok = std::io::Cursor::new(b"one\ntwo\n".to_vec());
        assert_eq!(read_line(&mut ok).unwrap().as_deref(), Some("one"));
        assert_eq!(read_line(&mut ok).unwrap().as_deref(), Some("two"));
        assert_eq!(read_line(&mut ok).unwrap(), None);
        let mut huge = std::io::Cursor::new(vec![b'x'; MAX_LINE * 3]);
        assert!(read_line(&mut huge).is_err());
    }

    #[test]
    fn there_is_no_message_that_approves() {
        // The buttons a card can have are a closed list of navigation and stopping: a line that names
        // another button does not parse.
        let line = r#"{"op":"show","card":{"id":"a","host":"h","browser":"b","phase":{"kind":"opening"},"buttons":["approve"]}}"#;
        assert!(decode::<ToOverlay>(line).is_err());
    }
}
