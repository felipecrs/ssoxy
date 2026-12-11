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
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Shared {
    /// Input to hand out, one batch per wait.
    script: VecDeque<Vec<Input>>,
    /// The size of each frame shown, the empty frame being 1 x 1.
    frames: Vec<(u32, u32)>,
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
    fn wait(&mut self, timeout: Duration) -> Vec<Input> {
        std::thread::sleep(timeout.min(Duration::from_millis(5)));
        self.0
            .lock()
            .unwrap()
            .script
            .pop_front()
            .unwrap_or_default()
    }
    fn present(&mut self, frame: &Frame) {
        self.0
            .lock()
            .unwrap()
            .frames
            .push((frame.width, frame.height));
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
    let home = std::env::temp_dir().join(format!("ssoxy-overlay-serve-{}", std::process::id()));
    // SAFETY: the only test of this binary, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("SSOXY_HOME", &home) };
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
