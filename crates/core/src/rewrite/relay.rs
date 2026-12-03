//! The command's stdout and stderr reach ssoxy's through a [`Rewrite`]. A stream that goes to a
//! pipe or a file gets a pipe; on Linux and macOS, one that goes to a terminal gets a pseudo-terminal,
//! so the command still sees a terminal (colours, progress bars, its width). A Windows console stays
//! the command's own: there a pseudo-console takes the keyboard's Ctrl-C from the shell, which
//! ADR 0016 weighs. With `--mcp`, the host's messages reach the command through
//! [`Rewrite::to_server`].
use super::{FORWARD, Rewrite, Stream};
use crate::config::RunArgs;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

/// How long the start of a URL at the end of what the command wrote waits for the rest before it
/// goes out as it is, so that a prompt ending there still shows.
const HOLD: Duration = Duration::from_millis(20);
/// Once the command has exited, how long its output may pause before ssoxy stops reading: a
/// process it left running may hold the pipe open, and ssoxy must not wait for that one.
const QUIET: Duration = Duration::from_millis(100);
/// Once the command has exited, the longest ssoxy goes on reading what such a process writes.
const DRAIN: Duration = Duration::from_millis(500);

/// The copies from the command's output to ssoxy's, until [`Relay::finish`].
pub(crate) struct Relay {
    exited: watch::Sender<bool>,
    copies: JoinSet<()>,
}

impl Relay {
    /// The command exited: copy what it wrote before, and what what it left running writes until
    /// that pauses, then stop.
    pub(crate) async fn finish(mut self) {
        self.exited.send_replace(true);
        let all = async { while self.copies.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(DRAIN, all).await;
    }
}

/// Where one of the command's output streams goes.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// ssoxy's own, untouched.
    Inherit,
    Pipe,
    #[cfg(unix)]
    Pty,
}

impl Way {
    fn of(terminal: bool) -> Self {
        match terminal {
            false => Self::Pipe,
            #[cfg(unix)]
            true => Self::Pty,
            #[cfg(windows)]
            true => Self::Inherit,
        }
    }
}

/// Sets up `cmd`'s stdio for the relay and starts it. Call before the spawn, and drop `cmd` right
/// after it: its copies of the pipes would keep the relay from seeing the command close them. A
/// stream ssoxy can't set up goes to the command unrewritten, with a note on stderr.
pub(crate) fn relay(args: &RunArgs, local: &str, cmd: &mut tokio::process::Command) -> Relay {
    let mut relay = Relay {
        exited: watch::Sender::new(false),
        copies: JoinSet::new(),
    };
    // The `mcp` bridge reaches the remote server with the site's own Host and Origin, so what it
    // answers names the site already.
    if args.bridge {
        return relay;
    }
    let rewrite = Arc::new(Rewrite::new(local, &args.target));
    let out = Way::of(std::io::stdout().is_terminal());
    let err = Way::of(std::io::stderr().is_terminal());
    // `2>&1`: one pipe for both keeps their lines in the order the command wrote them.
    let shared = out != Way::Inherit && out == err && same_target();
    if out != Way::Inherit {
        match open(out, Fd::Out) {
            Ok(Opened { from, to, resize }) => {
                if shared {
                    match to.try_clone() {
                        Ok(again) => {
                            cmd.stderr(again);
                        }
                        Err(e) => untouched("stderr", &e),
                    }
                }
                cmd.stdout(to);
                relay.copy(from, tokio::io::stdout(), &rewrite, resize);
            }
            Err(e) => untouched("stdout", &e),
        }
    }
    if err != Way::Inherit && !shared {
        match open(err, Fd::Err) {
            Ok(Opened { from, to, resize }) => {
                cmd.stderr(to);
                relay.copy(from, tokio::io::stderr(), &rewrite, resize);
            }
            Err(e) => untouched("stderr", &e),
        }
    }
    if args.mcp {
        // Back to the address the command was given: {url}'s, or {proxy}'s site name.
        let mut uses_url = args.command.iter().chain(args.env.iter().map(|(_, v)| v));
        let back = match uses_url.any(|s| s.contains(crate::run::URL)) {
            true => local.to_owned(),
            false => FORWARD.to_owned(),
        };
        match std::io::pipe() {
            Ok((from, to)) => {
                cmd.stdin(from);
                let site = args.target.clone();
                std::thread::spawn(move || to_server(to, &back, &site));
            }
            Err(e) => untouched("stdin", &e),
        }
    }
    relay
}

fn untouched(stream: &str, e: &std::io::Error) {
    crate::eprintln!("ssoxy: the command's {stream} goes through unchanged: {e}");
}

/// ssoxy's own stdout or stderr.
#[derive(Clone, Copy)]
enum Fd {
    Out,
    Err,
}

