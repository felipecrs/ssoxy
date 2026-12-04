//! The command's stdout and stderr reach ssoxy's through a [`Rewrite`]. A stream that goes to a
//! pipe or a file gets a pipe. On Linux and macOS, a command run from a terminal, ssoxy's stdin
//! and stdout both on it and ssoxy's job in front, gets a pseudo-terminal of its own, as `ssh -t`
//! and `script` give one:
//! ssoxy passes the keys on and shows what it prints. A stream that goes to a terminal otherwise
//! gets a pseudo-terminal for that output alone. A Windows console stays the command's own: there
//! a pseudo-console takes the keyboard's Ctrl-C from the shell, which ADR 0016 weighs. With `--mcp`,
//! the host's messages reach the command through [`Rewrite::back`].
use super::{FORWARD, Rewrite, Stream};
use crate::config::RunArgs;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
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
    /// Hears of every write of the command's output.
    wrote: Arc<Notify>,
    #[cfg(unix)]
    job: Job,
    /// Set up as [`relay`] ends, for [`Relay::started`].
    #[cfg(unix)]
    following: Option<Following>,
    /// Whether the command runs on a pseudo-terminal of its own.
    #[cfg(unix)]
    own: bool,
}

/// What ssoxy does when the command stops on a Ctrl-Z.
#[cfg(unix)]
enum Job {
    /// Nothing: no terminal shows the command's output through ssoxy.
    Plain,
    /// The command is in ssoxy's job and shows some of its output through a pseudo-terminal. ssoxy
    /// stops once the command has, and what it wrote as it stopped, such as a full-screen program
    /// putting the terminal back, has reached the terminal.
    Shared,
    /// The command runs on a pseudo-terminal of its own: ssoxy puts the user's terminal back too
    /// before it stops, and on its continue makes it raw again, then continues the command.
    Own(pty::Own),
}

impl Relay {
    /// Whether the command runs on a pseudo-terminal of its own, where the keyboard's signals reach
    /// it alone: ssoxy then passes them on to its own job.
    #[cfg(unix)]
    pub(crate) fn own_terminal(&self) -> bool {
        self.own
    }

    /// The command started, as `pid`.
    pub(crate) fn started(&mut self, pid: Option<u32>) {
        #[cfg(unix)]
        if let (Some(pid), Some(following)) = (pid, self.following.take()) {
            follow(pid as libc::pid_t, following, self.wrote.clone());
        }
        #[cfg(windows)]
        let _ = pid;
    }

    /// The command exited: copy what it wrote, and what what it left running writes until that
    /// pauses, then stop, with the user's terminal as it was.
    pub(crate) async fn finish(mut self) {
        self.exited.send_replace(true);
        while self.copies.join_next().await.is_some() {}
        #[cfg(unix)]
        pty::restore();
    }
}

/// Puts the user's terminal back however `serve` ends.
#[cfg(unix)]
impl Drop for Relay {
    fn drop(&mut self) {
        pty::restore();
    }
}

/// How one of the command's output streams reaches ssoxy's.
enum Way {
    Pipe,
    /// A pseudo-terminal, for a stream that goes to the terminal ssoxy has at this fd.
    #[cfg(unix)]
    Pty(std::os::fd::RawFd),
}

impl Way {
    /// `None` leaves the stream the command's own: a Windows console.
    #[cfg(unix)]
    fn of(stream: impl IsTerminal + std::os::fd::AsRawFd) -> Option<Self> {
        Some(match stream.is_terminal() {
            true => Self::Pty(stream.as_raw_fd()),
            false => Self::Pipe,
        })
    }

    #[cfg(windows)]
    fn of(stream: impl IsTerminal) -> Option<Self> {
        (!stream.is_terminal()).then_some(Self::Pipe)
    }
}

/// The command's end of a stream, which a second stream may share.
#[cfg(unix)]
type End = std::os::fd::OwnedFd;
#[cfg(windows)]
type End = std::io::PipeWriter;

