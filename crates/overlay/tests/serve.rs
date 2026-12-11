//! The overlay process end to end on a surface that opens no window: clients connect over the real
//! endpoint, the scene is drawn into frames the fake keeps, scripted pointer input clicks a button, and
//! the click is reported to the client that showed the card and to no other. The overlay leaves when it
//! is idle.
use ssoxy_overlay::{
    ButtonKind, Card, Frame, Phase,
    client::Client,
    ipc::Listener,
    protocol::FromOverlay,
    serve::serve,
    window::{Env, Input, Surface, Waker},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, mpsc},
    time::{Duration, Instant},
};

/// The endpoint follows `SSOXY_HOME`, which is the process's, so the tests of this file take turns,
/// and each has a home of its own: an overlay that a failed test left running holds its own
/// endpoint, not the next test's.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("ssoxy-overlay-serve-{}-{n}", std::process::id()));
    // SAFETY: the other tests wait on `TURN`; only the threads of an overlay a failed test left
    // behind may still read the variable, and they read an endpoint of the home they had.
    unsafe { std::env::set_var("SSOXY_HOME", &home) };
    turn
}

#[derive(Default)]
struct Shared {
    /// Input to hand out, one batch per wait.
    script: VecDeque<Vec<Input>>,
    /// The size of each frame shown, the empty frame being 1 x 1.
    frames: Vec<(u32, u32)>,
    /// The window system goes away at this wait (a closed X connection).
    fail_at_wait: Option<usize>,
    waits: usize,
    /// When set, the loop runs on a clock of its own: each wait takes the time it was asked for, at
    /// once, so a test of seconds takes milliseconds.
    clock: Option<(Instant, Duration)>,
}

struct Fake(Arc<Mutex<Shared>>);

impl Surface for Fake {
    fn env(&mut self) -> Env {
        Env {
            scale: 1.0,
            dark: true,
            reduce_motion: false,
        }
    }
    fn waker(&self) -> Waker {
        Box::new(|| {})
    }
    fn now(&self) -> Instant {
        match self.0.lock().unwrap().clock {
            Some((base, passed)) => base + passed,
            None => Instant::now(),
        }
    }
    fn wait(&mut self, timeout: Duration) -> std::io::Result<Vec<Input>> {
        let virtual_time = self.0.lock().unwrap().clock.is_some();
        // A moment of real time stays, for the threads that read the sockets.
        std::thread::sleep(if virtual_time {
            Duration::from_millis(1)
        } else {
            timeout.min(Duration::from_millis(5))
        });
        let mut s = self.0.lock().unwrap();
        if let Some((_, passed)) = &mut s.clock {
            *passed += timeout;
        }
        s.waits += 1;
        if s.fail_at_wait.is_some_and(|n| s.waits >= n) {
            return Err(std::io::Error::other("the X connection closed"));
        }
        Ok(s.script.pop_front().unwrap_or_default())
    }
    fn present(&mut self, frame: &Frame) -> std::io::Result<()> {
        self.0
            .lock()
            .unwrap()
            .frames
            .push((frame.width, frame.height));
        Ok(())
    }
}

