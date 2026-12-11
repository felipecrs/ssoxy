//! Where things go, in logical pixels, for both the drawing and the clicks: a click lands on what
//! was drawn because the same numbers say where each was.
use crate::{
    ButtonKind, Card,
    model::Phase,
    text::{Fonts, Weight},
};
use std::time::Duration;

/// Room around a card for its shadow.
pub const MARGIN: f32 = 10.0;
pub const CARD_W: f32 = 360.0;
/// The window is as wide as a card and its margins.
pub const WINDOW_W: f32 = CARD_W + 2.0 * MARGIN;
/// Between two cards.
pub const GAP: f32 = 6.0;
pub const PAD: f32 = 14.0;
pub const ICON: f32 = 28.0;
pub const TEXT_X: f32 = PAD + ICON + 12.0;
pub const TITLE_PX: f32 = 13.0;
pub const DETAIL_PX: f32 = 12.0;
pub const LINE: f32 = 16.0;
pub const BUTTON_H: f32 = 26.0;
pub const BUTTON_PX: f32 = 12.0;
/// The most cards drawn at once; the rest are counted on a pill.
pub const MAX_CARDS: usize = 4;
pub const PILL_H: f32 = 26.0;
/// The most lines of title and of detail.
pub const TITLE_LINES: usize = 2;
pub const DETAIL_LINES: usize = 3;
pub const TITLE_LINE: f32 = 18.0;
/// Room for the close button, at the card's right edge.
const CLOSE_W: f32 = 20.0;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// One card's measurements, relative to the card's own top left corner.
#[derive(Clone, Debug)]
pub struct CardLayout {
    pub height: f32,
    pub title: Vec<String>,
    pub detail: Vec<String>,
    pub buttons: Vec<(ButtonKind, Rect)>,
    pub close: Rect,
    /// The icon's center.
    pub icon: (f32, f32),
}

pub fn card_layout(fonts: &Fonts, card: &Card, waited: Duration) -> CardLayout {
    let text_w = CARD_W - TEXT_X - PAD - CLOSE_W;
    let title = fonts.wrap(
        Weight::Semibold,
        &card.title(),
        TITLE_PX,
        text_w,
        TITLE_LINES,
    );
    let detail = fonts.wrap(
        Weight::Regular,
        &card.detail(waited),
        DETAIL_PX,
        text_w,
        DETAIL_LINES,
    );
    let mut y = PAD + title.len() as f32 * TITLE_LINE + 2.0 + detail.len() as f32 * LINE;
    let mut buttons = Vec::new();
    if !card.buttons.is_empty() {
        y += 10.0;
        let mut x = TEXT_X;
        for kind in &card.buttons {
            let w = fonts.width(Weight::Semibold, kind.label(), BUTTON_PX) + 24.0;
            buttons.push((
                *kind,
                Rect {
                    x,
                    y,
                    w,
                    h: BUTTON_H,
                },
            ));
            x += w + 8.0;
        }
        y += BUTTON_H;
    }
    let height = (y + PAD).max(2.0 * PAD + ICON);
    CardLayout {
        height,
        title,
        detail,
        buttons,
        close: Rect {
            x: CARD_W - PAD - CLOSE_W + 4.0,
            y: PAD - 4.0,
            w: CLOSE_W,
            h: CLOSE_W,
        },
        icon: (PAD + ICON / 2.0, PAD + ICON / 2.0),
    }
}

/// What a phase's icon is drawn in: the extension's status colors.
pub fn tone(phase: &Phase) -> Tone {
    match phase {
        Phase::Opening | Phase::WaitingSignIn | Phase::AllowInExtension => Tone::Accent,
        Phase::NoCookie { .. } | Phase::NeedsYou { .. } | Phase::TimedOut => Tone::Warn,
        Phase::Done { .. } => Tone::Ok,
        Phase::Failed { .. } => Tone::Bad,
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Warn,
    Ok,
    Bad,
}