/// Sets up `cmd`'s stdio for the relay and starts it. Call before the spawn, drop `cmd` right
/// after it, as its copies of the pipes would keep the relay from seeing the command close them,
/// then [`Relay::started`]. A stream ssoxy can't set up goes to the command unrewritten, with a note
/// on stderr.
pub(crate) fn relay(args: &RunArgs, local: &str, cmd: &mut tokio::process::Command) -> Relay {
    let mut relay = Relay {
        exited: watch::Sender::new(false),
        copies: JoinSet::new(),
        wrote: Arc::new(Notify::new()),
        #[cfg(unix)]
        job: Job::Plain,
        #[cfg(unix)]
        following: None,
        #[cfg(unix)]
        own: false,
    };
    // The `mcp` bridge hands the host ssoxy's own sign-in page, which must stay on ssoxy's local
    // address: rewritten, it would be the site's, a dead link that sends the page's secret id to
    // the site. The rest of what the bridge passes on names the site already, since it reaches the
    // remote server with the site's own Host and Origin.
    if args.bridge || args.no_rewrite {
        return relay;
    }
    let rewrite = Arc::new(Rewrite::new(local, &args.target));
    // With `--mcp`, stdin is the host's, read by `to_server`.
    #[cfg(unix)]
    let own = !args.mcp
        && pty::in_front()
        && std::io::stdout().is_terminal()
        && relay
            .run_on_own_terminal(cmd, &rewrite)
            .inspect_err(|e| {
                crate::eprintln!("ssoxy: the command gets no terminal of its own: {e}")
            })
            .is_ok();
    #[cfg(windows)]
    let own = false;
    let out = Way::of(std::io::stdout()).filter(|_| !own);
    // stderr shares the command's own terminal when it goes to a terminal too.
    let err = Way::of(std::io::stderr()).filter(|way| !own || matches!(way, Way::Pipe));
    // `2>&1`: one pipe for both keeps their lines in the order the command wrote them. The same
    // target is a terminal for both or for neither, so both take the same way.
    let shared = out.is_some() && err.is_some() && same_target();
    if let Some(way) = out {
        match relay.open(way) {
            Ok((from, to)) => {
                if shared {
                    match to.try_clone() {
                        Ok(again) => {
                            cmd.stderr(again);
                        }
                        Err(e) => untouched("stderr", &e),
                    }
                }
                cmd.stdout(to);
                relay.copy(from, Out::new(std::io::stdout(), &relay.wrote), &rewrite);
            }
            Err(e) => untouched("stdout", &e),
        }
    }
    if let Some(way) = err.filter(|_| !shared) {
        match relay.open(way) {
            Ok((from, to)) => {
                cmd.stderr(to);
                relay.copy(from, Out::new(std::io::stderr(), &relay.wrote), &rewrite);
            }
            Err(e) => untouched("stderr", &e),
        }
    }
    if args.mcp
        && let Some(back) = back_to(args, local)
    {
        match std::io::pipe() {
            Ok((from, to)) => {
                cmd.stdin(from);
                let back = Rewrite::back(&args.target, &back);
                std::thread::spawn(move || to_server(std::io::stdin().lock(), to, &back));
            }
            Err(e) => untouched("stdin", &e),
        }
    }
    #[cfg(unix)]
    {
        relay.following = listen(std::mem::replace(&mut relay.job, Job::Plain));
    }
    relay
}

/// Where the site's URLs in what an MCP host sends go back to: the address the command was given,
/// {url}'s or {proxy}'s site name. Nowhere when it has {ca} or {proxy} as its HTTPS proxy: it then
/// reaches the site at its own URL, through the tunnel.
fn back_to(args: &RunArgs, local: &str) -> Option<String> {
    let uses = |p| {
        let mut all = args.command.iter().chain(args.env.iter().map(|(_, v)| v));
        all.any(|s| s.contains(p))
    };
    let https_proxy = args
        .env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("https_proxy") && v.contains(crate::run::PROXY));
    if https_proxy || uses(crate::run::CA) {
        return None;
    }
    Some(match uses(crate::run::URL) {
        true => local.to_owned(),
        false => FORWARD.to_owned(),
    })
}

fn untouched(stream: &str, e: &std::io::Error) {
    crate::eprintln!("ssoxy: the command's {stream} goes through unchanged: {e}");
}

impl Relay {
    /// What ssoxy reads, and the command's end.
    fn open(&mut self, way: Way) -> std::io::Result<(Box<dyn Read + Send>, End)> {
        match way {
            Way::Pipe => {
                let (from, to) = std::io::pipe()?;
                #[cfg(unix)]
                let to = to.into();
                Ok((Box::new(from), to))
            }
            #[cfg(unix)]
            Way::Pty(terminal) => {
                let pty = pty::open(terminal, false)?;
                pty.size.follow();
                self.job = Job::Shared;
                Ok((Box::new(pty.master), pty.slave))
            }
        }
    }

