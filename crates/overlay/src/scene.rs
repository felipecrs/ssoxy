//! The cards on screen: when each appeared, left or changed, what a click or Esc does to them, and
//! how soon the next frame is needed. Time is always an argument (the [`Duration`] since the overlay
//! started), so a test steps it as it likes.
use crate::{
    ButtonKind, Card, Phase,
    anim::{self, DONE_STAYS, ENTER, EXIT},
    layout::{self, CardLayout, GAP, MARGIN, MAX_CARDS, PILL_H, Rect, WINDOW_W},
    text::Fonts,
};
use std::time::Duration;

/// What the overlay tells the process that showed a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// The user clicked a button. The process that showed the card does what it means.
    Click { id: String, button: ButtonKind },
    /// The user closed the card (its × or Esc).
    Dismissed { id: String },
    /// A finished card left by itself.
    Gone { id: String },
}

pub(crate) struct Entry {
    pub card: Card,
    pub appeared: Duration,
    pub phase_since: Duration,
    /// How long the wait had gone on when the card first showed, and when that was.
    pub waited_before: Duration,
    pub leaving: Option<Duration>,
    /// When a finished card starts to leave.
    pub leaves_at: Option<Duration>,
    /// Whether its leaving is the user's (reported as [`Action::Dismissed`] already) or the
    /// sender's: neither is reported again when it is gone.
    pub reported: bool,
    /// The card's drawn body, kept while it is the same ([`crate::render`]).
    pub body: std::cell::RefCell<Option<(crate::render::Body, tiny_skia::Pixmap)>>,
}

/// What a frame draws: the cards as placed in the window, and its size.
pub(crate) struct Frame<'a> {
    pub placed: Vec<Placed<'a>>,
    pub w: f32,
    pub h: f32,
    pub pill: Option<Rect>,
}

/// A card as it is placed in the window.
pub(crate) struct Placed<'a> {
    pub entry: &'a Entry,
    pub top: f32,
    pub layout: CardLayout,
}

#[derive(Default)]
pub struct Scene {
    pub(crate) fonts: Fonts,
    pub(crate) entries: Vec<Entry>,
    /// The pointer, in logical window pixels, while it is over the window.
    pub(crate) pointer: Option<(f32, f32)>,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Shows `card`, or replaces the card with the same id (it keeps its place and its clock).
    pub fn show(&mut self, card: Card, now: Duration) {
        let card = card.sanitized();
        let leaves_at = card.is_final().then(|| now + DONE_STAYS);
        if let Some(e) = self.entries.iter_mut().find(|e| e.card.id == card.id) {
            if e.card.phase != card.phase {
                e.phase_since = now;
            }
            e.card = card;
            e.leaving = None;
            e.reported = false;
            e.leaves_at = leaves_at;
        } else {
            let waited_before = Duration::from_millis(card.waited_ms);
            self.entries.push(Entry {
                card,
                appeared: now,
                phase_since: now,
                waited_before,
                leaving: None,
                leaves_at,
                reported: false,
                body: Default::default(),
            });
        }
    }

