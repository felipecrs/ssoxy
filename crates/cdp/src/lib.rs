//! A minimal DevTools protocol (CDP) client: JSON commands to a browser that ssoxy starts, over a
//! private pipe, or to a running browser, over the WebSocket it opens for approved clients.
//!
//! [`browser`] adds the pieces both CDP methods share around the raw client: finding the
//! executable and user data directory, the running endpoint, and the enterprise policy check.
mod browser;
pub use browser::*;
#[cfg(feature = "mux")]
pub mod mux;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Why a session ended without an answer. Checked with `downcast_ref` to pick the message.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// The browser printed that an enterprise policy disallows remote debugging.
    PolicyBlocked,
    /// The browser closed the connection or exited.
    Closed,
    TimedOut,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Stop::PolicyBlocked => "remote debugging is disallowed by policy",
            Stop::Closed => "the browser closed the DevTools connection",
            Stop::TimedOut => "the browser did not answer in time",
        })
    }
}

impl std::error::Error for Stop {}

enum Event {
    Message(String),
    PolicyBlocked,
    Closed,
}

enum Transport {
    /// Browser started with `--remote-debugging-pipe`: NUL-terminated JSON both ways.
    Pipe {
        tx: std::io::PipeWriter,
        rx: mpsc::Receiver<Event>,
    },
    Ws(Box<tungstenite::WebSocket<TcpStream>>),
}

pub struct Session {
    t: Transport,
    next_id: u64,
}

impl Session {
    /// Connects to a running browser's DevTools WebSocket on 127.0.0.1. In approval mode the
    /// browser holds the handshake until the user answers its dialog, so `approval` bounds it.
    pub fn connect(port: u16, path: &str, approval: Duration) -> Result<Session, ConnectError> {
        let stream =
            TcpStream::connect(("127.0.0.1", port)).map_err(|_| ConnectError::NotListening)?;
        stream
            .set_read_timeout(Some(approval))
            .map_err(|e| ConnectError::Refused(e.to_string()))?;
        let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream)
            .map_err(|e| ConnectError::Refused(e.to_string()))?;
        Ok(Session {
            t: Transport::Ws(Box::new(ws)),
            next_id: 0,
        })
    }

    /// Sends one command and waits for its reply, skipping events and other replies.
    pub fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.call_to(None, method, params, timeout)
    }

    /// [`Session::call`] to the target attached as `session` (`Target.attachToTarget` with
    /// `flatten`).
    pub fn call_in(
        &mut self,
        session: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.call_to(Some(session), method, params, timeout)
    }

    fn call_to(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let msg = msg.to_string();
        match &mut self.t {
            Transport::Pipe { tx, .. } => {
                tx.write_all(msg.as_bytes())
                    .and_then(|_| tx.write_all(b"\0"))
                    .map_err(|_| Stop::Closed)?;
            }
            Transport::Ws(ws) => ws.send(msg.into()).map_err(|_| Stop::Closed)?,
        }
        let deadline = Instant::now() + timeout;
        loop {
            let mut reply: Value = serde_json::from_str(&self.recv(deadline)?)
                .context("parsing a DevTools protocol message")?;
            if reply["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(err) = reply.get("error") {
                bail!(
                    "{method} failed: {}",
                    err["message"].as_str().unwrap_or("unknown error")
                );
            }
            return Ok(reply["result"].take());
        }
    }

    fn recv(&mut self, deadline: Instant) -> Result<String> {
        let left = deadline.saturating_duration_since(Instant::now());
        match &mut self.t {
            Transport::Pipe { rx, .. } => match rx.recv_timeout(left) {
                Ok(Event::Message(m)) => Ok(m),
                Ok(Event::PolicyBlocked) => Err(Stop::PolicyBlocked.into()),
                Ok(Event::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(Stop::Closed.into())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => Err(Stop::TimedOut.into()),
            },
            Transport::Ws(ws) => loop {
                // A zero timeout would mean "block forever" to the OS.
                let left = deadline.saturating_duration_since(Instant::now());
                ws.get_mut()
                    .set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
                match ws.read() {
                    Ok(tungstenite::Message::Text(t)) => return Ok(t.to_string()),
                    Ok(tungstenite::Message::Close(_)) => return Err(Stop::Closed.into()),
                    Ok(_) => continue, // ping/pong/binary: tungstenite answers pings itself
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Err(Stop::TimedOut.into());
                    }
                    Err(_) => return Err(Stop::Closed.into()),
                }
            },
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Ends the approved connection, which also removes the browser's "being controlled" bar.
        if let Transport::Ws(ws) = &mut self.t {
            let _ = ws.close(None);
            let _ = ws.flush();
        }
    }
}