    /// Runs the command on a pseudo-terminal of its own, its stdin, stdout, and stderr when that
    /// goes to a terminal too.
    #[cfg(unix)]
    fn run_on_own_terminal(
        &mut self,
        cmd: &mut tokio::process::Command,
        rewrite: &Arc<Rewrite>,
    ) -> std::io::Result<()> {
        let pty = pty::open(libc::STDIN_FILENO, true)?;
        let keys = pty.master.keys()?;
        let (input, output) = (pty.slave.try_clone()?, pty.slave.try_clone()?);
        cmd.stdin(input).stdout(output);
        if std::io::stderr().is_terminal() {
            cmd.stderr(pty.slave);
        }
        // SAFETY: `lead` calls only async-signal-safe functions.
        unsafe { cmd.pre_exec(pty::lead) };
        let to = Out::new(std::io::stdout(), &self.wrote);
        self.copy(Box::new(pty.master), to, rewrite);
        self.job = Job::Own(pty::Own::new(keys, pty.size));
        self.own = true;
        Ok(())
    }

    /// Copies what the command writes to `from` into `to`, rewritten.
    fn copy(&mut self, from: Box<dyn Read + Send>, to: Out, rewrite: &Arc<Rewrite>) {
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
                    // What the reader queued meanwhile goes out with it.
                    let queued = std::iter::from_fn(|| chunks.try_recv().ok()).take(CHUNKS);
                    for chunk in std::iter::once(chunk).chain(queued) {
                        if deadline.is_some() {
                            backlog = backlog.saturating_sub(chunk.len());
                        }
                        stream.push(&chunk, &mut out);
                    }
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
        if !to.send(&mut out).await {
            return;
        }
        if let Some(deadline) = &mut deadline
            && backlog > 0
        {
            *deadline += writing.elapsed();
        }
    }
    stream.flush(&mut out);
    if to.send(&mut out).await {
        to.close().await;
    }
}

/// ssoxy's stdout or stderr, written on a thread of its own. tokio writes there on its blocking
/// pool, which the runtime waits for as ssoxy exits: a write stuck on a reader that stopped reading
/// would keep ssoxy running after a stop signal.
struct Out {
    queue: mpsc::Sender<Vec<u8>>,
    done: oneshot::Receiver<()>,
}

impl Out {
    /// `wrote` hears of every write.
    fn new(mut to: impl Write + Send + 'static, wrote: &Arc<Notify>) -> Self {
        // One write waits while another goes out: the copy goes on reading meanwhile.
        let (queue, mut rx) = mpsc::channel::<Vec<u8>>(1);
        let (finished, done) = oneshot::channel();
        let wrote = wrote.clone();
        std::thread::spawn(move || {
            // Under `stty tostop`, a write while another job holds the terminal's foreground sends
            // SIGTTOU, which would stop ssoxy and the command's output with it. Blocked, the write
            // goes through.
            #[cfg(unix)]
            pty::block(libc::SIGTTOU);
            while let Some(bytes) = rx.blocking_recv() {
                if to.write_all(&bytes).and_then(|()| to.flush()).is_err() {
                    break;
                }
                wrote.notify_one();
            }
            // Dropping `rx` fails the copy's next send.
            drop(rx);
            let _ = finished.send(());
        });
        Self { queue, done }
    }

    /// Queues `out` for writing, and says whether ssoxy's output still takes it. Waits while a
    /// write is queued already.
    async fn send(&self, out: &mut Vec<u8>) -> bool {
        out.is_empty() || self.queue.send(std::mem::take(out)).await.is_ok()
    }

    /// Waits until all that was queued is written, or a write failed.
    async fn close(self) {
        drop(self.queue);
        let _ = self.done.await;
    }
}

/// What ssoxy listens for to follow the command's job, set up before the spawn: a command can
/// write, and the user type a key or resize the terminal, before ssoxy would get to it after.
#[cfg(unix)]
struct Following {
    job: Job,
    child: tokio::signal::unix::Signal,
    /// A Ctrl-Z reaches ssoxy too when the command is in its job: ssoxy waits for the command to
    /// stop instead of stopping at once.
    tstp: Option<tokio::signal::unix::Signal>,
    winch: Option<tokio::signal::unix::Signal>,
    cont: Option<tokio::signal::unix::Signal>,
    /// The user's terminal is raw, for [`follow`] to pass on the keys.
    raw: bool,
}

/// Starts listening for what [`follow`] acts on, and on the command's own terminal makes the
/// user's raw: a key typed before the command is in front of its own waits there, where cooked,
/// a Ctrl-C would reach ssoxy's job or no job at all.
#[cfg(unix)]
fn listen(job: Job) -> Option<Following> {
    use tokio::signal::unix::{SignalKind, signal};
    if matches!(job, Job::Plain) {
        return None;
    }
    let child = signal(SignalKind::child()).ok()?;
    let tstp = match job {
        Job::Shared => signal(SignalKind::from_raw(libc::SIGTSTP)).ok(),
        _ => None,
    };
    let (winch, cont, raw) = match &job {
        Job::Own(own) => {
            let raw = own.start().inspect_err(no_keys).is_ok();
            let cont = signal(SignalKind::from_raw(libc::SIGCONT));
            let winch = signal(SignalKind::window_change()).ok();
            // The user may have resized the terminal since `pty::open` copied its size.
            own.resize();
            (winch, cont.ok(), raw)
        }
        _ => (None, None, false),
    };
    Some(Following {
        job,
        child,
        tstp,
        winch,
        cont,
        raw,
    })
}

