//! What an ssoxy process uses to show a card on the overlay (ADR 0057): it connects to the user's
//! overlay, starting one if none runs, sends `show` and `close`, and calls a handler with what the
//! overlay reports (`click`, `dismissed`, `gone`). A failure at any point is a `false` or an error
//! and never stops the caller: the wait goes on, and stderr has the line.
use crate::{
    Card,
    ipc::{self, Conn},
    protocol::{self, FromOverlay, MAX_CARDS_PER_CONNECTION, MAX_LINE, ToOverlay, VERSION},
};
use std::{
    io::{self, BufReader, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Set in the environment of the process a client starts, and the only way `ssoxy overlay` runs: a
/// shim named like a tool, given `overlay` as its first argument, is that tool's and no overlay.
pub const PROCESS_ENV: &str = "SSOXY_OVERLAY_PROCESS";

/// How long a client waits for an overlay it started to listen.
const START_WITHIN: Duration = Duration::from_millis(1500);

/// How long a client waits for the overlay to answer or to take a message. An overlay that does not
/// is as good as gone: the wait goes on without a card.
pub const IO_WITHIN: Duration = Duration::from_secs(2);

/// What became of a card [`Client::offer`] was given.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The overlay has it.
    Yes,
    /// Not sent, and the connection is fine: this client has [`MAX_CARDS_PER_CONNECTION`] waits on
    /// screen and none of them is over.
    Full,
    /// Not sent, and the connection is fine: the card has an id the overlay would not know again.
    BadId,
    /// The overlay is gone or did not take the message in time.
    Down,
}

pub type Handler = Arc<dyn Fn(FromOverlay) + Send + Sync>;

/// A connection to the overlay.
pub struct Client {
    writer: Mutex<Conn>,
    alive: Arc<AtomicBool>,
    /// The overlay did not take a message in time: it is there and does not answer, which is not
    /// worth another connection.
    timed_out: AtomicBool,
    /// The cards this client has on screen, oldest first, and whether each says how a wait ended.
    /// The overlay shows [`MAX_CARDS_PER_CONNECTION`] of them.
    open: Arc<Mutex<Vec<(String, bool)>>>,
}

impl Client {
    /// Connects to the overlay, starting `exe overlay` first if none listens. `handler` is called on
    /// another thread with each report. An overlay that closed on the way (it was about to exit) is
    /// tried once more.
    pub fn connect(exe: &Path, handler: Handler) -> io::Result<Self> {
        match Self::connect_once(exe, handler.clone()) {
            Ok(c) => Ok(c),
            Err(_) => Self::connect_once(exe, handler),
        }
    }

    fn connect_once(exe: &Path, handler: Handler) -> io::Result<Self> {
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
        writer.set_write_timeout(Some(IO_WITHIN))?;
        let mut reader = BufReader::new(conn);
        // The greeting is waited for a while, and the events after it for as long as it takes.
        reader.get_mut().set_read_timeout(Some(IO_WITHIN))?;
        write_line(&mut writer, &ToOverlay::Hello { v: VERSION })?;
        match protocol::read_line(&mut reader)?.map(|l| protocol::decode::<FromOverlay>(&l)) {
            Some(Ok(FromOverlay::Hello { v })) if v == VERSION => {}
            _ => return Err(io::Error::other("the overlay speaks another protocol")),
        }
        reader.get_mut().set_read_timeout(None)?;
        let alive = Arc::new(AtomicBool::new(true));
        let open: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
        let (flag, mine) = (alive.clone(), open.clone());
        std::thread::spawn(move || {
            while let Ok(Some(line)) = protocol::read_line(&mut reader) {
                if let Ok(event) = protocol::decode::<FromOverlay>(&line) {
                    // A card that left, or that the user sent away, is no longer one of the screen's.
                    if let FromOverlay::Gone { id } | FromOverlay::Dismissed { id } = &event {
                        mine.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .retain(|(open, _)| open != id);
                    }
                    handler(event);
                }
            }
            flag.store(false, Ordering::Relaxed);
        });
        Ok(Self {
            writer: Mutex::new(writer),
            alive,
            timed_out: AtomicBool::new(false),
            open,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Whether the last failure was the overlay not taking a message in time.
    pub fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Relaxed)
    }

    /// Shows `card`, or replaces the card with its id. False when the overlay did not take it, for
    /// whichever reason [`Client::offer`] tells.
    pub fn show(&self, card: &Card) -> bool {
        self.offer(card) == Shown::Yes
    }

    /// Shows `card`, or replaces the card with its id, and says why not when it could not.
    pub fn offer(&self, card: &Card) -> Shown {
        if !plain_id(&card.id) {
            return Shown::BadId;
        }
        let card = card.clone().fitted(MAX_LINE);
        let evict = {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            let is_final = card.phase.is_final();
            match open.iter().position(|(id, _)| *id == card.id) {
                Some(at) => {
                    open[at].1 = is_final;
                    None
                }
                None => {
                    let evict = if open.len() >= MAX_CARDS_PER_CONNECTION {
                        // A card that says how a wait ended makes room: the oldest of them goes.
                        let Some(old) = open.iter().position(|(_, done)| *done) else {
                            return Shown::Full;
                        };
                        Some(open.remove(old).0)
                    } else {
                        None
                    };
                    open.push((card.id.clone(), is_final));
                    evict
                }
            }
        };
        if let Some(old) = evict {
            self.send(&ToOverlay::Close { id: old });
        }
        if self.send(&ToOverlay::Show { card }) {
            Shown::Yes
        } else {
            Shown::Down
        }
    }

    pub fn close(&self, id: &str) -> bool {
        self.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(open, _)| open != id);
        self.send(&ToOverlay::Close { id: id.to_owned() })
    }

    fn send(&self, message: &ToOverlay) -> bool {
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_alive() {
            return false;
        }
        let sent = write_line(&mut w, message);
        let ok = sent.is_ok();
        if let Err(e) = &sent {
            self.timed_out.store(
                matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ),
                Ordering::Relaxed,
            );
        }
        if !ok {
            // A write that did not finish leaves half a line behind: the connection is over.
            self.alive.store(false, Ordering::Relaxed);
            w.shutdown();
        }
        ok
    }
}