    /// The sender is done with the card: it fades out. Nothing is reported back.
    pub fn close(&mut self, id: &str, now: Duration) {
        if let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.card.id == id && e.leaving.is_none())
        {
            e.leaving = Some(now);
            e.reported = true;
        }
    }

    /// Removes the cards that have finished leaving, starts the finished ones leaving, and says which
    /// left by themselves.
    pub fn tick(&mut self, now: Duration) -> Vec<Action> {
        let mut out = Vec::new();
        for e in &mut self.entries {
            if e.leaving.is_none() && e.leaves_at.is_some_and(|t| now >= t) {
                e.leaving = Some(now);
            }
        }
        self.entries.retain(|e| {
            let gone = e.leaving.is_some_and(|t| now >= t + EXIT);
            if gone && !e.reported {
                out.push(Action::Gone {
                    id: e.card.id.clone(),
                });
            }
            !gone
        });
        out
    }

    pub fn hover(&mut self, pointer: Option<(f32, f32)>) {
        self.pointer = pointer;
    }

    /// A click at `x`, `y` (logical window pixels): a button, a ×, or nothing.
    pub fn click(&mut self, x: f32, y: f32, now: Duration) -> Option<Action> {
        let hit = self
            .frame(now)
            .placed
            .into_iter()
            .filter(|p| p.entry.leaving.is_none())
            .find_map(|p| {
                let (lx, ly) = (x - MARGIN, y - p.top);
                if p.layout.close.contains(lx, ly) {
                    return Some((p.entry.card.id.clone(), None));
                }
                p.layout
                    .buttons
                    .iter()
                    .find(|(_, r)| r.contains(lx, ly))
                    .map(|(kind, _)| (p.entry.card.id.clone(), Some(*kind)))
            })?;
        match hit {
            (id, Some(button)) => Some(Action::Click { id, button }),
            (id, None) => self.dismiss(&id, now),
        }
    }

    /// Esc: closes the card nearest the corner that is still there.
    pub fn escape(&mut self, now: Duration) -> Option<Action> {
        let id = self
            .entries
            .iter()
            .find(|e| e.leaving.is_none())?
            .card
            .id
            .clone();
        self.dismiss(&id, now)
    }

    fn dismiss(&mut self, id: &str, now: Duration) -> Option<Action> {
        let e = self.entries.iter_mut().find(|e| e.card.id == id)?;
        e.leaving = Some(now);
        e.reported = true;
        Some(Action::Dismissed { id: id.to_owned() })
    }

    /// How long the wait has gone on, for a card's clock.
    pub(crate) fn waited(e: &Entry, now: Duration) -> Duration {
        e.waited_before + now.saturating_sub(e.appeared)
    }

    /// The cards that are drawn, with their tops, the window's size and the pill, measured once.
    pub(crate) fn frame(&self, now: Duration) -> Frame<'_> {
        let mut top = MARGIN;
        let mut placed = Vec::new();
        for e in self.entries.iter().take(MAX_CARDS) {
            let layout = layout::card_layout(&self.fonts, &e.card, Self::waited(e, now));
            let h = layout.height;
            placed.push(Placed {
                entry: e,
                top,
                layout,
            });
            top += h + GAP;
        }
        let mut h = if placed.is_empty() {
            0.0
        } else {
            top - GAP + MARGIN
        };
        let pill = (self.hidden() > 0).then(|| {
            let rect = Rect {
                x: MARGIN,
                y: h - MARGIN + GAP,
                w: layout::CARD_W,
                h: PILL_H,
            };
            h += GAP + PILL_H;
            rect
        });
        Frame {
            placed,
            w: WINDOW_W,
            h,
            pill,
        }
    }

    /// How many cards wait behind the ones drawn.
    pub fn hidden(&self) -> usize {
        self.entries.len().saturating_sub(MAX_CARDS)
    }

    /// The window's size in logical pixels.
    pub fn size(&self, now: Duration) -> (f32, f32) {
        let f = self.frame(now);
        (f.w, f.h)
    }

    /// When the next frame is needed, or `None` while nothing moves and nothing on the cards changes,
    /// so a still card costs no CPU. A backend also draws on every event.
    pub fn next_frame_in(&self, now: Duration, reduce_motion: bool) -> Option<Duration> {
        const SMOOTH: Duration = Duration::from_millis(16);
        const AMBIENT: Duration = Duration::from_millis(33);
        let mut next: Option<Duration> = None;
        let mut want = |d: Duration| next = Some(next.map_or(d, |n| n.min(d)));
        for e in &self.entries {
            let since = now.saturating_sub(e.phase_since);
            if now < e.appeared + ENTER || e.leaving.is_some() {
                want(SMOOTH);
            }
            if let Some(t) = e.leaves_at.filter(|_| e.leaving.is_none()) {
                want(t.saturating_sub(now).max(SMOOTH));
            }
            let (animates, shows_clock) = match e.card.phase {
                Phase::Opening | Phase::AllowInExtension => (true, false),
                Phase::WaitingSignIn | Phase::NoCookie { .. } => (true, true),
                Phase::NeedsYou { .. } => (true, false),
                Phase::Done { .. } => (
                    since < anim::CHECK + Duration::from_millis(300) || since < anim::RING,
                    false,
                ),
                Phase::Failed { .. } => (since < anim::SHAKE, false),
                Phase::TimedOut => (false, true),
            };
            if animates && !reduce_motion {
                want(
                    if matches!(e.card.phase, Phase::Done { .. } | Phase::Failed { .. }) {
                        SMOOTH
                    } else {
                        AMBIENT
                    },
                );
            } else if animates && matches!(e.card.phase, Phase::Done { .. } | Phase::Failed { .. })
            {
                // Reduced motion shows the end at once; one frame after the phase began.
                if since < SMOOTH {
                    want(SMOOTH);
                }
            }
            if shows_clock {
                let into = Self::waited(e, now).subsec_millis();
                want(Duration::from_millis(1000 - u64::from(into)).max(SMOOTH));
            }
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Phase::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn waiting(id: &str) -> Card {
        Card::new(id, "grafana.example.com", "Brave", WaitingSignIn)
    }

    #[test]
    fn a_card_with_the_same_id_replaces_and_keeps_its_clock() {
        let mut s = Scene::new();
        s.show(waiting("a"), MS(1000));
        s.show(
            Card::new(
                "a",
                "grafana.example.com",
                "Brave",
                NoCookie {
                    looked_for: "x".into(),
                },
            ),
            MS(31_000),
        );
        assert_eq!(s.entries.len(), 1);
        assert_eq!(Scene::waited(&s.entries[0], MS(31_000)), MS(30_000));
        let mut late = Scene::new();
        late.show(
            Card {
                waited_ms: 45_000,
                ..waiting("b")
            },
            MS(0),
        );
        assert_eq!(
            Scene::waited(&late.entries[0], MS(2000)),
            MS(47_000),
            "a card that says it waited already"
        );
        assert_eq!(s.entries[0].phase_since, MS(31_000));
    }

    #[test]
    fn a_finished_card_leaves_by_itself_and_says_so_once() {
        let mut s = Scene::new();
        s.show(
            Card::new("a", "h", "Brave", Done { note: "ok".into() }),
            MS(0),
        );
        assert!(s.tick(MS(1900)).is_empty());
        assert!(s.tick(MS(2000)).is_empty(), "it is leaving");
        assert_eq!(s.tick(MS(2200)), [Action::Gone { id: "a".into() }]);
        assert!(s.is_empty());
        assert!(s.tick(MS(5000)).is_empty());
    }

    #[test]
    fn esc_closes_the_front_card_and_reports_it() {
        let mut s = Scene::new();
        s.show(waiting("a"), MS(0));
        s.show(waiting("b"), MS(0));
        assert_eq!(
            s.escape(MS(500)),
            Some(Action::Dismissed { id: "a".into() })
        );
        assert_eq!(
            s.escape(MS(510)),
            Some(Action::Dismissed { id: "b".into() })
        );
        assert_eq!(s.escape(MS(520)), None);
        assert!(
            s.tick(MS(900)).is_empty(),
            "a dismissal is reported once, when it happens"
        );
        assert!(s.is_empty());
    }

    #[test]
    fn clicks_land_on_what_was_drawn() {
        let mut s = Scene::new();
        s.show(waiting("a"), MS(0));
        let frame = s.frame(MS(0));
        let p = &frame.placed[0];
        let (kind, r) = p.layout.buttons[1];
        let (x, y) = (MARGIN + r.x + r.w / 2.0, p.top + r.y + r.h / 2.0);
        let close = p.layout.close;
        let (cx, cy) = (
            MARGIN + close.x + close.w / 2.0,
            p.top + close.y + close.h / 2.0,
        );
        drop(frame);
        assert_eq!(kind, ButtonKind::StopWaiting);
        assert_eq!(
            s.click(x, y, MS(10)),
            Some(Action::Click {
                id: "a".into(),
                button: kind
            })
        );
        assert_eq!(s.click(5.0, 5.0, MS(10)), None, "outside any button");
        assert_eq!(
            s.click(cx, cy, MS(20)),
            Some(Action::Dismissed { id: "a".into() })
        );
        assert_eq!(
            s.click(x, y, MS(30)),
            None,
            "a card that is leaving takes no clicks"
        );
    }

    #[test]
    fn only_four_cards_are_drawn_and_the_rest_counted() {
        let mut s = Scene::new();
        for i in 0..6 {
            s.show(waiting(&i.to_string()), MS(0));
        }
        let frame = s.frame(MS(0));
        assert_eq!(frame.placed.len(), MAX_CARDS);
        assert_eq!(s.hidden(), 2);
        let pill = frame.pill.expect("a pill");
        assert_eq!(
            pill.y + pill.h + MARGIN,
            frame.h,
            "the pill is the last thing in the window"
        );
    }

    #[test]
    fn a_still_card_asks_for_no_frames() {
        let mut s = Scene::new();
        assert_eq!(s.next_frame_in(MS(0), false), None);
        s.show(
            Card::new("a", "h", "Brave", Failed { why: "no".into() }),
            MS(0),
        );
        assert_eq!(
            s.next_frame_in(MS(100), false),
            Some(MS(16)),
            "it is entering and shaking"
        );
        assert_eq!(
            s.next_frame_in(MS(5000), false),
            None,
            "a failure just stays"
        );
        let mut w = Scene::new();
        w.show(waiting("a"), MS(0));
        assert_eq!(
            w.next_frame_in(MS(5000), false),
            Some(MS(33)),
            "the spinner turns"
        );
        assert_eq!(
            w.next_frame_in(MS(5250), true),
            Some(MS(750)),
            "reduced motion: only the clock changes"
        );
    }
}
