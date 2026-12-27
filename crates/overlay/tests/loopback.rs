//! The endpoint, the protocol and the client, end to end in one process: a listener standing in for
//! the overlay, a client showing a card, a click coming back. No window opens.
use ssoxy_overlay::{
    ButtonKind, Card, Phase,
    client::Client,
    ipc::Listener,
    protocol::{self, FromOverlay, ToOverlay, VERSION},
};
use std::{
    io::{BufReader, Write},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[test]
fn a_card_goes_over_and_a_click_comes_back() {
    // One test in this file, so the environment is ours.
    let home = std::env::temp_dir().join(format!("ssoxy-overlay-loopback-{}", std::process::id()));
    // SAFETY: the only test of this binary, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("SSOXY_HOME", &home) };
    let mut listener = Listener::bind().expect("bind");

    let server = std::thread::spawn(move || {
        let mut conn = listener.accept().expect("accept");
        // A hang-up that never shows fails the test instead of hanging it.
        conn.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut out = conn.try_clone().unwrap();
        let mut input = BufReader::new(conn);
        let hello = protocol::read_line(&mut input).unwrap().unwrap();
        assert!(matches!(
            protocol::decode::<ToOverlay>(&hello),
            Ok(ToOverlay::Hello { v: VERSION })
        ));
        writeln!(
            out,
            "{}",
            protocol::encode(&FromOverlay::Hello { v: VERSION })
        )
        .unwrap();
        let show = protocol::read_line(&mut input).unwrap().unwrap();
        let Ok(ToOverlay::Show { card }) = protocol::decode::<ToOverlay>(&show) else {
            panic!("not a show: {show}")
        };
        writeln!(
            out,
            "{}",
            protocol::encode(&FromOverlay::Click {
                id: card.id,
                button: ButtonKind::OpenSignIn
            })
        )
        .unwrap();
        // Held until the client hangs up.
        assert!(
            matches!(protocol::read_line(&mut input), Ok(None)),
            "no hang-up"
        );
    });

    let (tx, rx) = mpsc::channel();
    // The handler runs on the reading thread and is held until the client is gone, so the next read
    // starts after the hang-up: the order that left a read on a Windows pipe waiting for ever.
    let (gone, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let handler = Arc::new(move |event| {
        let _ = tx.send(event);
        let _ = wait.lock().unwrap().recv();
    });
    // The overlay is already listening, so this binary is never started.
    let client =
        Client::connect(std::path::Path::new("ssoxy-does-not-exist"), handler).expect("connect");
    let card = Card::new("sign-in", "example.com", "Brave", Phase::WaitingSignIn);
    assert!(client.show(&card));
    let FromOverlay::Click { id, button } =
        rx.recv_timeout(Duration::from_secs(5)).expect("a click")
    else {
        panic!("not a click")
    };
    assert_eq!((id.as_str(), button), ("sign-in", ButtonKind::OpenSignIn));
    // Checked here: on Unix it connects to the listener to see whether it is alive.
    assert!(Listener::bind().is_err(), "a second overlay must not bind");
    drop(client);
    drop(gone);
    server.join().unwrap();
}
