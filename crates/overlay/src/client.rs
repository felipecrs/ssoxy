//! What an ssoxy process uses to show a card on the overlay (ADR 0057): it connects to the user's
//! overlay, starting one if none runs, sends `show` and `close`, and calls a handler with what the
//! overlay reports (`click`, `dismissed`, `gone`). A failure at any point is a `false` or an error
//! and never stops the caller: the wait goes on, and stderr has the line.
use crate::{
    Card,
    ipc::{self, Conn},
    protocol::{self, FromOverlay, ToOverlay, VERSION},
};
use std::{
    io::{self, BufReader, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Set in the environment of the process a client starts, and the only way `ssoxy overlay` runs: a
/// shim named like a tool, given `overlay` as its first argument, is that tool's and no overlay.
pub const PROCESS_ENV: &str = "SSOXY_OVERLAY_PROCESS";

/// How long a client waits for an overlay it started to listen.
const START_WITHIN: Duration = Duration::from_millis(1500);

pub type Handler = Arc<dyn Fn(FromOverlay) + Send + Sync>;

/// A connection to the overlay.
pub struct Client {
    writer: Mutex<Conn>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl Client {
    /// Connects to the overlay, starting `exe overlay` first if none listens. `handler` is called on
    /// another thread with each report.
    pub fn connect(exe: &Path, handler: Handler) -> io::Result<Self> {
        let conn = match ipc::connect() {
            Ok(c) => c,
            Err(_) => {
                spawn(exe)?;
                let started = Instant::now();
                loop {
                    match ipc::connect() {
                        Ok(c) => break c,
                        Err(e) if started.elapsed() > START_WITHIN => return Err(e),
                        Err(_) => std::thread::sleep(Duration::from_millis(25)),
                    }
                }
            }
        };
        let mut writer = conn.try_clone()?;
        let mut reader = BufReader::new(conn);
        write_line(&mut writer, &ToOverlay::Hello { v: VERSION })?;
        match protocol::read_line(&mut reader)?.map(|l| protocol::decode::<FromOverlay>(&l)) {
            Some(Ok(FromOverlay::Hello { v })) if v == VERSION => {}
            _ => return Err(io::Error::other("the overlay speaks another protocol")),
        }
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag = alive.clone();
        std::thread::spawn(move || {
            while let Ok(Some(line)) = protocol::read_line(&mut reader) {
                if let Ok(event) = protocol::decode::<FromOverlay>(&line) {
                    handler(event);
                }
            }
            flag.store(false, std::sync::atomic::Ordering::Relaxed);
        });
        Ok(Self {
            writer: Mutex::new(writer),
            alive,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Shows `card`, or replaces the card with its id.
    pub fn show(&self, card: &Card) -> bool {
        self.send(&ToOverlay::Show { card: card.clone() })
    }

    pub fn close(&self, id: &str) -> bool {
        self.send(&ToOverlay::Close { id: id.to_owned() })
    }

    fn send(&self, message: &ToOverlay) -> bool {
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let ok = write_line(&mut w, message).is_ok();
        if !ok {
            self.alive
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        ok
    }
}

fn write_line(w: &mut Conn, message: &ToOverlay) -> io::Result<()> {
    let mut line = protocol::encode(message);
    line.push('\n');
    w.write_all(line.as_bytes())?;
    w.flush()
}

/// Starts `exe overlay`, detached: no console, no process group of ours, no stdio. It is the
/// running binary's own path, never looked up on `PATH`.
pub fn spawn(exe: &Path) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg("overlay")
        .env(PROCESS_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NO_WINDOW
        cmd.creation_flags(0x0000_0008 | 0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map(|_| ())
}

impl Drop for Client {
    /// Hanging up: the overlay then drops this client's cards.
    fn drop(&mut self) {
        self.writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown();
    }
}