/// One output stream's two ends: what ssoxy reads, and what the command writes to.
struct Opened {
    from: Box<dyn Read + Send>,
    to: Out,
    /// For a pseudo-terminal, what keeps its size that of ssoxy's terminal.
    resize: Option<Resizer>,
}

#[cfg(unix)]
type Resizer = pty::Resize;
#[cfg(windows)]
type Resizer = std::convert::Infallible;

/// The command's end, which a second stream may share.
enum Out {
    Pipe(std::io::PipeWriter),
    #[cfg(unix)]
    Pty(std::os::fd::OwnedFd),
}

impl Out {
    fn try_clone(&self) -> std::io::Result<Stdio> {
        Ok(match self {
            Self::Pipe(w) => w.try_clone()?.into(),
            #[cfg(unix)]
            Self::Pty(fd) => fd.try_clone()?.into(),
        })
    }
}

impl From<Out> for Stdio {
    fn from(out: Out) -> Self {
        match out {
            Out::Pipe(w) => w.into(),
            #[cfg(unix)]
            Out::Pty(fd) => fd.into(),
        }
    }
}

fn open(way: Way, _fd: Fd) -> std::io::Result<Opened> {
    match way {
        Way::Pipe => {
            let (from, to) = std::io::pipe()?;
            Ok(Opened {
                from: Box::new(from),
                to: Out::Pipe(to),
                resize: None,
            })
        }
        #[cfg(unix)]
        Way::Pty => {
            let (from, to, resize) = pty::open(_fd)?;
            Ok(Opened {
                from: Box::new(from),
                to: Out::Pty(to),
                resize: Some(resize),
            })
        }
        Way::Inherit => unreachable!("an inherited stream is not opened"),
    }
}

impl Relay {
    /// Copies what the command writes to `from` into `to`, rewritten.
    fn copy<W>(
        &mut self,
        from: Box<dyn Read + Send>,
        to: W,
        rewrite: &Arc<Rewrite>,
        resize: Option<Resizer>,
    ) where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        #[cfg(unix)]
        if let Some(resize) = resize {
            resize.follow();
        }
        #[cfg(windows)]
        let _ = resize;
        let chunks = read(from);
        let exited = self.exited.subscribe();
        let rewrite = rewrite.clone();
        self.copies
            .spawn(async move { copy(chunks, to, &rewrite, exited).await });
    }
}

/// Reads `from` on a thread of its own, since a pipe on Windows can't be read asynchronously. The
/// thread ends at the end of the stream, or when the copy stops taking chunks; one blocked on a
/// pipe that a process the command left running holds open ends with ssoxy.
fn read(mut from: Box<dyn Read + Send>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut buf = vec![0; 64 * 1024];
        loop {
            match from.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // Linux ends a pseudo-terminal whose last writer closed it with EIO.
                Err(_) => break,
            }
        }
    });
    rx
}

async fn copy<W: AsyncWrite + Unpin>(
    mut chunks: mpsc::Receiver<Vec<u8>>,
    mut to: W,
    rewrite: &Rewrite,
    mut exited: watch::Receiver<bool>,
) {
    let mut stream = Stream::new(rewrite);
    let mut out = Vec::new();
    loop {
        let done = *exited.borrow_and_update();
        let wait = if stream.holding() { HOLD } else { QUIET };
        tokio::select! {
            chunk = chunks.recv() => match chunk {
                Some(chunk) => stream.push(&chunk, &mut out),
                None => break,
            },
            () = tokio::time::sleep(wait), if done || stream.holding() => {
                if !stream.holding() {
                    break;
                }
                stream.flush(&mut out);
            }
            Ok(()) = exited.changed(), if !done => continue,
        }
        // Whoever reads ssoxy's output stopped (`| head`). Dropping `chunks` closes the pipe, so the
        // command's next write fails as it would have without ssoxy.
        if write(&mut to, &mut out).await.is_err() {
            return;
        }
    }
    stream.flush(&mut out);
    let _ = write(&mut to, &mut out).await;
}

async fn write<W: AsyncWrite + Unpin>(to: &mut W, out: &mut Vec<u8>) -> std::io::Result<()> {
    if out.is_empty() {
        return Ok(());
    }
    to.write_all(out).await?;
    out.clear();
    to.flush().await
}

/// The host's messages to the command, a line each, through [`Rewrite::to_server`]. A thread of its
/// own: tokio reads stdin on a thread it can't stop, which would keep ssoxy from exiting until the
/// host writes again.
fn to_server(mut to: std::io::PipeWriter, local: &str, site: &url::Url) {
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if to
            .write_all(&Rewrite::to_server(&line, local, site))
            .is_err()
        {
            break;
        }
    }
    // Dropping `to` tells the command the host is done.
}

