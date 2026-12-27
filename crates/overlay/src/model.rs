//! What a card says. It holds words and a phase, and never a cookie, a query or anything a page said
//! (ADR 0044): the overlay only draws what ssoxy chose to tell the user.
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Where a wait stands. Each phase has its own icon, color and words ([`Card::title`],
/// [`Card::detail`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    /// ssoxy is opening the browser (and the sign-in page in it).
    Opening,
    /// ssoxy opened the site to let it renew the session by itself, and asks for the user only if
    /// that does not work.
    Renewing,
    /// The page is open and ssoxy watches for the session to show up.
    WaitingSignIn,
    /// The wait has gone on and no cookie looks like a login yet (ADR 0053). `looked_for` says in
    /// plain words what ssoxy looked at, such as "cookies of grafana.example.com in Brave".
    NoCookie { looked_for: String },
    /// A page needs the user: a captcha, a consent page, a sign-in page. `reason` is one short line.
    NeedsYou { reason: String },
    /// The extension has no permission for the site yet (ADR 0049): the user clicks Allow in it.
    AllowInExtension,
    /// A page needs the user's session and the host isn't in `allow`: the card's **Allow** button
    /// adds it (ADR 0095).
    NotInAllow,
    /// It worked. `note` is one short line ("Cookies found. Carrying on.").
    Done { note: String },
    /// It did not. `why` is one short line, the first line of ssoxy's own error.
    Failed { why: String },
    /// The wait ended without the user.
    TimedOut,
    /// Something ssoxy wants the user to know, with its own title: what its desktop notification
    /// said before the overlay. It leaves by itself after a few seconds.
    Notice { title: String, text: String },
}

/// What a card's buttons can be. A closed list with fixed labels: whoever shows a card cannot make
/// the overlay say anything else on a button. The one that approves, `Allow`, is never the default
/// and no key presses it (ADR 0095).
/// The overlay only reports a click; the ssoxy process that showed the card does what it means.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonKind {
    OpenSignIn,
    OpenBrowser,
    OpenPage,
    StopWaiting,
    Allow,
}

impl ButtonKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenSignIn => "Open sign-in page",
            Self::OpenBrowser => "Open browser",
            Self::OpenPage => "Open page",
            Self::StopWaiting => "Stop waiting",
            Self::Allow => "Allow",
        }
    }
}

/// One card. `id` is the sender's own name for it: sending a card with the id of one on screen
/// replaces it, which is how a wait moves from one phase to the next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    /// The site the wait is for, as a host name.
    pub host: String,
    /// The browser's name, such as `Brave`.
    pub browser: String,
    pub phase: Phase,
    #[serde(default)]
    pub buttons: Vec<ButtonKind>,
    /// How long the wait has gone on before this card was sent, for a card that is replaced.
    #[serde(default)]
    pub waited_ms: u64,
}

impl Card {
    pub fn new(id: &str, host: &str, browser: &str, phase: Phase) -> Self {
        let buttons = phase.default_buttons();
        Self {
            id: id.to_owned(),
            host: host.to_owned(),
            browser: browser.to_owned(),
            phase,
            buttons,
            waited_ms: 0,
        }
    }

    /// The first line: what is going on.
    pub fn title(&self) -> String {
        let (host, browser) = (&self.host, &self.browser);
        match &self.phase {
            Phase::Opening => format!("Opening {browser}…"),
            Phase::Renewing => format!("Renewing your session on {host}"),
            Phase::Notice { title, .. } => title.clone(),
            Phase::WaitingSignIn => format!("Waiting for you to sign in to {host}"),
            Phase::NoCookie { .. } => format!("No sign-in cookie yet for {host}"),
            Phase::NeedsYou { .. } => format!("{host} needs you"),
            Phase::AllowInExtension => format!("Allow {host} in the ssoxy extension"),
            Phase::NotInAllow => format!("Let ssoxy use your session on {host}?"),
            Phase::Done { .. } => format!("Signed in to {host}"),
            Phase::Failed { .. } => format!("Could not read your session for {host}"),
            Phase::TimedOut => format!("Stopped waiting for {host}"),
        }
    }

    /// The lines under it. `waited` is how long the wait has gone on, shown as `m:ss`.
    pub fn detail(&self, waited: Duration) -> String {
        let (host, browser) = (&self.host, &self.browser);
        let clock = clock(waited);
        match &self.phase {
            Phase::Opening => format!("{host} opens there. ssoxy then waits for you to sign in."),
            Phase::Renewing => format!(
                "ssoxy opened {host} in {browser}. It asks you to sign in only if that does not work."
            ),
            Phase::Notice { text, .. } => text.clone(),
            Phase::WaitingSignIn => format!("{clock} · watching {browser} for your sign-in"),
            Phase::NoCookie { looked_for } => {
                format!(
                    "{clock} · ssoxy checked {looked_for}: no cookie looks like a login yet. Keep signing in there."
                )
            }
            Phase::NeedsYou { reason } => reason.clone(),
            Phase::AllowInExtension => format!(
                "Click the ssoxy icon in {browser}, then Allow. ssoxy carries on by itself."
            ),
            Phase::NotInAllow => "Allow adds it to your allow list: every agent and command can \
                                  then use your session there, until you remove it."
                .into(),
            Phase::Done { note } => note.clone(),
            Phase::Failed { why } => why.clone(),
            Phase::TimedOut => format!("Nothing after {clock}. Run the command again to retry."),
        }
    }