fn client(handler: impl Fn(FromOverlay) + Send + Sync + 'static) -> Client {
    // An overlay already listens, so this binary is never started.
    Client::connect(
        std::path::Path::new("ssoxy-does-not-exist"),
        Arc::new(handler),
    )
    .expect("connect")
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "waited too long for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn two_clients_share_the_overlay_and_each_gets_its_own_click() {
    let _turn = one_at_a_time();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let listener = Listener::bind().expect("bind");
    let surface = Fake(shared.clone());
    let overlay =
        std::thread::spawn(move || serve(Box::new(surface), listener, Duration::from_millis(600)));

    let (tx_a, rx_a) = mpsc::channel();
    let (tx_b, rx_b) = mpsc::channel();
    let a = client(move |e| {
        let _ = tx_a.send(e);
    });
    let b = client(move |e| {
        let _ = tx_b.send(e);
    });
    // Both clients use the id "x": the overlay keeps them apart.
    assert!(a.show(&Card::new(
        "x",
        "a.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
    assert!(b.show(&Card::new(
        "x",
        "b.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
    until("a card to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    // The cards stack, newest first or last; give them time to enter, then click where the first
    // card's "Stop waiting" is (see the interaction tests), press and release in separate waits.
    std::thread::sleep(Duration::from_millis(600));
    {
        let mut s = shared.lock().unwrap();
        s.script.push_back(vec![Input::Moved(Some((250.0, 97.0)))]);
        s.script.push_back(vec![Input::Button(true)]);
        s.script.push_back(vec![Input::Button(false)]);
    }
    let clicked = [
        rx_a.recv_timeout(Duration::from_secs(5)),
        rx_b.recv_timeout(Duration::from_millis(300)),
    ];
    // One of the two was clicked, with its own id and no other's.
    let clicks: Vec<_> = clicked.into_iter().filter_map(Result::ok).collect();
    assert_eq!(
        clicks.len(),
        1,
        "exactly one client hears the click: {clicks:?}"
    );
    assert_eq!(
        clicks[0],
        FromOverlay::Click {
            id: "x".into(),
            button: ButtonKind::StopWaiting
        }
    );

    drop((a, b));
    // No card and nobody connected: the overlay leaves, and the last frame it drew was the empty one.
    overlay.join().unwrap().unwrap();
    assert_eq!(shared.lock().unwrap().frames.last(), Some(&(1, 1)));
}

/// Starts an overlay on a surface that opens no window, which ends when it has been idle for a bit.
fn overlay() -> (
    Arc<Mutex<Shared>>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    overlay_for(Duration::from_millis(600))
}

/// The same, which stays for `idle` with nothing to show.
fn overlay_for(
    idle: Duration,
) -> (
    Arc<Mutex<Shared>>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    overlay_on(idle, Shared::default())
}

fn overlay_on(
    idle: Duration,
    shared: Shared,
) -> (
    Arc<Mutex<Shared>>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    let shared = Arc::new(Mutex::new(shared));
    let listener = Listener::bind().expect("bind");
    let surface = Fake(shared.clone());
    let join = std::thread::spawn(move || serve(Box::new(surface), listener, idle));
    (shared, join)
}

#[test]
fn a_long_lived_client_can_show_many_notices_and_its_cards_come_back_by_their_own_id() {
    let _turn = one_at_a_time();
    let (shared, overlay) = overlay();
    let (tx, rx) = mpsc::channel();
    let c = client(move |e| {
        let _ = tx.send(e);
    });
    // Twenty notices one after the other: a notice that says how something ended makes room for the
    // next, so none is refused, and the stderr fallback is only for a card that cannot be shown.
    for n in 0..20 {
        let notice = Card::new(
            &format!("notice-{n}"),
            "",
            "",
            Phase::Notice {
                title: format!("ssoxy {n}"),
                text: "A notice".into(),
            },
        );
        assert!(c.show(&notice), "notice {n}");
        // Not faster than the overlay allows a client (50 messages a second).
        std::thread::sleep(Duration::from_millis(60));
    }
    // Waits are not made room for: the ninth is refused, and the caller says so on stderr.
    for n in 0..8 {
        let wait = Card::new(
            &format!("wait-{n}"),
            "a.example.com",
            "Brave",
            Phase::WaitingSignIn,
        );
        assert!(c.show(&wait), "wait {n}");
        std::thread::sleep(Duration::from_millis(60));
    }
    assert!(!c.show(&Card::new(
        "wait-8",
        "a.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
    // The same id replaces its card.
    assert!(c.show(&Card::new(
        "wait-0",
        "a.example.com",
        "Brave",
        Phase::NoCookie {
            looked_for: "x".into()
        }
    )));
    // An id that would not come back as it went is refused.
    assert!(!c.show(&Card::new(
        &"x".repeat(65),
        "a.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
    for n in 0..8 {
        c.close(&format!("wait-{n}"));
    }
    // An id as long as ids go comes back whole, however long the host it is for.
    let long_id = format!("signin-{}", "a1".repeat(28));
    let host = "grafana-prod.monitoring.eu.corp.example.com".repeat(2);
    assert!(c.show(&Card::new(&long_id, &host, "Brave", Phase::WaitingSignIn)));
    until("the card to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    std::thread::sleep(Duration::from_millis(600));
    shared.lock().unwrap().script.push_back(vec![Input::Escape]);
    let said = rx.recv_timeout(Duration::from_secs(5)).expect("a report");
    assert_eq!(said, FromOverlay::Dismissed { id: long_id });
    drop(c);
    overlay.join().unwrap().unwrap();
}

#[test]
fn a_client_whose_overlay_does_not_answer_or_closes_does_not_hang() {
    let _turn = one_at_a_time();
    // One that takes the connection and says nothing.
    let mut listener = Listener::bind().expect("bind");
    let held = Arc::new(Mutex::new(Vec::new()));
    let keep = held.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = stop.clone();
    let server = std::thread::spawn(move || {
        while let Ok(conn) = listener.accept() {
            keep.lock().unwrap().push(conn);
            if stopped.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
        }
    });
    let started = Instant::now();
    let silent = Client::connect(
        std::path::Path::new("ssoxy-does-not-exist"),
        Arc::new(|_| {}),
    );
    assert!(silent.is_err(), "no greeting, no client");
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "it gave up in {:?}",
        started.elapsed()
    );
    assert!(!held.lock().unwrap().is_empty(), "it did connect");
    // Let the server go, so the next test can listen on the endpoint.
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _wake = ssoxy_overlay::ipc::connect();
    server.join().unwrap();
}

#[test]
fn an_overlay_whose_window_system_goes_away_ends_and_hangs_up_on_its_clients() {
    let _turn = one_at_a_time();
    let (shared, overlay) = overlay();
    let (tx, rx) = mpsc::channel();
    let c = client(move |e| {
        let _ = tx.send(e);
    });
    assert!(c.show(&Card::new(
        "a",
        "a.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
    until("the card to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    shared.lock().unwrap().fail_at_wait = Some(1);
    // It ends with an error, and does not spin.
    let ended = overlay.join().unwrap();
    assert!(ended.is_err(), "{ended:?}");
    // The client sees the connection end, and the overlay is down for it.
    until("the client to see it", || !c.is_alive());
    assert!(rx.try_recv().is_err());
    assert!(!c.show(&Card::new(
        "b",
        "b.example.com",
        "Brave",
        Phase::WaitingSignIn
    )));
}

#[test]
fn a_still_card_is_not_drawn_again_and_an_idle_overlay_draws_nothing() {
    let _turn = one_at_a_time();
    let (shared, overlay) = overlay_on(
        Duration::from_secs(600),
        Shared {
            clock: Some((Instant::now(), Duration::ZERO)),
            ..Shared::default()
        },
    );
    let c = client(|_| {});
    let passed = || shared.lock().unwrap().clock.unwrap().1;
    // A failed wait does not move after its shake: nothing changes on it.
    assert!(c.show(&Card::new(
        "f",
        "a.example.com",
        "Brave",
        Phase::Failed {
            why: "The browser has to be closed first.".into()
        }
    )));
    until("the card to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    // The card has entered and shaken: four seconds of the loop's own clock.
    until("the card to settle", || passed() >= Duration::from_secs(4));
    let (before, waits, at) = {
        let s = shared.lock().unwrap();
        (s.frames.len(), s.waits, s.clock.unwrap().1)
    };
    until("two quiet seconds", || {
        passed() >= at + Duration::from_secs(2)
    });
    let s = shared.lock().unwrap();
    assert!(s.waits > waits, "the loop kept looking");
    assert_eq!(s.frames.len(), before, "a still card is not drawn again");
    drop(s);
    // Quiet: end it by the error the window system gives.
    drop(c);
    shared.lock().unwrap().fail_at_wait = Some(0);
    assert!(overlay.join().unwrap().is_err());
}

/// A client that does no counting of its own, as a hostile or a newer one would not.
struct Raw {
    to: ssoxy_overlay::ipc::Conn,
    from: std::io::BufReader<ssoxy_overlay::ipc::Conn>,
}

impl Raw {
    fn connect() -> Self {
        use std::io::Write;
        let mut conn = ssoxy_overlay::ipc::connect().expect("connect");
        // A report that does not come fails the test, and does not hang it.
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut to = conn.try_clone().unwrap();
        let mut from = std::io::BufReader::new(conn);
        let hello = ssoxy_overlay::protocol::ToOverlay::Hello {
            v: ssoxy_overlay::protocol::VERSION,
        };
        writeln!(to, "{}", ssoxy_overlay::protocol::encode(&hello)).unwrap();
        let line = ssoxy_overlay::protocol::read_line(&mut from)
            .unwrap()
            .unwrap();
        assert!(matches!(
            ssoxy_overlay::protocol::decode::<FromOverlay>(&line),
            Ok(FromOverlay::Hello { .. })
        ));
        Self { to, from }
    }

    fn show(&mut self, id: &str) {
        use std::io::Write;
        let card = Card::new(id, "a.example.com", "Brave", Phase::WaitingSignIn);
        let message = ssoxy_overlay::protocol::ToOverlay::Show { card };
        writeln!(self.to, "{}", ssoxy_overlay::protocol::encode(&message)).unwrap();
        // Not faster than the overlay allows a client (50 messages a second).
        std::thread::sleep(Duration::from_millis(60));
    }

    /// The next report, or `None` when none comes within a second.
    fn heard_within_a_second(&mut self) -> Option<FromOverlay> {
        self.from
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let line = ssoxy_overlay::protocol::read_line(&mut self.from).ok()??;
        self.from
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Some(ssoxy_overlay::protocol::decode(&line).unwrap())
    }

    fn heard(&mut self) -> FromOverlay {
        let line = ssoxy_overlay::protocol::read_line(&mut self.from)
            .expect("a report within five seconds")
            .expect("a report");
        ssoxy_overlay::protocol::decode(&line).unwrap()
    }
}

#[test]
fn a_card_the_user_sends_away_frees_its_place_on_the_overlay_itself() {
    let _turn = one_at_a_time();
    let (shared, overlay) = overlay();
    let mut raw = Raw::connect();
    for n in 0..8 {
        raw.show(&format!("w{n}"));
    }
    // Over its share, the overlay does not show the ninth, and says nothing.
    raw.show("w8");
    until("the cards to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    std::thread::sleep(Duration::from_millis(600));
    // Esc sends the front card away: the overlay reports it and the place is free, with no Close
    // from the client (which is what a client that counts for itself would have sent).
    shared.lock().unwrap().script.push_back(vec![Input::Escape]);
    let FromOverlay::Dismissed { id: first } = raw.heard() else {
        panic!("a dismissal")
    };
    assert_ne!(first, "w8", "the refused card was never on screen");
    raw.show("w8");
    // Everything on screen goes one by one: w8 is among them, so it was shown.
    let mut gone = vec![first];
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(300));
        shared.lock().unwrap().script.push_back(vec![Input::Escape]);
        let FromOverlay::Dismissed { id } = raw.heard() else {
            panic!("a dismissal")
        };
        gone.push(id);
    }
    assert!(gone.contains(&"w8".to_owned()), "w8 never showed: {gone:?}");
    drop(raw);
    overlay.join().unwrap().unwrap();
}

#[test]
fn an_overlay_with_nothing_to_show_and_nobody_connected_exits_when_the_idle_time_has_passed() {
    let _turn = one_at_a_time();
    // On the real clock, so that a client can connect before the idle time is up.
    let (shared, overlay) = overlay_for(Duration::from_secs(10));
    let c = client(|_| {});
    assert!(c.show(&Card::new(
        "d",
        "a.example.com",
        "Brave",
        Phase::Done {
            note: "Cookies found.".into()
        }
    )));
    until("the card to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    // From here the loop runs on a clock of its own, which the waits move at once. The card leaves
    // by itself, the client hangs up, and ten seconds of quiet pass in a moment.
    shared.lock().unwrap().clock = Some((Instant::now(), Duration::ZERO));
    std::thread::sleep(Duration::from_millis(200));
    drop(c);
    let started = Instant::now();
    overlay.join().unwrap().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "it left on the idle time, not on the real clock"
    );
    assert!(shared.lock().unwrap().clock.unwrap().1 >= Duration::from_secs(10));
}

#[test]
fn the_overlay_itself_shows_a_client_no_more_than_eight_cards() {
    let _turn = one_at_a_time();
    let (shared, overlay) = overlay();
    let mut raw = Raw::connect();
    // A client that does no counting of its own: nine waits, none of them over.
    for n in 0..9 {
        raw.show(&format!("w{n}"));
    }
    until("the cards to be drawn", || {
        shared.lock().unwrap().frames.iter().any(|f| f.0 > 1)
    });
    std::thread::sleep(Duration::from_millis(600));
    // Esc sends one card away at a time: eight are on screen, and the ninth was never.
    let mut gone = Vec::new();
    for _ in 0..9 {
        shared.lock().unwrap().script.push_back(vec![Input::Escape]);
        match raw.heard_within_a_second() {
            Some(FromOverlay::Dismissed { id }) => gone.push(id),
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    assert_eq!(gone.len(), 8, "{gone:?}");
    assert!(!gone.contains(&"w8".to_owned()), "{gone:?}");
    drop(raw);
    overlay.join().unwrap().unwrap();
}