#[cfg(unix)]
fn no_keys(e: &std::io::Error) {
    crate::eprintln!("ssoxy: the command gets no keys: {e}");
}

/// On each change of the command's state: when it stopped, ssoxy stops too, once what it wrote
/// has reached the terminal. ssoxy learns of it from SIGCHLD, and checks that the command itself
/// stopped, not only ssoxy's job: a Ctrl-Z that the command catches and lets pass leaves both
/// running.
#[cfg(unix)]
fn follow(pid: libc::pid_t, following: Following, wrote: Arc<Notify>) {
    let Following {
        job,
        mut child,
        mut tstp,
        mut winch,
        mut cont,
        raw,
    } = following;
    // The command is in front of its own terminal now: the keys typed so far reach it.
    if raw
        && let Job::Own(own) = &job
        && let Err(e) = own.pass_keys()
    {
        no_keys(&e);
    }
    // A Ctrl-Z typed while the command was being started reached only ssoxy's handler, which the
    // command keeps until its exec, and stopped nothing. Passed on, it stops the command, and ssoxy
    // follows. A command that the Ctrl-Z stopped already drops this one when continued.
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    if let Some(tstp) = tstp.as_mut()
        && tstp.poll_recv(&mut cx).is_ready()
    {
        // SAFETY: a plain call with no pointers.
        unsafe { libc::kill(pid, libc::SIGTSTP) };
    }
    tokio::spawn(async move {
        // Held for its handler alone.
        let _tstp = tstp;
        loop {
            tokio::select! {
                Some(()) = child.recv() => {}
                Some(()) = async { winch.as_mut()?.recv().await } => {
                    if let Job::Own(own) = &job {
                        own.resize();
                    }
                    continue;
                }
                // Such as a `fg` after a `bg`.
                Some(()) = async { cont.as_mut()?.recv().await } => {
                    if let Job::Own(own) = &job {
                        own.continued();
                    }
                    continue;
                }
                else => break,
            }
            if !stopped(pid) {
                continue;
            }
            // Until the output pauses, or for DRAIN at most when something goes on writing.
            let quiet =
                async { while tokio::time::timeout(QUIET, wrote.notified()).await.is_ok() {} };
            let _ = tokio::time::timeout(DRAIN, quiet).await;
            match &job {
                Job::Own(own) => own.stop(pid, cont.as_mut()).await,
                // SAFETY: a plain call with no pointers. ssoxy carries on here once continued.
                _ => unsafe {
                    libc::raise(libc::SIGSTOP);
                },
            }
        }
    });
}

/// Whether `pid`, ssoxy's child, is stopped. Leaves that for another wait to see.
#[cfg(unix)]
fn stopped(pid: libc::pid_t) -> bool {
    // SAFETY: waitid fills `info` only when the child is stopped; zeroed, si_signo stays 0 when it
    // isn't.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WSTOPPED | libc::WNOHANG | libc::WNOWAIT;
        libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) == 0
            && info.si_signo == libc::SIGCHLD
    }
}

