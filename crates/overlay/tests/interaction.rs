//! Clicks, hovers and keys on the card, through egui's input and no window. The pointer events are
//! queued on the scene and take effect on the next frame, as a window backend would send them; a click
//! is the press and the release, two frames.
use ssoxy_overlay::{Action, ButtonKind, Card, Options, Phase, Scene};
use std::time::Duration;

const MS: fn(u64) -> Duration = Duration::from_millis;
const OPTS: Options = Options {
    scale: 1.0,
    dark: true,
    reduce_motion: false,
};

fn waiting() -> Scene {
    let mut s = Scene::new();
    s.show(
        Card::new("a", "grafana.example.com", "Brave", Phase::WaitingSignIn),
        MS(0),
    );
    // Let it settle: the card has entered and egui has seen where everything is.
    s.frame(MS(1000), &OPTS);
    s.frame(MS(1016), &OPTS);
    s
}

/// Moves to `at`, presses and releases, a frame each, and returns the actions of the three frames.
fn click(s: &mut Scene, at: (f32, f32), t: u64) -> Vec<Action> {
    s.pointer_moved(Some(at));
    let mut actions = s.frame(MS(t), &OPTS).actions;
    s.pointer_button(true);
    actions.extend(s.frame(MS(t + 16), &OPTS).actions);
    s.pointer_button(false);
    actions.extend(s.frame(MS(t + 32), &OPTS).actions);
    actions
}

// The card's buttons sit under its text: with the waiting card as it is drawn at 1x, "Open sign-in
// page" is about (130, 97) and "Stop waiting" about (250, 97), and the × is at (350, 29).
const OPEN: (f32, f32) = (130.0, 97.0);
const STOP: (f32, f32) = (250.0, 97.0);
const CLOSE: (f32, f32) = (350.0, 29.0);

#[test]
fn a_click_on_a_button_is_reported_with_its_kind() {
    let mut s = waiting();
    assert_eq!(
        click(&mut s, STOP, 1100),
        [Action::Click {
            id: "a".into(),
            button: ButtonKind::StopWaiting
        }]
    );
    assert_eq!(
        click(&mut s, OPEN, 1200),
        [Action::Click {
            id: "a".into(),
            button: ButtonKind::OpenSignIn
        }]
    );
}

#[test]
fn the_close_cross_dismisses_once_and_a_leaving_card_takes_no_clicks() {
    let mut s = waiting();
    assert_eq!(
        click(&mut s, CLOSE, 1100),
        [Action::Dismissed { id: "a".into() }]
    );
    assert!(click(&mut s, STOP, 1150).is_empty(), "it is fading out");
}

#[test]
fn a_click_that_misses_does_nothing() {
    let mut s = waiting();
    assert!(click(&mut s, (200.0, 60.0), 1100).is_empty(), "on the text");
    assert!(click(&mut s, (5.0, 5.0), 1200).is_empty(), "in the margin");
}

#[test]
fn the_pointer_is_over_something_to_click_only_over_a_button() {
    let mut s = waiting();
    s.pointer_moved(Some(STOP));
    s.frame(MS(1100), &OPTS);
    assert!(s.frame(MS(1116), &OPTS).pointing);
    s.pointer_moved(Some((200.0, 60.0)));
    s.frame(MS(1132), &OPTS);
    assert!(!s.frame(MS(1148), &OPTS).pointing);
}

#[test]
fn esc_dismisses_the_front_card() {
    let mut s = waiting();
    assert_eq!(
        s.escape(MS(1100)),
        Some(Action::Dismissed { id: "a".into() })
    );
    assert_eq!(s.escape(MS(1110)), None);
}

/// ADR 0095: a click already on its way when a card appears or moves must not allow a host.
#[test]
fn allow_takes_a_press_only_once_its_card_has_stood_for_a_second() {
    const ALLOW: (f32, f32) = (92.0, 127.0);
    let card = |id| Card::new(id, "grafana.example.com", "", Phase::NotInAllow);
    let allowed = [Action::Click {
        id: "a".into(),
        button: ButtonKind::Allow,
    }];
    let mut s = Scene::new();
    s.show(card("a"), MS(0));
    s.frame(MS(0), &OPTS);
    s.frame(MS(16), &OPTS);
    assert_eq!(click(&mut s, ALLOW, 900), []);
    assert_eq!(click(&mut s, ALLOW, 1100), allowed);
    // A second card joins below: the first moves up the screen, so it waits again.
    s.show(card("b"), MS(2000));
    s.frame(MS(2000), &OPTS);
    s.frame(MS(2016), &OPTS);
    assert_eq!(click(&mut s, ALLOW, 2500), []);
    assert_eq!(click(&mut s, ALLOW, 3100), allowed);
}
