//! Renders the cards into pixel buffers and compares them with the images in `tests/golden/`. No
//! window opens: a [`Scene`] draws into pixels with egui and its software rasterizer. When a drawing changes on purpose, regenerate the
//! images and look at them:
//!
//! ```sh
//! SSOXY_WRITE_OVERLAY=1 cargo test -p ssoxy-overlay --test golden
//! ```
use ssoxy_overlay::{ButtonKind, Card, Options, Phase, Scene};
use std::{path::PathBuf, time::Duration};
use tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// The scene at `at`, as an image.
fn render(scene: &mut Scene, at: Duration, opts: &Options) -> Pixmap {
    let f = scene.frame(at, opts);
    let bytes: Vec<u8> = f.pixels.iter().flatten().copied().collect();
    Pixmap::from_vec(bytes, IntSize::from_wh(f.width, f.height).unwrap()).unwrap()
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.png"))
}

/// The most a channel may differ: the same drawing on another CPU can round a pixel differently.
const TOLERANCE: i32 = 3;

fn matches_golden(name: &str, got: &Pixmap) {
    let path = golden_path(name);
    if std::env::var_os("SSOXY_WRITE_OVERLAY").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        got.save_png(&path).unwrap();
        return;
    }
    let want = Pixmap::load_png(&path).unwrap_or_else(|e| {
        panic!("{}: {e}. Regenerate with SSOXY_WRITE_OVERLAY=1 cargo test -p ssoxy-overlay --test golden", path.display())
    });
    assert_eq!(
        (got.width(), got.height()),
        (want.width(), want.height()),
        "{name}: size"
    );
    let worst = got
        .data()
        .iter()
        .zip(want.data())
        .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
        .max()
        .unwrap_or(0);
    assert!(
        worst <= TOLERANCE,
        "{name}: a pixel differs by {worst} from {}. If the change is meant, regenerate with SSOXY_WRITE_OVERLAY=1.",
        path.display()
    );
}

fn card(id: &str, phase: Phase) -> Card {
    Card::new(id, "grafana.example.com", "Brave", phase)
}

fn no_cookie() -> Phase {
    Phase::NoCookie {
        looked_for: "the cookies of grafana.example.com in Brave".into(),
    }
}

/// A scene with `cards` shown at 0, drawn at `at`.
fn drawn(cards: Vec<Card>, at: Duration, opts: Options) -> Pixmap {
    let mut scene = Scene::new();
    for c in cards {
        scene.show(c, MS(0));
    }
    render(&mut scene, at, &opts)
}

const DARK: Options = Options {
    scale: 1.0,
    dark: true,
    reduce_motion: false,
};
const LIGHT: Options = Options {
    scale: 1.0,
    dark: false,
    reduce_motion: false,
};

fn waited(mut c: Card, secs: u64) -> Card {
    c.waited_ms = secs * 1000;
    c
}

