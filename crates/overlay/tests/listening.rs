//! `ipc::listening` tells whether an overlay listens without connecting to it. No window opens.
use ssoxy_overlay::ipc::{Listener, listening};

#[test]
fn an_overlay_is_told_by_its_endpoint_and_not_by_a_connection() {
    // One test in this file, so the environment is ours.
    let home = std::env::temp_dir().join(format!("ssoxy-overlay-listening-{}", std::process::id()));
    // SAFETY: the only test of this binary, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("SSOXY_HOME", &home) };
    assert!(!listening(), "nothing listens yet");
    {
        let mut listener = Listener::bind().expect("bind");
        let _cleanup = listener.cleanup();
        assert!(listening());
        // Asking again and again neither takes the endpoint nor lets a second overlay in.
        assert!(listening());
        assert!(Listener::bind().is_err(), "a second overlay must not bind");
        // A client that connects is no different to it.
        let accepted = std::thread::spawn(move || {
            let _ = listener.accept();
            listener
        });
        let _conn = ssoxy_overlay::ipc::connect().expect("connect");
        let _listener = accepted.join().unwrap();
        assert!(listening());
    }
    assert!(!listening(), "the overlay is gone");
}
