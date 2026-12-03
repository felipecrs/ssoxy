//! The command's stdout and stderr reach ssoxy's through a [`Rewrite`]. A stream that goes to a
//! pipe or a file gets a pipe; on Linux and macOS, one that goes to a terminal gets a
//! pseudo-terminal, so the command still sees a terminal: colours, progress bars, its size, the
//! modes a full-screen program sets. A Windows console stays the command's own: there a
//! pseudo-console takes the keyboard's Ctrl-C from the shell, which ADR 0016 weighs. With `--mcp`,
//! the host's messages reach the command through [`super::to_server`].
use super::{FORWARD, Rewrite, Stream};
use crate::config::RunArgs;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// How long the start of a URL at the end of what the command wrote waits for the rest before it
/// goes out as it is, so that a prompt ending there still shows.
const HOLD: Duration = Duration::from_millis(20);
/// Once the command has exited, how long ssoxy waits for more of its output: a process it left
/// running may hold the pipe open, and ssoxy must not wait for that one.
const QUIET: Duration = Duration::from_millis(100);
/// Once the command has exited, the longest ssoxy goes on taking what such a process writes. Time
/// spent writing out what the command itself wrote ([`BACKLOG`]) doesn't count: however slowly
/// ssoxy's output is read, all of that reaches it.
const DRAIN: Duration = Duration::from_millis(500);
/// How much a read takes from the command's pipe, and how many reads wait for the copy.
const CHUNK: usize = 64 * 1024;
const CHUNKS: usize = 16;
/// The most of what the command wrote that ssoxy may not have copied yet when it exits: a pipe's
/// buffer, at most 1 MiB on Linux without root, the chunk the reader holds, and the waiting ones.
/// What comes after that is from a process the command left running.
const BACKLOG: usize = (1 << 20) + (CHUNKS + 1) * CHUNK;

/// The copies from the command's output to ssoxy's, until [`Relay::finish`].
pub(crate) struct Relay {
    exited: watch::Sender<bool>,
    copies: JoinSet<()>,
}

impl Relay {
    /// The command exited: copy what it wrote, and what what it left running writes until that
    /// pauses, then stop.
    pub(crate) async fn finish(mut self) {
        self.exited.send_replace(true);
        while self.copies.join_next().await.is_some() {}
    }
}

/// How one of the command's output streams reaches ssoxy's.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Pipe,
    #[cfg(unix)]
    Pty,
}

impl Way {
    /// `None` leaves the stream the command's own: a Windows console.
    fn of(terminal: bool) -> Option<Self> {
        match terminal {
            false => Some(Self::Pipe),
            #[cfg(unix)]
            true => Some(Self::Pty),
            #[cfg(windows)]
            true => None,
        }
    }
}

/// ssoxy's own stdout or stderr.
#[derive(Clone, Copy)]
enum Std {
    Out,
    Err,
}

/// The command's end of a stream, which a second stream may share.
#[cfg(unix)]
type End = std::os::fd::OwnedFd;
#[cfg(windows)]
type End = std::io::PipeWriter;

/// Called after each chunk the command wrote, and once at the end.
type Hook = Box<dyn FnMut() + Send>;