#[derive(Debug)]
pub enum ConnectError {
    /// Nothing listens on the port: the browser is closed or remote debugging is off.
    NotListening,
    /// Something listens but did not complete the WebSocket handshake (denied or unanswered).
    Refused(String),
}

/// Forwards each NUL-terminated message from the browser's pipe, then `Closed` once it ends. A
/// message the browser cut off by exiting has no NUL, and counts as the pipe closing.
fn read_messages(mut r: impl BufRead, tx: &mpsc::Sender<Event>) {
    let mut msg = Vec::new();
    while r.read_until(0, &mut msg).is_ok_and(|n| n > 0) {
        if msg.pop() != Some(0) {
            break;
        }
        let text = String::from_utf8_lossy(&msg).into_owned();
        if tx.send(Event::Message(text)).is_err() {
            return;
        }
        msg.clear();
    }
    let _ = tx.send(Event::Closed);
}

/// A browser process that ssoxy started with `--remote-debugging-pipe`. Killed on drop unless
/// [`Browser::close`] ended it first.
pub struct Browser {
    child: Child,
    pub session: Session,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Browser {
    /// Starts `exe` on `dir` with the DevTools pipe as its only debugging channel: no port, so no
    /// other local process can connect.
    pub fn launch(exe: &Path, dir: &Path, extra: &[&str]) -> Result<Browser> {
        let (tx, rx) = mpsc::channel();
        let blocked = tx.clone();
        let started = start(exe, dir, extra, move || {
            let _ = blocked.send(Event::PolicyBlocked);
        })?;
        let from = started.from;
        std::thread::spawn(move || read_messages(BufReader::new(from), &tx));
        Ok(Browser {
            child: started.child,
            session: Session {
                t: Transport::Pipe { tx: started.to, rx },
                next_id: 0,
            },
            stderr: started.stderr,
        })
    }

    /// The browser's last stderr lines, for error messages. Holds no cookie values.
    pub fn stderr_tail(&self) -> String {
        let b = self.stderr.lock().unwrap_or_else(|p| p.into_inner());
        let lines: Vec<&str> = b.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(5)..].join("\n")
    }