/// An id the overlay hands back unchanged: short, and nothing that is cleaned away.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn write_line(w: &mut Conn, message: &ToOverlay) -> io::Result<()> {
    let mut line = protocol::encode(message);
    line.push('\n');
    w.write_all(line.as_bytes())?;
    w.flush()
}

/// On Windows, keeps this process's standard handles from the processes it starts; call it before
/// the first one. A child is given every inheritable handle, also one with null stdio, so a process
/// left running (a browser Explorer could not start) held the caller's pipes open and the caller saw
/// no end of file. `Stdio::inherit()` still works: std duplicates the handle for the child.
pub fn keep_stdio_to_ourselves() {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        for handle in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            // SAFETY: a standard handle of this process. Where there is none, the call only fails.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Starts `exe overlay`, detached: no console, no process group of ours, no stdio. It is the
/// running binary's own path, never looked up on `PATH`.
#[cfg(unix)]
pub fn spawn(exe: &Path) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    Command::new(exe)
        .arg("overlay")
        .env(PROCESS_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
}

/// Starts `exe overlay`, detached: no console and no handle of ours. It is the running binary's own
/// path, never looked up on `PATH`. Not through `Command`, which gives the child every inheritable
/// handle and can turn that off only from Rust 1.101: [`keep_stdio_to_ourselves`] can't reach a
/// handle ssoxy was given without knowing, such as the copy `cmd` keeps of a stdout it redirects.
// TODO: go back to `Command` with `inherit_handles(false)` once mise.toml pins Rust 1.101 or later:
// https://doc.rust-lang.org/std/os/windows/process/trait.CommandExt.html#tymethod.inherit_handles
#[cfg(windows)]
pub fn spawn(exe: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };
    let exe: Vec<u16> = exe.as_os_str().encode_wide().collect();
    let path: Vec<u16> = exe.iter().copied().chain([0]).collect();
    // A Windows path holds no quote, so quotes around it are all it needs.
    let quote = [u16::from(b'"')];
    let rest: Vec<u16> = " overlay\0".encode_utf16().collect();
    let mut line = [&quote[..], &exe, &quote, &rest].concat();
    // This process's environment with `PROCESS_ENV` set, sorted by name as Windows wants it:
    // `name=value\0` for each, then `\0`.
    let mut vars: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| !name.eq_ignore_ascii_case(PROCESS_ENV))
        .chain([(PROCESS_ENV.into(), "1".into())])
        .collect();
    vars.sort_by_cached_key(|(name, _)| name.to_ascii_uppercase());
    let mut env = Vec::new();
    for (name, value) in vars {
        env.extend(name.encode_wide().chain([u16::from(b'=')]));
        env.extend(value.encode_wide().chain([0]));
    }
    env.push(0);
    // SAFETY: plain data, for which all zeros is a value.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        // No standard handles, so that Windows fills in none of ours.
        dwFlags: STARTF_USESTDHANDLES,
        // SAFETY: as above.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `path` and `line` end in a NUL, `env` in two, and all of them outlive the call.
    let made = unsafe {
        CreateProcessW(
            path.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0, // inherit no handle
            DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr().cast(),
            null(),
            &startup,
            &mut process,
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handles `CreateProcessW` just gave us, closed once each.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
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