/// Whether ssoxy's stdout and stderr are the same file, pipe or terminal.
#[cfg(unix)]
fn same_target() -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    let id = |fd: std::os::fd::BorrowedFd<'_>| {
        let meta = std::fs::File::from(fd.try_clone_to_owned().ok()?).metadata();
        meta.ok().map(|m| (m.dev(), m.ino()))
    };
    let out = id(std::io::stdout().as_fd());
    out.is_some() && out == id(std::io::stderr().as_fd())
}

#[cfg(windows)]
fn same_target() -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CompareObjectHandles, HANDLE};
    let out = HANDLE(std::io::stdout().as_raw_handle());
    let err = HANDLE(std::io::stderr().as_raw_handle());
    // SAFETY: both are this process's standard handles, open for its lifetime; the call only
    // compares the kernel objects behind them.
    unsafe { CompareObjectHandles(out, err) }.as_bool()
}

#[cfg(unix)]
mod pty {
    //! A pseudo-terminal for an output stream that goes to ssoxy's terminal. Only the command's
    //! stdout and stderr are on it: its stdin, its controlling terminal and its process group stay
    //! the real terminal's, so the keyboard, Ctrl-C and job control reach it as before.
    use super::Fd;
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    /// ssoxy's own stdout or stderr, open for as long as it runs.
    fn terminal(fd: Fd) -> RawFd {
        match fd {
            Fd::Out => libc::STDOUT_FILENO,
            Fd::Err => libc::STDERR_FILENO,
        }
    }

    fn check(ret: libc::c_int) -> std::io::Result<libc::c_int> {
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(ret)
    }

    /// A new pseudo-terminal the size of ssoxy's `fd`: its master to read, its slave for the
    /// command. Output processing is off on the slave, so the command's bytes reach the real
    /// terminal as written, and the real terminal's own settings apply to them, as before.
    pub(super) fn open(fd: Fd) -> std::io::Result<(File, OwnedFd, Resize)> {
        // SAFETY: each fd is checked before it is used and owned right away; ptsname's buffer is
        // read before anything else in ssoxy could call it again (nothing else does), and the
        // termios is read only once tcgetattr filled it.
        unsafe {
            let master =
                OwnedFd::from_raw_fd(check(libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY))?);
            let m = master.as_raw_fd();
            check(libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC))?;
            check(libc::grantpt(m))?;
            check(libc::unlockpt(m))?;
            let name = libc::ptsname(m);
            if name.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
            let slave = OwnedFd::from_raw_fd(check(libc::open(name, flags))?);
            let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
            check(libc::tcgetattr(slave.as_raw_fd(), t.as_mut_ptr()))?;
            let mut t = t.assume_init();
            t.c_oflag &= !libc::OPOST;
            check(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t))?;
            let resize = Resize {
                terminal: terminal(fd),
                master: master.try_clone()?,
            };
            resize.now();
            Ok((File::from(master), slave, resize))
        }
    }

    /// Keeps a pseudo-terminal the size of ssoxy's terminal.
    pub(crate) struct Resize {
        terminal: RawFd,
        master: OwnedFd,
    }

    impl Resize {
        fn now(&self) {
            let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
            // SAFETY: both fds are open, and `size` is what TIOCGWINSZ fills and TIOCSWINSZ reads.
            unsafe {
                if libc::ioctl(self.terminal, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0 {
                    libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, size.as_ptr());
                }
            }
        }

        /// Resize on every SIGWINCH from now on. The command gets the terminal's SIGWINCH too, and
        /// may ask for the size before ssoxy has passed it on.
        /// shortcut: that race shows as one frame drawn at the old width; hand the command its own
        /// SIGWINCH after the resize if a tool redraws wrong.
        pub(super) fn follow(self) {
            use tokio::signal::unix::{SignalKind, signal};
            let Ok(mut winch) = signal(SignalKind::window_change()) else {
                return;
            };
            tokio::spawn(async move {
                while winch.recv().await.is_some() {
                    self.now();
                }
            });
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Fd, pty};
    use std::io::{IsTerminal, Read, Write};

    /// The command sees a terminal, and its bytes come out as it wrote them: no `\r` added before
    /// `\n`, which the real terminal adds itself.
    #[test]
    fn a_pseudo_terminal_passes_bytes_as_written() {
        let (mut master, slave, _resize) = pty::open(Fd::Out).unwrap();
        let mut command = std::fs::File::from(slave);
        assert!(command.is_terminal());
        command.write_all(b"a\nb\r\nhttp://127.0.0.1:1\n").unwrap();
        drop(command);
        let mut got = Vec::new();
        // Linux ends it with EIO once the last slave is closed.
        let _ = master.read_to_end(&mut got);
        assert_eq!(got, b"a\nb\r\nhttp://127.0.0.1:1\n");
    }
}