    /// Asks the browser to quit, so it saves its profile, and waits for it.
    pub fn close(&mut self) {
        let _ = self
            .session
            .call("Browser.close", json!({}), Duration::from_secs(5));
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A browser ssoxy started, and ssoxy's ends of its DevTools pipe.
pub(crate) struct Started {
    pub child: Child,
    /// Commands to the browser.
    pub to: std::io::PipeWriter,
    /// Its replies.
    pub from: std::io::PipeReader,
    /// The start of what it printed on stderr, for error messages. Holds no cookie values.
    pub stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

/// Held from marking the pipe's handles inheritable to closing ssoxy's copies, so no other
/// launch in this process spawns a browser in between and inherits them: a browser holding
/// another's pipe end never sees that pipe close.
static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Starts `exe` on the profile `dir` with the DevTools pipe as its only debugging channel: no
/// port, so no other local process can reach a browser that may hold the user's sessions.
/// `blocked` runs when the browser prints that a policy disallows remote debugging, which leaves
/// the pipe silent.
pub(crate) fn start(
    exe: &Path,
    dir: &Path,
    extra: &[&str],
    blocked: impl Fn() + Send + 'static,
) -> Result<Started> {
    let (child_in, to) = std::io::pipe()?; // commands to the browser
    let (from, child_out) = std::io::pipe()?; // replies from it
    let mut cmd = Command::new(exe);
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .args([
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            UPDATER_OFF,
        ])
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = {
        let _one = SPAWN.lock().unwrap_or_else(|p| p.into_inner());
        pass_pipes(&mut cmd, &child_in, &child_out)?;
        let child = cmd
            .spawn()
            .with_context(|| format!("starting {}", exe.display()))?;
        // The browser holds its own copies now; ours must go so its exit reads as end of file.
        drop((child_in, child_out));
        child
    };
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let (buf, err) = (stderr.clone(), child.stderr.take());
    std::thread::spawn(move || {
        let Some(err) = err else { return };
        let mut r = BufReader::new(err);
        let mut line = Vec::new();
        // Keep draining even past the cap, so the browser never blocks on a full stderr.
        while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            // Printed by Chromium when the RemoteDebuggingAllowed policy is false
            // (chrome/browser/browser_process_impl.cc).
            if text.contains("remote debugging is disallowed by the system admin") {
                blocked();
            }
            let mut b = buf.lock().unwrap_or_else(|p| p.into_inner());
            if b.len() < 16 * 1024 {
                b.push_str(&text);
            }
            line.clear();
        }
    });
    Ok(Started {
        child,
        to,
        from,
        stderr,
    })
}

/// Gives the browser `child_in` as fd 3 and `child_out` as fd 4, where `--remote-debugging-pipe`
/// expects them (components/devtools/devtools_pipe/devtools_pipe.h).
#[cfg(unix)]
pub(crate) fn pass_pipes(
    cmd: &mut Command,
    child_in: &std::io::PipeReader,
    child_out: &std::io::PipeWriter,
) -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let (r, w) = (child_in.as_raw_fd(), child_out.as_raw_fd());
    // SAFETY: between fork and exec this calls only fcntl and dup2, which are async-signal-safe,
    // on descriptors the parent keeps open until spawn returns.
    unsafe {
        cmd.pre_exec(move || {
            // Copy both above 4 first, so moving one into place cannot overwrite the other.
            let r = libc::fcntl(r, libc::F_DUPFD_CLOEXEC, 10);
            let w = libc::fcntl(w, libc::F_DUPFD_CLOEXEC, 10);
            if r < 0 || w < 0 || libc::dup2(r, 3) < 0 || libc::dup2(w, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// Windows has no fd 3 and 4 to inherit, so the browser takes the pipe handle values in
/// `--remote-debugging-io-pipes=<read>,<write>` (content/browser/devtools/devtools_agent_host_impl.cc).
#[cfg(windows)]
pub(crate) fn pass_pipes(
    cmd: &mut Command,
    child_in: &std::io::PipeReader,
    child_out: &std::io::PipeWriter,
) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let (r, w) = (child_in.as_raw_handle(), child_out.as_raw_handle());
    for h in [r, w] {
        // SAFETY: `h` is a valid pipe handle that the caller owns for the whole call.
        if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error()).context("sharing the DevTools pipe");
        }
    }
    cmd.arg(format!(
        "--remote-debugging-io-pipes={},{}",
        r as usize, w as usize
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_cut_off_by_the_browser_exiting_closes_the_pipe() {
        let (tx, rx) = mpsc::channel();
        read_messages(&b"{\"id\":1}\0{\"id\":2"[..], &tx);
        let got: Vec<String> = rx
            .try_iter()
            .map(|e| match e {
                Event::Message(m) => m,
                Event::Closed => "closed".into(),
                Event::PolicyBlocked => "policy".into(),
            })
            .collect();
        assert_eq!(got, ["{\"id\":1}", "closed"]);
    }
}