/// One output stream's ends: what ssoxy reads, and what the command writes to.
struct Opened {
    from: Box<dyn Read + Send>,
    to: End,
    after: Option<Hook>,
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
    let shared = out.is_some() && out == err && same_target();
    if let Some(way) = out {
        match open(way, Std::Out) {
            Ok(Opened { from, to, after }) => {
                if shared {
                    match to.try_clone() {
                        Ok(again) => {
                            cmd.stderr(again);
                        }
                        Err(e) => untouched("stderr", &e),
                    }
                }
                cmd.stdout(to);
                relay.copy(from, Out::new(std::io::stdout()), &rewrite, after);
            }
            Err(e) => untouched("stdout", &e),
        }
    }
    if let Some(way) = err.filter(|_| !shared) {
        match open(way, Std::Err) {
            Ok(Opened { from, to, after }) => {
                cmd.stderr(to);
                relay.copy(from, Out::new(std::io::stderr()), &rewrite, after);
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

fn open(way: Way, _std: Std) -> std::io::Result<Opened> {
    match way {
        Way::Pipe => {
            let (from, to) = std::io::pipe()?;
            Ok(Opened {
                from: Box::new(from),
                #[cfg(unix)]
                to: to.into(),
                #[cfg(windows)]
                to,
                after: None,
            })
        }
        #[cfg(unix)]
        Way::Pty => {
            let terminal = match _std {
                Std::Out => libc::STDOUT_FILENO,
                Std::Err => libc::STDERR_FILENO,
            };
            let pty::Pty {
                master,
                slave,
                mut modes,
                size,
            } = pty::open(terminal)?;
            size.follow();
            Ok(Opened {
                from: Box::new(master),
                to: slave,
                after: Some(Box::new(move || modes.follow())),
            })
        }
    }
}

impl Relay {
    /// Copies what the command writes to `from` into `to`, rewritten.
    fn copy(
        &mut self,
        from: Box<dyn Read + Send>,
        to: Out,
        rewrite: &Arc<Rewrite>,
        after: Option<Hook>,
    ) {
        let chunks = read(from);
        let exited = self.exited.subscribe();
        let rewrite = rewrite.clone();
        self.copies
            .spawn(async move { copy(chunks, to, &rewrite, exited, after).await });
    }
}

/// Reads `from` on a thread of its own, since a pipe on Windows can't be read asynchronously. The
/// thread ends at the end of the stream, or when the copy stops taking chunks; one blocked on a
/// pipe that a process the command left running holds open ends with ssoxy.
fn read(mut from: Box<dyn Read + Send>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(CHUNKS);
    std::thread::spawn(move || {
        let mut buf = vec![0; CHUNK];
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

async fn copy(
    mut chunks: mpsc::Receiver<Vec<u8>>,
    to: Out,
    rewrite: &Rewrite,
    mut exited: watch::Receiver<bool>,
    mut after: Option<Hook>,
) {
    let mut stream = Stream::new(rewrite);
    let mut out = Vec::new();
    // Once the command has exited: when to stop waiting for more, and how much more may still be
    // what it wrote.
    let mut deadline = None;
    let mut backlog = BACKLOG;
    loop {
        if deadline.is_none() && *exited.borrow_and_update() {
            deadline = Some(Instant::now() + DRAIN);
        }
        // Checked here too: a process that writes all the time keeps a chunk ready, which the
        // select takes before its timer.
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        let wait = match stream.holding() {
            true => Some(Instant::now() + HOLD),
            false => deadline.map(|d: Instant| d.min(Instant::now() + QUIET)),
        };
        tokio::select! {
            // What the command wrote is copied before a timer can end the copy.
            biased;
            chunk = chunks.recv() => match chunk {
                Some(chunk) => {
                    if deadline.is_some() {
                        backlog = backlog.saturating_sub(chunk.len());
                    }
                    if let Some(after) = &mut after {
                        after();
                    }
                    stream.push(&chunk, &mut out);
                }
                None => break,
            },
            Ok(()) = exited.changed(), if deadline.is_none() => continue,
            () = tokio::time::sleep_until(wait.unwrap_or_else(Instant::now)), if wait.is_some() => {
                if !stream.holding() {
                    break;
                }
                stream.flush(&mut out);
            }
        }
        let writing = Instant::now();
        // Whoever reads ssoxy's output stopped (`| head`). Dropping `chunks` closes the pipe, so the
        // command's next write fails as it would have without ssoxy.
        if !to.write(&mut out).await {
            return;
        }
        if let Some(deadline) = &mut deadline
            && backlog > 0
        {
            *deadline += writing.elapsed();
        }
    }
    // A full-screen program gives the terminal back its modes as it exits, after its last output.
    if let Some(after) = &mut after {
        after();
    }
    stream.flush(&mut out);
    to.write(&mut out).await;
}

/// ssoxy's stdout or stderr, written on a thread of its own. tokio writes there on its blocking
/// pool, which the runtime waits for as ssoxy exits: a write stuck on a reader that stopped reading
/// would keep ssoxy running after a stop signal.
struct Out(mpsc::Sender<(Vec<u8>, oneshot::Sender<bool>)>);

impl Out {
    fn new(mut to: impl Write + Send + 'static) -> Self {
        let (tx, mut rx) = mpsc::channel::<(Vec<u8>, oneshot::Sender<bool>)>(1);
        std::thread::spawn(move || {
            while let Some((bytes, done)) = rx.blocking_recv() {
                let _ = done.send(to.write_all(&bytes).and_then(|()| to.flush()).is_ok());
            }
        });
        Self(tx)
    }

    /// Writes and flushes `out`, and says whether that worked.
    async fn write(&self, out: &mut Vec<u8>) -> bool {
        if out.is_empty() {
            return true;
        }
        let (done, written) = oneshot::channel();
        self.0.send((std::mem::take(out), done)).await.is_ok() && written.await.unwrap_or(false)
    }
}

/// The host's messages to the command, a line each, through [`super::to_server`]. A thread of its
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
        if to.write_all(&super::to_server(&line, local, site)).is_err() {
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
    //! the real terminal's, so the keyboard, Ctrl-C and job control reach it as before. What the
    //! command sets on the pseudo-terminal, ssoxy sets on the real one, as if the command had.
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    fn check(ret: libc::c_int) -> std::io::Result<libc::c_int> {
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(ret)
    }

    fn modes(fd: RawFd) -> std::io::Result<libc::termios> {
        let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills `t` when it succeeds, and `t` is read only then.
        unsafe {
            check(libc::tcgetattr(fd, t.as_mut_ptr()))?;
            Ok(t.assume_init())
        }
    }

    pub(super) struct Pty {
        pub(super) master: Master,
        /// The command's end.
        pub(super) slave: OwnedFd,
        pub(super) modes: Modes,
        pub(super) size: Size,
    }

    /// A new pseudo-terminal for what the command writes to `terminal`, ssoxy's stdout or stderr,
    /// of its size and with its modes. Output processing is off on it, so the command's bytes reach
    /// the real terminal as written, and the real terminal's own processing applies to them.
    pub(super) fn open(terminal: RawFd) -> std::io::Result<Pty> {
        // Linux takes O_CLOEXEC here, so that no process ssoxy starts meanwhile inherits the master.
        #[cfg(target_os = "linux")]
        let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = libc::O_RDWR | libc::O_NOCTTY;
        // SAFETY: each fd is checked before it is used and owned right away; ptsname's buffer is
        // read before anything else in ssoxy could call it again (nothing else does).
        let (master, slave) = unsafe {
            let master = OwnedFd::from_raw_fd(check(libc::posix_openpt(flags))?);
            let m = master.as_raw_fd();
            check(libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC))?;
            check(libc::grantpt(m))?;
            check(libc::unlockpt(m))?;
            let name = libc::ptsname(m);
            if name.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
            (
                master,
                OwnedFd::from_raw_fd(check(libc::open(name, flags))?),
            )
        };
        // The command sees the real terminal's modes, as before, such as a user's `stty -ixon`.
        let mut t = modes(terminal).or_else(|_| modes(slave.as_raw_fd()))?;
        t.c_oflag &= !libc::OPOST;
        // SAFETY: `t` is a termios that tcgetattr filled.
        check(unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t) })?;
        let size = Size {
            terminal,
            master: master.try_clone()?,
        };
        size.copy();
        Ok(Pty {
            modes: Modes {
                terminal,
                last: modes(slave.as_raw_fd())?,
                pty: master.try_clone()?,
            },
            master: Master {
                #[cfg(not(target_os = "linux"))]
                _slave: slave.try_clone()?,
                file: File::from(master),
            },
            slave,
            size,
        })
    }

    /// The pseudo-terminal's end ssoxy reads.
    pub(super) struct Master {
        file: File,
        /// macOS throws away what the command wrote and ssoxy hasn't read yet once the last slave
        /// fd closes. Holding one keeps it, and ssoxy stops reading once the command has exited and
        /// gone quiet, as with a pipe that a process the command left running holds open.
        #[cfg(not(target_os = "linux"))]
        _slave: OwnedFd,
    }

    impl Read for Master {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.file.read(buf)
        }
    }

    /// The modes the command sets on its terminal: a full-screen program turns off echo and line
    /// editing on its output, which is the pseudo-terminal, but reads the keyboard from the real
    /// terminal, which has to get them.
    pub(super) struct Modes {
        terminal: RawFd,
        pty: OwnedFd,
        last: libc::termios,
    }

    impl Modes {
        /// Sets on the real terminal what the command changed on the pseudo-terminal since the last
        /// call, and nothing else: what the command set on the real terminal itself, through its
        /// stdin, stays.
        pub(super) fn follow(&mut self) {
            let Ok(now) = modes(self.pty.as_raw_fd()) else {
                return;
            };
            let last = &self.last;
            if (now.c_iflag, now.c_oflag, now.c_lflag, now.c_cc)
                == (last.c_iflag, last.c_oflag, last.c_lflag, last.c_cc)
            {
                return;
            }
            if let Ok(mut real) = modes(self.terminal) {
                let mix = |real: libc::tcflag_t, last: libc::tcflag_t, now: libc::tcflag_t| {
                    let changed = last ^ now;
                    real & !changed | now & changed
                };
                real.c_iflag = mix(real.c_iflag, last.c_iflag, now.c_iflag);
                real.c_oflag = mix(real.c_oflag, last.c_oflag, now.c_oflag);
                real.c_lflag = mix(real.c_lflag, last.c_lflag, now.c_lflag);
                for (i, (was, is)) in last.c_cc.iter().zip(now.c_cc).enumerate() {
                    if *was != is {
                        real.c_cc[i] = is;
                    }
                }
                // SAFETY: `real` is a termios that tcgetattr filled.
                unsafe { libc::tcsetattr(self.terminal, libc::TCSANOW, &real) };
            }
            self.last = now;
        }
    }

    /// Keeps a pseudo-terminal the size of ssoxy's terminal.
    pub(super) struct Size {
        terminal: RawFd,
        master: OwnedFd,
    }

    impl Size {
        /// Gives the pseudo-terminal the real one's size, and says whether that changed it.
        fn copy(&self) -> bool {
            let get = |fd: RawFd| {
                let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
                // SAFETY: TIOCGWINSZ fills `size` when it succeeds, and `size` is read only then.
                unsafe {
                    (libc::ioctl(fd, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0)
                        .then(|| size.assume_init())
                }
            };
            let (Some(real), Some(pty)) = (get(self.terminal), get(self.master.as_raw_fd())) else {
                return false;
            };
            if (real.ws_row, real.ws_col) == (pty.ws_row, pty.ws_col) {
                return false;
            }
            // SAFETY: `real` is a winsize that TIOCGWINSZ filled.
            unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &real) == 0 }
        }

        /// Resize on every SIGWINCH from now on. The command gets the terminal's SIGWINCH as ssoxy
        /// does, and may ask for the size before ssoxy has passed it on. No session has the
        /// pseudo-terminal as its own, so the kernel sends no SIGWINCH for the new size: ssoxy sends
        /// its process group, the command's job, another one. Its own copy then finds nothing
        /// changed, and sends none.
        pub(super) fn follow(self) {
            use tokio::signal::unix::{SignalKind, signal};
            let Ok(mut winch) = signal(SignalKind::window_change()) else {
                return;
            };
            tokio::spawn(async move {
                while winch.recv().await.is_some() {
                    if self.copy() {
                        // SAFETY: a plain call with no pointers.
                        unsafe { libc::kill(0, libc::SIGWINCH) };
                    }
                }
            });
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::pty;
    use std::io::{IsTerminal, Read, Write};
    use std::os::fd::{AsRawFd, RawFd};

    fn modes(fd: RawFd) -> libc::termios {
        let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills `t`, checked before it is read.
        unsafe {
            assert_eq!(libc::tcgetattr(fd, t.as_mut_ptr()), 0);
            t.assume_init()
        }
    }

    fn set(fd: RawFd, t: &libc::termios) {
        // SAFETY: `t` is a termios that tcgetattr filled.
        assert_eq!(unsafe { libc::tcsetattr(fd, libc::TCSANOW, t) }, 0);
    }

    /// The command sees a terminal, and its bytes come out as it wrote them: no `\r` added before
    /// `\n`, which the real terminal adds itself.
    #[test]
    fn a_pseudo_terminal_passes_bytes_as_written() {
        let mut pty = pty::open(-1).unwrap();
        let mut command = std::fs::File::from(pty.slave);
        assert!(command.is_terminal());
        let written = b"a\nb\r\nhttp://127.0.0.1:1\n";
        command.write_all(written).unwrap();
        let mut got = vec![0; written.len()];
        pty.master.read_exact(&mut got).unwrap();
        assert_eq!(got, written);
    }

    /// A full-screen program turns off echo and line editing on its output, the pseudo-terminal, and
    /// the user's terminal, from which it reads the keyboard, gets the same; and gets them back
    /// when the program restores them. What else the user's terminal has stays, and the command
    /// starts from it.
    #[test]
    fn the_real_terminal_gets_the_modes_the_command_sets() {
        // The user's terminal: another pseudo-terminal, with flow control off as `stty -ixon` sets.
        let user = pty::open(-1).unwrap();
        let user = user.slave.as_raw_fd();
        let mut t = modes(user);
        t.c_iflag &= !libc::IXON;
        set(user, &t);
        let mut pty = pty::open(user).unwrap();
        let command = pty.slave.as_raw_fd();
        let before = modes(user);
        let mut t = modes(command);
        assert_eq!(t.c_iflag & libc::IXON, 0);
        t.c_lflag &= !(libc::ICANON | libc::ECHO);
        t.c_cc[libc::VMIN] = 1;
        set(command, &t);
        pty.modes.follow();
        let raw = modes(user);
        assert_eq!(raw.c_lflag & (libc::ICANON | libc::ECHO), 0);
        assert_eq!(raw.c_cc[libc::VMIN], 1);
        assert_eq!(raw.c_oflag, before.c_oflag);
        t.c_lflag |= libc::ICANON | libc::ECHO;
        set(command, &t);
        pty.modes.follow();
        let back = modes(user);
        // macOS sets PENDIN, retype pending input, itself when ICANON comes back on.
        assert_eq!(back.c_lflag & !libc::PENDIN, before.c_lflag & !libc::PENDIN);
    }
}