    /// The card with its words cleaned and cut ([`crate::text::clean`]), which is how one that came
    /// over the wire is made safe to draw.
    pub fn sanitized(self) -> Self {
        self.cut(1, true)
    }

    /// The card as a client sends it: words cleaned and cut, then cut again until its line is no
    /// longer than `max_line` (the overlay hangs up on a longer one). The id stays as it is, since the
    /// sender knows the card by it.
    pub fn fitted(self, max_line: usize) -> Self {
        let mut div = 1;
        loop {
            let card = self.clone().cut(div, false);
            let long = serde_json::to_string(&card).map_or(0, |l| l.len());
            if long + 64 <= max_line || div >= 64 {
                return card;
            }
            div *= 2;
        }
    }

    fn cut(mut self, div: usize, id_too: bool) -> Self {
        use crate::text::clean;
        let one =
            |s: &mut String, max: usize| *s = clean(s).chars().take((max / div).max(1)).collect();
        if id_too {
            one(&mut self.id, 64);
        }
        one(&mut self.host, 253);
        one(&mut self.browser, 40);
        match &mut self.phase {
            Phase::NoCookie { looked_for } => one(looked_for, 120),
            Phase::NeedsYou { reason } => one(reason, 200),
            Phase::Done { note } => one(note, 120),
            Phase::Failed { why } => one(why, 200),
            Phase::Notice { title, text } => {
                one(title, 80);
                one(text, 200);
            }
            Phase::Opening
            | Phase::Renewing
            | Phase::WaitingSignIn
            | Phase::AllowInExtension
            | Phase::NotInAllow
            | Phase::TimedOut => {}
        }
        self.buttons.truncate(3);
        self.buttons.dedup();
        self
    }

    /// How long the card stays once shown, if it leaves by itself: a finished wait a moment, a notice
    /// long enough to read.
    pub fn stays(&self) -> Option<std::time::Duration> {
        match self.phase {
            Phase::Done { .. } => Some(crate::anim::DONE_STAYS),
            Phase::Notice { .. } => Some(crate::anim::NOTICE_STAYS),
            _ => None,
        }
    }
}

impl Phase {
    /// Whether the phase says how a wait ended (or is a notice), so it is worth showing after its
    /// sender is gone. The others show a wait that only the sender can end.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Done { .. } | Self::Failed { .. } | Self::TimedOut | Self::Notice { .. }
        )
    }

    /// The buttons a phase has unless the sender chooses.
    pub fn default_buttons(&self) -> Vec<ButtonKind> {
        match self {
            Self::Opening | Self::Renewing | Self::Notice { .. } => vec![],
            Self::WaitingSignIn => vec![ButtonKind::OpenSignIn, ButtonKind::StopWaiting],
            Self::NoCookie { .. } => vec![ButtonKind::OpenSignIn, ButtonKind::StopWaiting],
            Self::NeedsYou { .. } => vec![ButtonKind::OpenPage],
            Self::AllowInExtension => vec![ButtonKind::OpenBrowser],
            Self::NotInAllow => vec![ButtonKind::Allow],
            Self::Done { .. } | Self::Failed { .. } | Self::TimedOut => vec![],
        }
    }
}

/// `0:42`, `12:05`, `1:02:03`.
pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_cut_until_its_line_fits_and_keeps_its_id() {
        let card = Card::new(
            "signin-0123456789abcdef",
            "a.example.com",
            "Brave",
            Phase::Notice {
                title: "title ".repeat(30),
                text: "word ".repeat(100),
            },
        );
        let line = |c: &Card| serde_json::to_string(c).unwrap().len();
        // Room enough: only the limits of each field apply.
        let roomy = card.clone().fitted(4096);
        let Phase::Notice { text, .. } = &roomy.phase else {
            panic!()
        };
        assert_eq!(text.chars().count(), 200);
        // Tight: cut again until the line fits, whatever it was.
        let tight = card.clone().fitted(300);
        assert!(line(&tight) + 64 <= 300, "{} bytes", line(&tight));
        assert_eq!(tight.id, "signin-0123456789abcdef");
        assert_eq!(tight.host, "a.example.com");
        // Where nothing can fit it still ends, with the id the sender knows.
        let hopeless = card.fitted(10);
        assert_eq!(hopeless.id, "signin-0123456789abcdef");
    }

    #[test]
    fn the_clock_reads_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_secs(42)), "0:42");
        assert_eq!(clock(Duration::from_secs(725)), "12:05");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn a_card_from_outside_is_cleaned_and_limited() {
        let card = Card {
            id: "a\u{1b}b".into(),
            host: "evil\u{202e}.example".into(),
            browser: "B".repeat(500),
            phase: Phase::Failed {
                why: "line one\nline two".into(),
            },
            buttons: vec![ButtonKind::OpenPage; 9],
            waited_ms: 0,
        }
        .sanitized();
        assert_eq!(card.id, "a\\u{1b}b");
        assert_eq!(card.host, "evil\\u{202e}.example");
        assert_eq!(card.browser.chars().count(), 40);
        assert_eq!(
            card.phase,
            Phase::Failed {
                why: "line one line two".into()
            }
        );
        assert_eq!(card.buttons, [ButtonKind::OpenPage]);
    }

    #[test]
    fn button_labels_are_fixed() {
        assert_eq!(ButtonKind::StopWaiting.label(), "Stop waiting");
        // The wire names are the variants' own: nothing on the wire sets a label.
        assert_eq!(
            serde_json::to_string(&ButtonKind::OpenSignIn).unwrap(),
            "\"open_sign_in\""
        );
    }
}