/// The host's messages to the command, a line each, through [`Rewrite::back`]. A thread of its
/// own: tokio reads stdin on a thread it can't stop, which would keep ssoxy from exiting until the
/// host writes again.
fn to_server(mut input: impl BufRead, mut to: impl Write, back: &Rewrite) {
    let (mut line, mut out) = (Vec::new(), Vec::new());
    while matches!(input.read_until(b'\n', &mut line), Ok(1..)) {
        out.clear();
        back.feed(&line, true, &mut out);
        if to.write_all(&out).and_then(|()| to.flush()).is_err() {
            break;
        }
        line.clear();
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
    //! Pseudo-terminals, two ways.
    //!
    //! A command run from a terminal gets one of its own ([`Own`], [`lead`]): its stdin, stdout and
    //! controlling terminal, in a session it leads through a process of ssoxy's, as `ssh -t` and
    //! `script` run one. The user's terminal is raw meanwhile, so every key reaches it as typed:
    //! Ctrl-C and Ctrl-Z are the pseudo-terminal's to turn into signals, for the command alone.
    //!
    //! Otherwise, an output stream that goes to ssoxy's terminal gets one for itself, with output
    //! processing off, so that the bytes reach the real terminal as written. The command's stdin,
    //! controlling terminal and job stay ssoxy's.
    use std::fs::File;
    use std::io::{IsTerminal, Read, Write};
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, PoisonError};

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

    /// Blocks `signal` on the calling thread.
    pub(super) fn block(signal: libc::c_int) {
        // SAFETY: the set is initialized by sigemptyset before it is read.
        unsafe {
            let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            libc::sigemptyset(set.as_mut_ptr());
            libc::sigaddset(set.as_mut_ptr(), signal);
            libc::pthread_sigmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut());
        }
    }

    pub(super) struct Pty {
        pub(super) master: Master,
        /// The command's end.
        pub(super) slave: OwnedFd,
        pub(super) size: Size,
    }

    /// A new pseudo-terminal of the size of `terminal`, one of ssoxy's stdio, and with its modes:
    /// all of them when the command has it as its `whole` terminal, else with output processing
    /// off.
    pub(super) fn open(terminal: RawFd, whole: bool) -> std::io::Result<Pty> {
        // Linux takes O_CLOEXEC here, so that no process ssoxy starts meanwhile inherits the master.
        #[cfg(target_os = "linux")]
        let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = libc::O_RDWR | libc::O_NOCTTY;
        // ptsname's buffer is the process's: one pseudo-terminal at a time.
        static PTSNAME: Mutex<()> = Mutex::new(());
        // SAFETY: each fd is checked before it is used and owned right away; ptsname's buffer is
        // read while the lock is held.
        let (master, slave) = unsafe {
            let master = OwnedFd::from_raw_fd(check(libc::posix_openpt(flags))?);
            let m = master.as_raw_fd();
            check(libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC))?;
            check(libc::grantpt(m))?;
            check(libc::unlockpt(m))?;
            let _one = PTSNAME.lock().unwrap_or_else(PoisonError::into_inner);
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
        if !whole {
            t.c_oflag &= !libc::OPOST;
        }
        // SAFETY: `t` is a termios that tcgetattr filled.
        check(unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t) })?;
        let size = Size {
            terminal,
            master: master.try_clone()?,
        };
        size.copy();
        Ok(Pty {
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

    impl Master {
        /// Where the keys typed go.
        pub(super) fn keys(&self) -> std::io::Result<File> {
            self.file.try_clone()
        }
    }

    impl Read for Master {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.file.read(buf)
        }
    }

    /// Keeps a pseudo-terminal the size of ssoxy's terminal.
    pub(super) struct Size {
        terminal: RawFd,
        master: OwnedFd,
    }

    impl Size {
        /// Gives the pseudo-terminal the real one's size, and says whether that changed it. The
        /// kernel then sends SIGWINCH to the job in its foreground, if it is a session's terminal.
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

        /// For a pseudo-terminal of the command's output alone, which is no session's: on a
        /// SIGWINCH, or a continue after one ssoxy missed in the background, gives it the real
        /// terminal's size and, when that changed it, sends SIGWINCH to ssoxy's job, which the
        /// command is in. ssoxy gets that one too, and finds nothing changed.
        pub(super) fn follow(self) {
            use tokio::signal::unix::{SignalKind, signal};
            let (Ok(mut winch), Ok(mut cont)) = (
                signal(SignalKind::window_change()),
                signal(SignalKind::from_raw(libc::SIGCONT)),
            ) else {
                return;
            };
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        Some(()) = winch.recv() => {}
                        Some(()) = cont.recv() => {}
                        else => break,
                    }
                    if self.copy() {
                        // SAFETY: a plain call with no pointers.
                        unsafe { libc::kill(0, libc::SIGWINCH) };
                    }
                }
            });
        }
    }

    /// What ssoxy did to the user's terminal, its stdin. The keys' thread and the rest of ssoxy
    /// change it in turn, under this lock.
    enum Terminal {
        /// Nothing, or put it back.
        Untouched,
        /// Made it raw: its modes before.
        Raw(libc::termios),
        /// Put it back to stop, until ssoxy continues: [`raw`] leaves it alone meanwhile.
        Stopping,
        /// Put it back for good, as ssoxy ends: [`raw`] leaves it alone from then on.
        Done,
    }

    static TERMINAL: Mutex<Terminal> = Mutex::new(Terminal::Untouched);

    fn terminal() -> std::sync::MutexGuard<'static, Terminal> {
        TERMINAL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether ssoxy's job is the one in front of its terminal, stdin: only that job may read the
    /// keys and set the terminal's modes, and one in the background, or in a process group of its
    /// own as `timeout` runs it, would stop at that. False when stdin isn't a terminal.
    pub(super) fn in_front() -> bool {
        // SAFETY: plain calls with no pointers.
        unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) == libc::getpgrp() }
    }

    /// Makes the user's terminal raw: every key reaches the command's pseudo-terminal as typed,
    /// and the bytes its output processing made reach the terminal as they are. Again when it is
    /// already, since a shell puts back its own modes when something else stops ssoxy, such as a
    /// SIGSTOP; the modes from before the first time stay the ones to put back.
    fn raw() -> std::io::Result<()> {
        // Release builds abort on a panic, which runs no Drop: this puts the terminal back.
        static RESTORE_ON_PANIC: std::sync::Once = std::sync::Once::new();
        RESTORE_ON_PANIC.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore();
                previous(info);
            }));
        });
        let mut terminal = terminal();
        if matches!(*terminal, Terminal::Stopping | Terminal::Done) {
            return Ok(());
        }
        let fd = libc::STDIN_FILENO;
        let was = modes(fd)?;
        let mut t = was;
        // SAFETY: `t` is a termios that tcgetattr filled.
        unsafe { libc::cfmakeraw(&mut t) };
        // SAFETY: as above.
        check(unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) })?;
        if let Terminal::Untouched = *terminal {
            *terminal = Terminal::Raw(was);
        }
        crate::CRLF.store(std::io::stderr().is_terminal(), Ordering::Relaxed);
        Ok(())
    }

    /// Puts the user's terminal back as it was before [`raw`], if it is raw, and leaves `then` for
    /// [`raw`] to find. Out of the terminal's front, after a `bg`, the shell in front has put back
    /// its own modes, and setting them would stop ssoxy.
    fn put_back(then: Terminal) {
        let mut terminal = terminal();
        if let Terminal::Done = *terminal {
            return;
        }
        if let Terminal::Raw(was) = std::mem::replace(&mut *terminal, then) {
            crate::CRLF.store(false, Ordering::Relaxed);
            if in_front() {
                // SAFETY: `was` is a termios that tcgetattr filled.
                unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &was) };
            }
        }
    }

    /// Puts the user's terminal back for good, as ssoxy ends.
    pub(super) fn restore() {
        put_back(Terminal::Done);
    }

    /// How long ssoxy waits for the continue after it stopped its job. None comes when the kernel
    /// let the stop pass, for a job no shell could continue; else ssoxy stops long before this.
    const STOPPING: std::time::Duration = std::time::Duration::from_millis(100);

    /// How often the keys, out of the terminal's front, look whether ssoxy is back in it.
    const AWAY: std::time::Duration = std::time::Duration::from_millis(50);

    /// In front of the terminal, makes it raw again, if a stop put it back; after a `bg`, leaves it
    /// to the job in front. Either way the command's terminal takes the size it may have missed.
    fn take_back(size: &Size) {
        if in_front()
            && let Err(e) = raw()
        {
            crate::eprintln!("ssoxy: could not take the terminal back: {e}");
        }
        size.copy();
    }

    /// After a read of the keys failed with EIO, SIGTTIN blocked: ssoxy was out of the terminal's
    /// front, after a `bg`, or stopped on macOS, whose reads look again after each wakeup. Waits
    /// until ssoxy is in front again and takes the terminal back: a `fg` of a job that runs in the
    /// background sends it no SIGCONT in zsh and macOS's bash 3.2. False once the terminal is gone.
    fn back_in_front(size: &Size) -> bool {
        loop {
            std::thread::sleep(AWAY);
            // SAFETY: plain calls with no pointers.
            match unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) } {
                -1 => return false,
                front if front == unsafe { libc::getpgrp() } => break,
                _ => {}
            }
        }
        take_back(size);
        true
    }

    /// The command's own pseudo-terminal, once it runs there.
    pub(super) struct Own {
        keys: File,
        size: std::sync::Arc<Size>,
    }

    impl Own {
        pub(super) fn new(keys: File, size: Size) -> Self {
            let size = std::sync::Arc::new(size);
            Self { keys, size }
        }

        /// Makes the user's terminal raw: what is typed there waits for [`Own::pass_keys`].
        pub(super) fn start(&self) -> std::io::Result<()> {
            raw()
        }

        /// Passes on what is typed on the user's terminal, once the command is in front of its
        /// own. From the background, after a `bg`, a read fails with EIO, SIGTTIN blocked, where
        /// it would stop ssoxy and the command's output with it: the keys then wait until ssoxy
        /// is in front again.
        pub(super) fn pass_keys(&self) -> std::io::Result<()> {
            let mut typed = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
            let mut keys = self.keys.try_clone()?;
            let size = self.size.clone();
            std::thread::spawn(move || {
                block(libc::SIGTTIN);
                let mut buf = [0; 4096];
                loop {
                    match typed.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if keys.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                            if !back_in_front(&size) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
            Ok(())
        }

        /// The user's terminal changed size: the command's follows, and the kernel tells it.
        pub(super) fn resize(&self) {
            self.size.copy();
        }

        /// ssoxy goes on: see [`take_back`].
        pub(super) fn continued(&self) {
            take_back(&self.size);
        }

        /// The command, run by `leader`, stopped: ssoxy puts the user's terminal back and stops
        /// its own job, as the terminal's Ctrl-Z would have, such as a script that runs ssoxy.
        /// Once continued, in front or not, the command goes on. `cont` hears of SIGCONT.
        pub(super) async fn stop(
            &self,
            leader: libc::pid_t,
            mut cont: Option<&mut tokio::signal::unix::Signal>,
        ) {
            use tokio::time::{Duration, timeout};
            // The keys' thread doesn't make the terminal raw again before the stop.
            put_back(Terminal::Stopping);
            // Only a continue from this stop on counts.
            if let Some(cont) = cont.as_mut() {
                while let Ok(Some(())) = timeout(Duration::ZERO, cont.recv()).await {}
            }
            // Sent once: macOS stops the sender inside kill(), and a second stop would take a
            // second `fg`. Linux may stop ssoxy only after kill() returns, through another thread,
            // so ssoxy waits for the continue. SIGTSTP's default action, which ssoxy keeps here,
            // stops the job unless no shell could continue it: the kernel then lets it pass, and
            // the command goes on, as it would in that job without ssoxy.
            // SAFETY: a plain call with no pointers.
            unsafe { libc::kill(0, libc::SIGTSTP) };
            if let Some(cont) = cont {
                let _ = timeout(STOPPING, cont.recv()).await;
            }
            {
                let mut terminal = terminal();
                if let Terminal::Stopping = *terminal {
                    *terminal = Terminal::Untouched;
                }
            }
            self.continued();
            // SAFETY: as above; `leader` is ssoxy's child, stopped, so not reaped.
            unsafe { libc::kill(leader, libc::SIGCONT) };
        }
    }

    /// The command, for [`pass_on`].
    static COMMAND: AtomicI32 = AtomicI32::new(0);

    extern "C" fn pass_on(signal: libc::c_int) {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(COMMAND.load(Ordering::Relaxed), signal) };
    }

    /// Run in the child ssoxy forks for the command, before the exec: makes it a session leader
    /// with the pseudo-terminal, its stdin, as the controlling terminal, then forks the command as
    /// a job of its own in that session, in the terminal's foreground, as a shell would. The
    /// leader stays to wait on it ([`wait_on`]): a job whose parent is in another session, as
    /// ssoxy is, is orphaned, and the kernel ignores a Ctrl-Z for it.
    ///
    /// Only async-signal-safe calls: the child of a multi-threaded process.
    pub(super) fn lead() -> std::io::Result<()> {
        // SAFETY: plain calls with no pointers but the sigset, which sigemptyset initializes.
        unsafe {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let leader = libc::getpid();
            match libc::fork() {
                -1 => Err(std::io::Error::last_os_error()),
                0 => {
                    libc::setpgid(0, 0);
                    // A process in the background, as the command is until this, gets SIGTTOU for
                    // taking the foreground, unless it blocks it.
                    let mut ttou = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
                    libc::sigemptyset(ttou.as_mut_ptr());
                    libc::sigaddset(ttou.as_mut_ptr(), libc::SIGTTOU);
                    libc::sigprocmask(libc::SIG_BLOCK, ttou.as_ptr(), std::ptr::null_mut());
                    let front = libc::tcsetpgrp(0, libc::getpid());
                    libc::sigprocmask(libc::SIG_UNBLOCK, ttou.as_ptr(), std::ptr::null_mut());
                    if front < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // Killed with the leader, which is killed with ssoxy (`build_child`).
                    #[cfg(target_os = "linux")]
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                        || libc::getppid() != leader
                    {
                        return Err(std::io::ErrorKind::Other.into());
                    }
                    #[cfg(not(target_os = "linux"))]
                    let _ = leader;
                    Ok(())
                }
                command => wait_on(command),
            }
        }
    }

    /// The session leader's life: it passes the signals ssoxy stops the command with on to it,
    /// stops when the command stops, for ssoxy to see, continues the command once ssoxy continues
    /// it, and ends as the command ends, by the same signal or with the same code.
    ///
    /// # Safety
    ///
    /// Only in the child [`lead`] runs in, which never execs.
    unsafe fn wait_on(command: libc::pid_t) -> ! {
        COMMAND.store(command, Ordering::Relaxed);
        // SAFETY: async-signal-safe calls; `pass_on` is one too, and `status` and the rlimit are
        // valid for the calls that write and read them.
        unsafe {
            for signal in 1..32 {
                libc::signal(signal, libc::SIG_DFL);
            }
            for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
                let pass_on = pass_on as extern "C" fn(libc::c_int);
                libc::signal(signal, pass_on as libc::sighandler_t);
            }
            // The pipe std reports a failed exec through is the command's to close; holding it,
            // the leader would keep ssoxy's spawn waiting.
            close_from(3);
            loop {
                let mut status = 0;
                if libc::waitpid(command, &mut status, libc::WUNTRACED) < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    libc::_exit(1);
                }
                if libc::WIFSTOPPED(status) {
                    libc::kill(libc::getpid(), libc::SIGSTOP);
                    libc::killpg(command, libc::SIGCONT);
                } else if libc::WIFSIGNALED(status) {
                    let signal = libc::WTERMSIG(status);
                    // Not a core file of this process's for the command's crash.
                    let none = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    libc::setrlimit(libc::RLIMIT_CORE, &none);
                    libc::signal(signal, libc::SIG_DFL);
                    libc::kill(libc::getpid(), signal);
                    libc::_exit(128 + signal);
                } else {
                    libc::_exit(libc::WEXITSTATUS(status));
                }
            }
        }
    }

    /// Closes every fd from `first` on.
    ///
    /// # Safety
    ///
    /// Nothing may use those fds afterwards.
    unsafe fn close_from(first: libc::c_int) {
        // SAFETY: plain calls; `limit` is valid for getrlimit to fill.
        unsafe {
            #[cfg(target_os = "linux")]
            if libc::syscall(libc::SYS_close_range, first, libc::c_uint::MAX, 0) == 0 {
                return;
            }
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            let last = match libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) {
                0 => limit.rlim_cur.min(1 << 16) as libc::c_int,
                _ => 1024,
            };
            for fd in first..last {
                libc::close(fd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Rewrite, to_server};
    use url::Url;

    fn sent(input: &str) -> String {
        let back = Rewrite::back(
            &Url::parse("https://app.test").unwrap(),
            "http://127.0.0.1:5555",
        );
        let mut got = Vec::new();
        to_server(input.as_bytes(), &mut got, &back);
        String::from_utf8(got).unwrap()
    }

    #[test]
    fn through_the_tunnel_the_site_s_urls_go_back_as_they_are() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let back = |argv: &[&str]| {
            let all = ["t", "https://app.test", "--mcp"].iter().chain(argv);
            super::back_to(&Cli::try_parse_from(all).unwrap().run, "http://127.0.0.1:5")
        };
        let local = Some("http://127.0.0.1:5".to_string());
        assert_eq!(back(&["--env", "U={url}", "--", "x"]), local);
        assert_eq!(back(&["--", "x", "{url}"]), local);
        let forward = Some("http://ssoxy.invalid".to_string());
        assert_eq!(back(&["--env", "HTTP_PROXY={proxy}", "--", "x"]), forward);
        assert_eq!(
            back(&["--env", "HTTPS_PROXY={proxy}", "--env", "C={ca}", "--", "x"]),
            None
        );
        // Scrapy needs no {ca}, and Windows' curl takes it only in its arguments.
        assert_eq!(back(&["--env", "https_proxy={proxy}", "--", "x"]), None);
        assert_eq!(
            back(&["--env", "P={proxy}", "--", "x", "--ca", "{ca}"]),
            None
        );
    }

    /// The host's messages, a line each, the last one too, name the site's URLs back as the
    /// address the command was given.
    #[test]
    fn maps_back_what_an_mcp_host_sends() {
        let call = r#"{"jsonrpc":"2.0","id":1,"params":{"uri":"https://app.test/x"}}"#;
        let back = call.replace("https://app.test", "http://127.0.0.1:5555");
        assert_eq!(sent(&format!("{call}\n{call}")), format!("{back}\n{back}"));
        assert_eq!(sent(""), "");
    }

    #[cfg(unix)]
    mod pty {
        use super::super::pty;
        use std::io::{IsTerminal, Read, Write};

        /// The command sees a terminal, and its bytes come out as it wrote them: no `\r` added
        /// before `\n`, which the real terminal adds itself.
        #[test]
        fn a_pseudo_terminal_for_output_passes_bytes_as_written() {
            let mut pty = pty::open(-1, false).unwrap();
            let mut command = std::fs::File::from(pty.slave);
            assert!(command.is_terminal());
            let written = b"a\nb\r\nhttp://127.0.0.1:1\n";
            command.write_all(written).unwrap();
            let mut got = vec![0; written.len()];
            pty.master.read_exact(&mut got).unwrap();
            assert_eq!(got, written);
        }
    }
}