/// Frames side by side, `per_row` to a row, for an animation in one image.
fn strip(frames: &[Pixmap], per_row: usize) -> Pixmap {
    let (w, h) = (frames[0].width(), frames[0].height());
    let rows = frames.len().div_ceil(per_row) as u32;
    let mut out = Pixmap::new(w * per_row as u32, h * rows).unwrap();
    for (i, f) in frames.iter().enumerate() {
        let (x, y) = ((i % per_row) as u32 * w, (i / per_row) as u32 * h);
        out.draw_pixmap(
            x as i32,
            y as i32,
            f.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
    out
}

#[test]
fn each_state_dark() {
    let states = [
        ("opening", Phase::Opening),
        ("waiting", Phase::WaitingSignIn),
        ("no_cookie", no_cookie()),
        (
            "needs_you",
            Phase::NeedsYou {
                reason: "A captcha is in the way. Solve it in the page.".into(),
            },
        ),
        ("allow_in_extension", Phase::AllowInExtension),
        ("not_in_allow", Phase::NotInAllow),
        (
            "done",
            Phase::Done {
                note: "Cookies found. Carrying on.".into(),
            },
        ),
        (
            "failed",
            Phase::Failed {
                why: "The browser has to be closed first: quit Brave and try again.".into(),
            },
        ),
        ("timed_out", Phase::TimedOut),
        ("renewing", Phase::Renewing),
        (
            "notice",
            Phase::Notice {
                title: "Allowed for 10 minutes".into(),
                text: "ssoxy will read example.com without asking until then.".into(),
            },
        ),
    ];
    for (name, phase) in states {
        matches_golden(
            &format!("{name}_dark"),
            &drawn(vec![waited(card("a", phase), 45)], MS(1300), DARK),
        );
    }
}

/// The user says yes to a host, so all of it shows, however long (ADR 0095).
#[test]
fn the_host_to_allow_is_never_cut() {
    let host = format!(
        "accounts.google.com.sign-in.{}.{}.evil.example",
        "a".repeat(63),
        "b".repeat(63)
    );
    let card = Card::new("a", &host, "", Phase::NotInAllow);
    matches_golden("not_in_allow_long_dark", &drawn(vec![card], MS(1300), DARK));
    // Cards as tall as they get (the longest name, of the widest letter) don't all fit a screen:
    // the first shows whole and the others wait on the pill.
    let wide = [63, 63, 63, 61].map(|n| "w".repeat(n)).join(".");
    let three = ["a", "b", "c"].map(|id| Card::new(id, &wide, "", Phase::NotInAllow));
    let stack = drawn(three.to_vec(), MS(1300), DARK);
    assert!(stack.height() <= 672, "{}", stack.height());
    matches_golden("not_in_allow_stack_dark", &stack);
}

#[test]
fn some_states_light() {
    for (name, phase) in [
        ("waiting", Phase::WaitingSignIn),
        (
            "needs_you",
            Phase::NeedsYou {
                reason: "A consent page is in the way.".into(),
            },
        ),
        (
            "done",
            Phase::Done {
                note: "Cookies found. Carrying on.".into(),
            },
        ),
        (
            "failed",
            Phase::Failed {
                why: "No session for this site.".into(),
            },
        ),
    ] {
        matches_golden(
            &format!("{name}_light"),
            &drawn(vec![waited(card("a", phase), 45)], MS(1300), LIGHT),
        );
    }
}

#[test]
fn cards_stack_and_a_pill_counts_the_rest() {
    let three = vec![
        waited(card("a", Phase::WaitingSignIn), 100),
        Card::new("b", "git.example.org", "Chrome", Phase::AllowInExtension),
        Card::new(
            "c",
            "wiki.example.net",
            "Brave",
            Phase::NeedsYou {
                reason: "Sign in page opened.".into(),
            },
        ),
    ];
    matches_golden("stack_dark", &drawn(three, MS(1300), DARK));
    let six: Vec<Card> = (0..6)
        .map(|i| {
            Card::new(
                &i.to_string(),
                &format!("site{i}.example.com"),
                "Brave",
                Phase::WaitingSignIn,
            )
        })
        .collect();
    let scene_h = drawn(six, MS(1300), DARK);
    matches_golden("overflow_dark", &scene_h);
}

#[test]
fn a_hidpi_display_gets_a_sharp_card() {
    let at2 = Options { scale: 2.0, ..DARK };
    let one = drawn(
        vec![waited(card("a", Phase::WaitingSignIn), 45)],
        MS(1300),
        DARK,
    );
    let two = drawn(
        vec![waited(card("a", Phase::WaitingSignIn), 45)],
        MS(1300),
        at2,
    );
    assert_eq!(two.width(), one.width() * 2);
    // Text is laid out in whole device pixels, so a row may differ by one.
    assert!(two.height().abs_diff(one.height() * 2) <= 4);
    matches_golden("waiting_dark_2x", &two);
}

#[test]
fn text_from_outside_cannot_drive_the_card() {
    let hostile = Card::new(
        "x",
        "evil\u{202e}gro.example.com\u{1b}[2J",
        "Br\u{0}ave",
        Phase::Failed { why: "line one\nline two\u{7} 日本語 and a very long explanation that goes on and on and on past what any card can show in three lines of twelve pixel text, so it is cut".into() },
    );
    matches_golden("hostile_dark", &drawn(vec![hostile], MS(1300), DARK));
}

#[test]
fn reduced_motion_is_still() {
    let calm = Options {
        reduce_motion: true,
        ..DARK
    };
    let at = |ms| drawn(vec![card("a", Phase::WaitingSignIn)], MS(ms), calm);
    // The clock reads the same for the whole second; nothing else moves.
    assert_eq!(at(1100).data(), at(1700).data());
    matches_golden("waiting_dark_calm", &at(1100));
    // With motion on, the spinner turns.
    let moving = |ms| drawn(vec![card("a", Phase::WaitingSignIn)], MS(ms), DARK);
    assert_ne!(moving(1100).data(), moving(1300).data());
    // And a finished wait shows its check at once.
    let done = drawn(
        vec![card("a", Phase::Done { note: "ok".into() })],
        MS(300),
        calm,
    );
    assert!(done.data().iter().any(|b| *b != 0));
}

#[test]
fn the_animations() {
    // Success: the disc pops, the check draws itself, a ring leaves. The card was waiting first.
    let success: Vec<Pixmap> = [0, 80, 160, 260, 400, 700]
        .into_iter()
        .map(|ms| {
            let mut s = Scene::new();
            s.show(card("a", Phase::WaitingSignIn), MS(0));
            s.show(
                card(
                    "a",
                    Phase::Done {
                        note: "Cookies found. Carrying on.".into(),
                    },
                ),
                MS(1000),
            );
            render(&mut s, MS(1000 + ms), &DARK)
        })
        .collect();
    matches_golden("anim_success_dark", &strip(&success, 3));
    // Waiting: the spinner's arc breathes and turns, and the ring spreads.
    let waiting: Vec<Pixmap> = [0, 200, 400, 600, 900, 1300]
        .into_iter()
        .map(|ms| {
            drawn(
                vec![waited(card("a", Phase::WaitingSignIn), 20)],
                MS(1000 + ms),
                DARK,
            )
        })
        .collect();
    matches_golden("anim_waiting_dark", &strip(&waiting, 3));
    // Failure: the card shakes and settles.
    let failed: Vec<Pixmap> = [0, 50, 100, 150, 250, 450]
        .into_iter()
        .map(|ms| {
            let mut s = Scene::new();
            s.show(card("a", Phase::WaitingSignIn), MS(0));
            s.show(
                card(
                    "a",
                    Phase::Failed {
                        why: "The browser has to be closed first.".into(),
                    },
                ),
                MS(1000),
            );
            render(&mut s, MS(1000 + ms), &DARK)
        })
        .collect();
    matches_golden("anim_failed_dark", &strip(&failed, 3));
    // Entering and leaving: slide and fade.
    let enter: Vec<Pixmap> = [0, 60, 120, 220]
        .into_iter()
        .map(|ms| drawn(vec![card("a", Phase::Opening)], MS(ms), DARK))
        .collect();
    matches_golden("anim_enter_dark", &strip(&enter, 2));
}

#[test]
fn outside_the_card_is_transparent() {
    // The corners of the window, beyond the shadow, hold nothing: a window backend shows the desktop.
    let pm = drawn(vec![card("a", Phase::Opening)], MS(1300), DARK);
    let px = |x: u32, y: u32| pm.pixel(x, y).unwrap().alpha();
    assert_eq!(px(0, 0), 0);
    assert_eq!(px(pm.width() - 1, 0), 0);
    assert_eq!(px(0, pm.height() - 1), 0);
    assert!(
        px(pm.width() / 2, pm.height() / 2) > 200,
        "the card itself is opaque"
    );
}

#[test]
fn buttons_are_the_fixed_ones() {
    let c = card("a", Phase::WaitingSignIn);
    assert_eq!(c.buttons, [ButtonKind::OpenSignIn, ButtonKind::StopWaiting]);
}
