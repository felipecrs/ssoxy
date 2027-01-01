//! Core run entry points: validate, start the proxy, spawn the child, propagate the exit code.
//! `ssoxy` parses its CLI, builds the method's [`CookieSource`] and hands off here.
use crate::{
    ask,
    code::Code,
    config::RunArgs,
    cookie::{CookieSource, Found, NoCookies, NotConnected, NotReady, anonymous_note},
    expiry::login,
    notify,
    output::{self, Json, Report},
    proxy, rewrite,
    upstream::{CookieReplayUpstream, Refresh, Upstream},
};
use anyhow::{Context, Result};
use std::io::IsTerminal;
use std::process::{ExitCode, ExitStatus};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long the child gets to exit once ssoxy is asked to stop, before ssoxy kills it. It must end
/// before the host's SIGKILL reaches ssoxy, which would leave the child running on macOS. The MCP
/// SDKs' `close()` sends SIGKILL 2 s after SIGTERM, and the TypeScript SDK's version-negotiation
/// probe (`versionNegotiation: 'auto'`, since v2.4.0) only 1 s after it.
const STOP_GRACE: Duration = Duration::from_millis(900);

/// The child's exit code when it does not fit the `u8` that [`ExitCode`] holds: Windows codes are 32
/// bits, such as an NTSTATUS after a crash. [`exit`] passes it on whole.
static WIDE_CODE: OnceLock<i32> = OnceLock::new();

/// Set when the command died of a Ctrl-C in ssoxy's terminal; one that caught it and exited keeps
/// its code. True when the Ctrl-C reached the command alone, on a terminal of its own, and still
/// has to reach the rest of ssoxy's job, such as a script that runs ssoxy. Unix only: on Windows
/// every process on the console gets the Ctrl-C, the shell too, so no shell reads it from an exit
/// status.
/// shortcut: a `kill -INT` sent to the command itself, not to ssoxy, counts as a typed Ctrl-C; tell
/// them apart by the keys ssoxy passed on if a script ever does that.
#[cfg(unix)]
static INTERRUPTED: OnceLock<bool> = OnceLock::new();

/// ssoxy's exit: the command's own code, or for an error the message on stderr and 70. The
/// error's first line also goes to the desktop when notifications are on, since an MCP host hides
/// stderr and the user would otherwise not learn why their server stopped. Either way it first lets
/// the notifications still pending reach the desktop (see [`notify::flush`]). When the command died
/// of a terminal's Ctrl-C ([`INTERRUPTED`]), ssoxy then dies of SIGINT itself, with its job.
pub fn exit(result: Result<u8>) -> ExitCode {
    exit_as(result, Json::default(), |e| Report {
        error: serde_json::json!({"code": Code::Other, "message": format!("{e:#}")}),
        warnings: Vec::new(),
        text: format!("{e:#}"),
        code: Code::Other.exit_code(),
    })
}

/// [`exit`] for a command that prints data: `report` tells an error's `error` object, its text and
/// its exit code (ADR 0038). With `--json` the object goes to stdout as the contract's envelope;
/// the text goes to stderr either way.
pub fn exit_as(
    result: Result<u8>,
    json: Json,
    report: impl FnOnce(&anyhow::Error) -> Report,
) -> ExitCode {
    let code = match result {
        Ok(code) => code,
        Err(e) => {
            let r = report(&e);
            output::emit_error(json, &r.error, &r.warnings);
            eprintln!("ssoxy: {}", r.text);
            r.warnings.iter().for_each(|w| eprintln!("ssoxy: {w}"));
            notify::desktop("stopped", &notify::first_line(&e));
            r.code
        }
    };
    notify::flush();
    // A shell running ssoxy stops its script only if ssoxy dies of the SIGINT too; an exit status
    // tells it the command handled the Ctrl-C (bash's "wait and cooperative exit").
    #[cfg(unix)]
    if let Some(&job) = INTERRUPTED.get() {
        // SAFETY: plain calls with no pointers. raise(3) delivers the signal to this thread before
        // it returns, and its default action ends the process.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            if job {
                libc::kill(0, libc::SIGINT);
            }
            libc::raise(libc::SIGINT);
        }
    }
    match WIDE_CODE.get() {
        // 1 is what [`exit_code`] returned in its place.
        Some(&wide) if code == 1 => std::process::exit(wide),
        _ => ExitCode::from(code),
    }
}

/// The tokio runtime ssoxy runs its async work on.
pub fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}

const MEANWHILE: &str = "The command runs meanwhile, and its requests get 401 until ssoxy reads \
                         your session; no restart needed.";

/// The notice for a user who must sign in before the first request can work, when no dialog can
/// guide them. The error's first line says how to log in for this method (in which browser or
/// window, and whether to quit or close it after).
fn signed_out_notice(why: &anyhow::Error, args: &RunArgs) -> String {
    let opened = if args.no_open {
        ""
    } else {
        " ssoxy opened the login page."
    };
    format!("{}{opened} {MEANWHILE}", notify::first_line(why))
}

/// What every run sets up first: how it notifies and asks, and whether it opens login pages.
fn init(args: &RunArgs) {
    notify::init(args.notify);
    ask::init(args.ask);
    if args.no_open {
        crate::browser::hold();
    }
}

/// Run a command against a loopback proxy that replays the cookies `source` supplies. The startup
/// read prints which profile was used and the cookie names (never values); with no session it
/// opens the login page and starts the command anyway, unless the source says not to, and with the
/// source's browser not running ([`NotReady`]) it starts the command and opens nothing. Returns the
/// process exit code.
pub async fn run_with_cookie_source(
    mut args: RunArgs,
    source: Arc<dyn CookieSource>,
) -> Result<u8> {
    init(&args);
    // Loading the login page sends the session there, so `limits` holds for it too (ADR 0092):
    // where it refuses, ssoxy opens nothing and only says the address. After `init`, which takes
    // `--no-open` itself to mean no window at all.
    let login_url = args.login_url.as_ref().unwrap_or(&args.target);
    args.no_open |= args.limits.check("GET", login_url).is_err();
    // Fail before touching any cookie if the command would never reach the proxy.
    ensure_target_reachable(&args)?;

    let target = args.target.clone();
    let origin = target.origin().ascii_serialization();

    // The hidden --seed-cookie test hook stands in for the real source (no browser read).
    #[cfg(feature = "test-hooks")]
    let seeded = !args.seed_cookie.is_empty();
    #[cfg(not(feature = "test-hooks"))]
    let seeded = false;
    #[cfg(feature = "test-hooks")]
    let source: Arc<dyn CookieSource> = if seeded {
        Arc::new(SeedSource(args.seed_cookie.clone()))
    } else {
        source
    };

    // Seed the jar once. When the user is simply not logged in, open the login page and start
    // anyway with an empty jar: the proxy answers 401 without contacting the site until a re-read
    // finds the session, so an MCP host keeps the server instead of marking it failed. Any other
    // failure (a locked store, a keychain prompt, an unknown profile) needs a fix the login page
    // does not bring, so it stops ssoxy here.
    // With dialogs on, the proxy guides a signed-out user once it runs; this is the notice for a
    // dialog that could not show. A source whose browser is not running yet starts the jar empty
    // as well, and so does one that reads on the first request instead, as every shim does: a
    // `tool --help` through one should read nothing and ask nothing.
    if !seeded && (args.read_on_request || !source.read_at_start()) {
        if !args.quiet {
            eprintln!("ssoxy: reads the session for {origin} on the first request that needs it");
        }
        let upstream = CookieReplayUpstream::new(target, Vec::new(), source)?
            .in_state_dir(args.state_dir.clone())
            .quiet(args.quiet)
            .sapisid_origin(args.sapisid_origin.clone());
        return serve(args, upstream.started(None).await, None).await;
    }
    let mut sign_in = None;
    let mut startup = None;
    let mut unreachable = None;
    let seed = {
        // A command waits for the user's Allow in the extension where somebody can be asked, as
        // `ssoxy web` does; `--ask never` stops it, as scripts and agents say (ADR 0049).
        let attended = args.ask != ask::Ask::Never && ask::attended();
        let loaded = crate::allow::load_waiting(&source, &target, attended).await;
        match loaded {
            Ok(found) => {
                if !seeded && !args.quiet {
                    for line in sending_lines(&found, &origin, source.reports_flags()) {
                        eprintln!("{line}");
                    }
                }
                found.cookies
            }
            // For `mcp` too: its bridge answers the host's `initialize` itself while signed out
            // (ADR 0014), so the host doesn't stop ssoxy, and the dialog with it.
            Err(e) if e.is::<NoCookies>() && source.start_logged_out() && ask::available() => {
                eprintln!("ssoxy: {e:#}. {MEANWHILE}");
                sign_in = Some(signed_out_notice(&e, &args));
                Vec::new()
            }
            Err(e) if e.is::<NoCookies>() => {
                let login_url = args.login_url.clone().unwrap_or_else(|| target.clone());
                // The source says "Log in to" the URL it read the session for. `mcp` reads it
                // for the endpoint, which is no page to log in on. Only that phrase changes: the
                // message can name the URL for another reason, such as where capture looked.
                let e: anyhow::Error = NoCookies(format!("{e:#}").replace(
                    &format!("Log in to {target}"),
                    &format!("Log in to {login_url}"),
                ))
                .into();
                let first =
                    login::open_once(&target, args.state_dir.as_deref(), args.no_open, || {
                        source.open_login(&login_url)
                    });
                if !source.start_logged_out() {
                    return Err(e);
                }
                eprintln!("ssoxy: {e:#}. {MEANWHILE}");
                // One notification however many wrappers start logged out together, as for an
                // expiry.
                if first {
                    notify::desktop("needs you to log in", &signed_out_notice(&e, &args));
                }
                Vec::new()
            }
            // The browser is not running yet, as when ssoxy starts with the desktop session before
            // it. Logging in is not the fix, so open nothing: a request reads again, and until the
            // browser is up its 401 says to start it.
            Err(e)
                if e.is::<NotReady>()
                    || e.downcast_ref::<NotConnected>().is_some_and(|n| !n.stops) =>
            {
                eprintln!("ssoxy: {e:#}. {MEANWHILE}");
                // What to do, not the source's own words (a path, the OS's error), which are on
                // stderr above: the 401 and the notification carry the first.
                unreachable = e.downcast_ref::<NotConnected>().map(|n| n.ask.clone());
                let said = unreachable
                    .clone()
                    .unwrap_or_else(|| notify::first_line(&e));
                startup = Some(Refresh::Failed(said));
                Vec::new()
            }
            Err(e) => return Err(e),
        }
    };

    let mut upstream = CookieReplayUpstream::new(target, seed, source)?
        .in_state_dir(args.state_dir.clone())
        .quiet(args.quiet)
        .sapisid_origin(args.sapisid_origin.clone());
    if let Some(outcome) = startup {
        upstream = upstream.started(Some(outcome)).await;
    }
    if let Some(ask) = unreachable {
        upstream = upstream.unreachable_at_start(ask);
    }
    serve(args, upstream, sign_in).await
}

/// What ssoxy prints at start about the session it read: the cookies it sends, by name, what the
/// read warned of, and the note of ADR 0053 when none looks like a login.
fn sending_lines(found: &Found, origin: &str, flags: bool) -> Vec<String> {
    let names: Vec<_> = found.cookies.iter().map(|c| c.name.as_str()).collect();
    let sending = format!(
        "ssoxy: sending {} cookie(s) from {} to {origin}: {}",
        names.len(),
        found.profile,
        names.join(", ")
    );
    let note = anonymous_note(origin, &found.cookies, flags);
    let warnings = found.warnings.iter().cloned().chain(note);
    [sending]
        .into_iter()
        .chain(warnings.map(|w| format!("ssoxy: {w}")))
        .collect()
}

/// Start the proxy, spawn the child pointed at it, and wait for it to exit or for a shutdown signal.
/// With `sign_in`, the user is signed out: the proxy guides them, with that notice for a dialog that
/// could not show.
async fn serve<U: Upstream>(mut args: RunArgs, upstream: U, sign_in: Option<String>) -> Result<u8> {
    let _dialogs = ask::CloseOnDrop;
    // An MCP host talks to its server over a pipe; a person types into a terminal and reads why the
    // command waits on stderr. A shell completion keeps the terminal as input but hides stderr.
    args.terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let secret = random_secret();
    let proxy = proxy::start(&args, upstream, secret.clone()).await?;
    if let Some(fallback) = sign_in {
        proxy.sign_in(fallback);
    }
    let local_url = format!("http://127.0.0.1:{}", proxy.port);

    // Listen before the child exists: a signal that lands right after the spawn would otherwise
    // kill ssoxy with its default action and leave the child running.
    let mut shutdown = Shutdown::listen()?;
    let (own, _) = split_typed(&args);
    let wants_ca = own
        .iter()
        .chain(args.env.iter().map(|(_, v)| v))
        .any(|v| v.contains(CA));
    let ca = wants_ca.then(|| proxy.ca_file()).transpose()?;
    let mut cmd = build_child(&args, &local_url, &secret, ca.as_ref().map(|f| f.path()));
    // What the command prints, logs or answers names the site, not ssoxy's local address.
    let mut relay = rewrite::relay(&args, &local_url, &mut cmd);
    #[cfg(unix)]
    let own_terminal = relay.own_terminal();
    #[cfg(windows)]
    let own_terminal = false;
    let spawned = cmd.spawn();
    // The command holds its ends of the relay's pipes now: without ssoxy's copies, the relay sees
    // them close when it exits.
    drop(cmd);
    let mut child = spawned.map_err(|e| spawn_error(&args.command[0], e))?;
    relay.started(child.id());
    #[cfg(windows)]
    let job = kill_on_exit(&child);

    // Wait for the child to exit, or for Ctrl-C/SIGTERM to stop it.
    let (status, stopped) = tokio::select! {
        status = child.wait() => (status.context("waiting on child")?, false),
        signal = shutdown.recv() => {
            (stop(&mut child, signal, &mut shutdown, own_terminal).await?, true)
        }
    };
    // Whoever reads ssoxy's output may stop reading it and keep it open, as an MCP host that stops
    // its server can. A stop signal, before the command exited or after, leaves what the command
    // last wrote STOP_GRACE to go out. Either way the user's terminal is as it was after this.
    {
        let mut finish = std::pin::pin!(relay.finish());
        let signalled = stopped
            || tokio::select! {
                () = &mut finish => false,
                _ = shutdown.recv() => true,
            };
        if signalled {
            let _ = tokio::time::timeout(STOP_GRACE, finish).await;
        }
    }
    // The child exited on its own: on Windows ssoxy only ever waits for it (see `stop`).
    #[cfg(windows)]
    job.release();
    // Checked here, not in `stop`: the command can die of the Ctrl-C before ssoxy takes it. On a
    // terminal of its own, a SIGINT that ssoxy got came from elsewhere, and reached the command
    // alone.
    #[cfg(unix)]
    if std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGINT)
        && from_terminal(libc::SIGINT)
    {
        let _ = INTERRUPTED.set(own_terminal && !stopped);
    }
    Ok(exit_code(status))
}

/// Stop the child after ssoxy got `signal`. A Ctrl-C from the terminal reached the child too
/// ([`from_terminal`]), so ssoxy waits for it, however long its cleanup takes, as the terminal
/// would without ssoxy, through more Ctrl-Cs. Any other signal, then or now, such as the SIGTERM
/// MCP hosts stop a stdio server with, ssoxy passes on, gives the child [`STOP_GRACE`] to exit,
/// then kills it. On its `own_terminal`, the command gets the terminal's Ctrl-C there, and not
/// through ssoxy.
async fn stop(
    child: &mut tokio::process::Child,
    mut signal: Signal,
    shutdown: &mut Shutdown,
    own_terminal: bool,
) -> Result<ExitStatus> {
    while !own_terminal && from_terminal(signal) {
        tokio::select! {
            status = child.wait() => return status.context("waiting on child after Ctrl-C"),
            next = shutdown.recv() => signal = next,
        }
    }
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: kill(2) takes no pointers. The pid is our own child, not reaped yet (id() is
        // Some until wait() reaps it), so it cannot name another process.
        unsafe { libc::kill(pid as libc::pid_t, signal) };
        // The session's leader stops with the command, as on a Ctrl-Z, and passes the signal on
        // only once continued: a `kill %1` continues ssoxy's job, not the command's.
        if own_terminal {
            // SAFETY: as above.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGCONT) };
        }
    }
    if let Ok(status) = tokio::time::timeout(STOP_GRACE, child.wait()).await {
        return status.context("waiting on child after signal");
    }
    let _ = child.start_kill();
    child
        .wait()
        .await
        .context("waiting on child after killing it")
}

/// Whether `signal` is a Ctrl-C the terminal sent to its whole foreground process group, the child
/// included: a SIGINT while ssoxy is in the foreground of a terminal that turns Ctrl-C into one.
/// ssoxy does not pass that on, since a second SIGINT makes some programs quit at once.
/// shortcut: a `kill -INT` from elsewhere at that moment looks the same, and ssoxy then waits for a
/// child that never got it, until the child exits or a SIGTERM comes; tell them apart if a
/// supervisor does that.
#[cfg(unix)]
fn from_terminal(signal: Signal) -> bool {
    use std::os::fd::AsRawFd;
    if signal != libc::SIGINT {
        return false;
    }
    let Ok(tty) = std::fs::File::open("/dev/tty") else {
        return false;
    };
    let fd = tty.as_raw_fd();
    let mut term = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `fd` stays open for these calls, and `term` is read only once tcgetattr filled it.
    unsafe {
        libc::tcgetpgrp(fd) == libc::getpgrp()
            && libc::tcgetattr(fd, term.as_mut_ptr()) == 0
            && term.assume_init().c_lflag & libc::ISIG != 0
    }
}

/// On Windows only the console's Ctrl-C stops ssoxy, and every process on the console gets it.
#[cfg(windows)]
fn from_terminal((): Signal) -> bool {
    true
}

/// Put the child in a job object that Windows kills when ssoxy exits, however it exits: an MCP host
/// that stops ssoxy with TerminateProcess would otherwise leave the child, and everything it
/// started, running. Best effort: without the job the run goes on as before.
/// shortcut: the child joins the job just after it starts, so a grandchild it spawns in that first
/// moment stays outside; spawn suspended if that ever matters.
#[cfg(windows)]
pub(crate) fn kill_on_exit(child: &tokio::process::Child) -> Job {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    let Some(process) = child.raw_handle() else {
        return Job(None);
    };
    // SAFETY: the new handle goes straight to an OwnedHandle, and `process` is the live child's
    // handle, which `child` keeps open.
    let joined = unsafe {
        CreateJobObjectW(None, windows::core::PCWSTR::null()).and_then(|job| {
            let job = OwnedHandle::from_raw_handle(job.0);
            Job::limit(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(process))?;
            Ok(job)
        })
    };
    match joined {
        Ok(job) => Job(Some(job)),
        Err(e) => {
            eprintln!("ssoxy: could not tie the command to ssoxy's lifetime: {e}");
            Job(None)
        }
    }
}

/// The job [`kill_on_exit`] put the child in. Closing it, when it drops or when ssoxy exits, kills
/// everything still in it, unless [`Job::release`] ran first.
#[cfg(windows)]
pub(crate) struct Job(Option<std::os::windows::io::OwnedHandle>);

#[cfg(windows)]
impl Job {
    /// The child exited on its own: what it started and left running, such as a browser a CLI
    /// opened to log in, outlives ssoxy, as it outlives the child without ssoxy.
    pub(crate) fn release(&self) {
        use windows::Win32::System::JobObjects::JOB_OBJECT_LIMIT;
        if let Some(job) = &self.0
            && let Err(e) = Self::limit(job, JOB_OBJECT_LIMIT(0))
        {
            eprintln!("ssoxy: could not leave what the command started running: {e}");
        }
    }

    fn limit(
        job: &std::os::windows::io::OwnedHandle,
        flags: windows::Win32::System::JobObjects::JOB_OBJECT_LIMIT,
    ) -> windows::core::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `limits` outlives the call that reads it, with its size passed alongside, and
        // `job` is open.
        unsafe {
            SetInformationJobObject(
                HANDLE(job.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        }
    }
}

/// Holds this process to `bytes` of memory, so that the reader of a hostile file dies instead of
/// taking the machine's. Best effort, and nothing on macOS, which does not enforce `RLIMIT_AS`.
pub fn cap_memory(bytes: usize) {
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limits.ProcessMemoryLimit = bytes;
        // SAFETY: the new handle goes straight to an OwnedHandle; `limits` outlives the call that
        // reads it, with its size passed alongside; the current process's handle is always valid.
        // The limit holds after the handle closes, while the process is in the job.
        let _ = unsafe {
            CreateJobObjectW(None, windows::core::PCWSTR::null()).and_then(|job| {
                let job = OwnedHandle::from_raw_handle(job.0);
                let handle = HANDLE(job.as_raw_handle());
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )?;
                AssignProcessToJobObject(handle, GetCurrentProcess())
            })
        };
    }
    #[cfg(target_os = "linux")]
    {
        let limit = libc::rlimit {
            rlim_cur: bytes as libc::rlim_t,
            rlim_max: bytes as libc::rlim_t,
        };
        // SAFETY: `limit` outlives the call that reads it.
        unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) };
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = bytes;
}

/// Why the command did not start, with the fix first since a notification shows only that.
fn spawn_error(program: &str, e: std::io::Error) -> anyhow::Error {
    if e.kind() != std::io::ErrorKind::NotFound {
        return anyhow::Error::new(e).context(format!("could not start {program}"));
    }
    // On Unix NotFound also means a script's `#!` interpreter is missing.
    let interpreter = if cfg!(windows) {
        ""
    } else {
        ", or the interpreter its #! line names"
    };
    // A name with a folder in it was not looked up on PATH.
    if std::path::Path::new(program).components().count() > 1 {
        return anyhow::anyhow!("could not find {program}{interpreter}: check the path");
    }
    let kinds = if cfg!(windows) {
        " (.exe, .cmd or .bat)"
    } else {
        ""
    };
    anyhow::anyhow!(
        "could not find {program}{kinds} on PATH{interpreter}: install it or give its full path; \
         MCP hosts start it without your terminal's PATH, see \
         https://ssoxy.felipecrs.com/guides/install-tools/"
    )
}

/// What to start for the command's first word. Windows looks a bare name up as `<name>.exe` only,
/// so `npx` would not start although `npx.cmd` runs in a shell. Look it up on the command's `PATH`
/// as a shim does (ADR 0035): with the extensions of `PATHEXT` that a process can start, `.bat` and
/// `.cmd` through `cmd.exe`, which Rust's `Command` quotes safely or refuses. A name that is not
/// there goes on as it is, for the system's own lookup.
fn program(args: &RunArgs) -> std::ffi::OsString {
    let name = &args.command[0];
    #[cfg(windows)]
    if let Some(path) = child_var(args, "PATH")
        && let Some(found) = crate::shim::find_program(name, path.as_ref())
    {
        return found.into_os_string();
    }
    name.into()
}

/// Fail before starting the command if it could never use the proxy: an argument has [`TOKEN`] or
/// [`PROXY`], or [`URL`] appears in neither the command's arguments nor any --env value, or no
/// --env value has [`TOKEN`] to give the command the per-run secret; [`PROXY`] in an --env value
/// stands for both. A shim's typed arguments don't count. Public so a method that must touch the
/// browser before [`run`] (the browser backend opens a consented connection first) can bail on a
/// misconfigured command before prompting the user.
pub fn ensure_target_reachable(args: &RunArgs) -> Result<()> {
    let (own, _) = split_typed(args);
    if let Some(secret) = [TOKEN, PROXY]
        .into_iter()
        .find(|p| own.iter().any(|a| a.contains(p)))
    {
        crate::bail_usage!(
            "{secret} can't go in the command's arguments: pass it through --env, or rename the \
             command's own variable if it's template syntax, such as curl's {{{{token}}}}\nother \
             users on the machine can read a command's arguments, so ssoxy puts its token only in \
             the environment"
        );
    }
    let proxied = args.env.iter().any(|(_, v)| v.contains(PROXY));
    let mut values = own.iter().chain(args.env.iter().map(|(_, v)| v));
    if !proxied && !values.any(|s| s.contains(URL)) {
        // The fix first: a notification shows only the first line.
        crate::bail_usage!(
            "put {{url}} where the command takes the site's URL, such as `--env 'APP_URL={{url}}'` \
             or `-- some-tool --url '{{url}}/api'`, quoted for PowerShell and fish\nno argument or \
             --env value has {{url}}, which ssoxy replaces with its proxy's URL; the site's own URL \
             would bypass the proxy"
        );
    }
    if !proxied && !args.env.iter().any(|(_, v)| v.contains(TOKEN)) {
        crate::bail_usage!(
            "put {{token}} in an --env value, such as `--env 'API_TOKEN={{token}}'`, quoted for \
             PowerShell and fish\nthe command must send ssoxy's per-run token on every request, and \
             no --env value has {{token}}, which ssoxy replaces with it"
        );
    }
    Ok(())
}

/// The command's arguments, split into those `run` fills in and the last `--verbatim-args`, which a
/// shim's user typed and which go as typed: a Mustache `{{url}}` there is the user's.
fn split_typed(args: &RunArgs) -> (&[String], &[String]) {
    let typed = args.command.len().saturating_sub(args.verbatim_args).max(1);
    (&args.command[1..typed], &args.command[typed..])
}

/// The placeholder for the per-run secret in --env values. Only there: the command's arguments are
/// visible to every user on the machine, its environment only to the user who runs it.
const TOKEN: &str = "{token}";

/// The placeholder for the proxy's URL, `http://127.0.0.1:<port>` with no trailing slash, in the
/// command's arguments and --env values.
pub(crate) const URL: &str = "{url}";

/// The placeholder for ssoxy as the command's HTTP proxy, `http://ssoxy:<secret>@127.0.0.1:<port>`,
/// in --env values only, since it holds the secret: for `HTTP_PROXY`, so a command that can't add a
/// header sends the secret in `Proxy-Authorization` and keeps `Authorization` for its own.
pub(crate) const PROXY: &str = "{proxy}";

/// The placeholder for the path of a PEM file with the per-run CA that signs the site's certificate
/// when the command reaches it over HTTPS through {proxy}, as in `NODE_EXTRA_CA_CERTS={ca}`.
pub(crate) const CA: &str = "{ca}";

/// The --seed-cookie test hook as a [`CookieSource`]: host-scope each `name=value` to the target.
#[cfg(feature = "test-hooks")]
struct SeedSource(Vec<String>);

#[cfg(feature = "test-hooks")]
impl CookieSource for SeedSource {
    fn load(&self, target: &url::Url) -> Result<crate::cookie::Found> {
        Ok(crate::cookie::Found {
            warnings: Vec::new(),
            profile: "seed cookies".to_string(),
            cookies: parse_seed_cookies(&self.0, target),
        })
    }

    fn reads_silently(&self) -> bool {
        true
    }
}

/// Parse `--seed-cookie name=value` into cookies host-scoped to the target (test/seed path).
#[cfg(feature = "test-hooks")]
fn parse_seed_cookies(specs: &[String], target: &url::Url) -> Vec<crate::cookie::Cookie> {
    let host = target.host_str().unwrap_or("localhost").to_string();
    let secure = target.scheme() == "https";
    specs
        .iter()
        .filter_map(|s| s.split_once('='))
        .map(|(name, value)| crate::cookie::Cookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: host.clone(),
            path: "/".to_string(),
            secure,
            http_only: false,
            expires: None,
            partition_key: None,
        })
        .collect()
}

fn build_child(
    args: &RunArgs,
    local_url: &str,
    secret: &str,
    ca: Option<&std::path::Path>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program(args));
    let (own, typed) = split_typed(args);
    let ca = ca.map(|p| p.to_string_lossy()).unwrap_or_default();
    for arg in own {
        cmd.arg(arg.replace(URL, local_url).replace(CA, &ca));
    }
    cmd.args(typed);
    let proxy = local_url.replacen("://", &format!("://ssoxy:{secret}@"), 1);
    let fill = |v: &str| {
        v.replace(PROXY, &proxy)
            .replace(URL, local_url)
            .replace(TOKEN, secret)
            .replace(CA, &ca)
    };
    for (k, v) in &args.env {
        cmd.env(k, fill(v));
    }
    for (k, v) in mirrored_proxies(&args.env) {
        cmd.env(k, fill(v));
    }
    cmd.envs(args.verbatim_env.iter().cloned());
    for (k, v) in loopback_no_proxy(|name| child_var(args, name)) {
        cmd.env(k, v);
    }
    #[cfg(target_os = "linux")]
    {
        // The kernel kills the child when the thread that spawned it exits. That is the main
        // thread, which `block_on` runs ssoxy on, so it means when ssoxy exits, even by SIGKILL.
        // macOS has no equivalent.
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: prctl(2) and getppid(2) are async-signal-safe, and nothing here allocates: the
        // child of a multi-threaded process may not call malloc before exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // ssoxy died before the prctl took effect. Nobody is left to read a message.
                if libc::getppid() != parent {
                    return Err(std::io::ErrorKind::Other.into());
                }
                Ok(())
            });
        }
    }
    cmd
}

/// `HTTP_PROXY` and `http_proxy`, for each spelling no --env sets, when an --env `http_proxy` in
/// any case has {proxy}, and the same for `https_proxy`. curl, Python and Node.js prefer the
/// lowercase name and Go the uppercase one, so a {proxy} in one spelling would hand the command's
/// requests, its own credentials included, to a proxy it inherits in the other. Nothing on
/// Windows, which has one variable whatever the case.
fn mirrored_proxies(env: &[(String, String)]) -> Vec<(&'static str, &str)> {
    let same = |k: &str, name: &str| k == name || (cfg!(windows) && k.eq_ignore_ascii_case(name));
    [["HTTP_PROXY", "http_proxy"], ["HTTPS_PROXY", "https_proxy"]]
        .into_iter()
        .flat_map(|names| {
            let value = env
                .iter()
                .rev()
                .find(|(k, v)| k.eq_ignore_ascii_case(names[1]) && v.contains(PROXY));
            names
                .into_iter()
                .filter(|&name| !env.iter().any(|(k, _)| same(k, name)))
                .filter_map(move |name| Some((name, value?.1.as_str())))
        })
        .collect()
}

/// The value the child gets for `name`: the last `--env` that sets it, else ssoxy's own.
fn child_var(args: &RunArgs, name: &str) -> Option<String> {
    // Windows environment names are case-insensitive.
    let same = |k: &str| k == name || (cfg!(windows) && k.eq_ignore_ascii_case(name));
    match args.env.iter().rev().find(|(k, _)| same(k)) {
        Some((_, v)) => Some(v.clone()),
        None => std::env::var(name).ok(),
    }
}

/// `NO_PROXY` and `no_proxy` with `127.0.0.1` and `localhost` added, so a child whose HTTP client
/// takes a proxy from `HTTP(S)_PROXY` or `ALL_PROXY` reaches the loopback proxy directly. Nothing
/// is added when none of those is set: Python reads the system proxy (Windows Internet settings,
/// macOS network settings) only when no `*_proxy` variable exists, so a lone `no_proxy` would turn
/// it off for every host. Each variable the child already gets keeps its list. When neither is
/// set both are, since clients differ in which one they read, and when both are set Python, Node
/// and curl prefer the lowercase one, so creating only the missing one would hide the user's list.
fn loopback_no_proxy(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    const PROXIES: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    if !PROXIES
        .iter()
        .any(|&n| get(n).is_some_and(|v| !v.is_empty()))
    {
        return Vec::new();
    }
    const NAMES: [&str; 2] = ["NO_PROXY", "no_proxy"];
    let set: Vec<_> = NAMES.iter().filter_map(|&n| Some((n, get(n)?))).collect();
    if set.is_empty() {
        return NAMES.map(|n| (n, "127.0.0.1,localhost".to_owned())).into();
    }
    set.into_iter()
        .map(|(n, list)| (n, with_loopback(&list)))
        .collect()
}

/// `list` with `127.0.0.1` and `localhost` appended where missing. A lone `*` already bypasses
/// every host, and curl and Python recognise it only as the whole value, so it stays as is.
fn with_loopback(list: &str) -> String {
    if list.trim() == "*" {
        return list.to_owned();
    }
    let mut out = list.trim_end_matches([',', ' ']).to_owned();
    for host in ["127.0.0.1", "localhost"] {
        if !list.split(',').any(|e| e.trim().eq_ignore_ascii_case(host)) {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(host);
        }
    }
    out
}

pub(crate) fn exit_code(status: std::process::ExitStatus) -> u8 {
    if let Some(code) = status.code() {
        // Only Windows codes can be wider; truncating them would make 256 a success.
        return u8::try_from(code).unwrap_or_else(|_| {
            let _ = WIDE_CODE.set(code);
            1
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128u8.wrapping_add(sig as u8);
        }
    }
    1
}

/// The signal that asked ssoxy to stop: its number on Unix; on Windows only Ctrl-C is caught.
#[cfg(unix)]
type Signal = libc::c_int;
#[cfg(windows)]
type Signal = ();

/// ssoxy's listeners for the signals that stop it, registered at once (tokio's `ctrl_c()` would
/// wait for its first poll) and kept until ssoxy exits. Without one, a console's Ctrl-C would run
/// Windows' default handler, which ends ssoxy and, through the job, the command mid-cleanup; and
/// a SIGTERM would be lost to tokio's handler, which stays installed.
pub(crate) struct Shutdown {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
}

impl Shutdown {
    pub(crate) fn listen() -> Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                int: signal(SignalKind::interrupt()).context("listening for SIGINT")?,
                term: signal(SignalKind::terminate()).context("listening for SIGTERM")?,
            })
        }
        #[cfg(windows)]
        {
            let ctrl_c = tokio::signal::windows::ctrl_c().context("listening for Ctrl-C")?;
            Ok(Self { ctrl_c })
        }
    }

    /// The next signal.
    pub(crate) async fn recv(&mut self) -> Signal {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.int.recv() => libc::SIGINT,
                _ = self.term.recv() => libc::SIGTERM,
            }
        }
        #[cfg(windows)]
        {
            self.ctrl_c.recv().await;
        }
    }
}

/// 256 random bits, in hex.
pub fn random_secret() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("OS RNG");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::{
        build_child, ensure_target_reachable, loopback_no_proxy, sending_lines, with_loopback,
    };
    use crate::cookie::{Cookie, CookieSource, Found};

    /// A source that gives only a tracker, with or without the flags a browser stores.
    struct Guest(bool);

    impl CookieSource for Guest {
        fn load(&self, target: &url::Url) -> anyhow::Result<Found> {
            Ok(Found {
                warnings: Vec::new(),
                profile: "test".into(),
                cookies: vec![Cookie {
                    name: "_ga".into(),
                    value: "never-printed".into(),
                    domain: target.host_str().unwrap().into(),
                    path: "/".into(),
                    secure: false,
                    http_only: false,
                    expires: None,
                    partition_key: None,
                }],
            })
        }

        fn reports_flags(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn the_start_up_lines_add_the_note_when_the_session_holds_no_login() {
        let target = url::Url::parse("https://app.test/").unwrap();
        for (flags, lines) in [(true, 2), (false, 1)] {
            let source = Guest(flags);
            let found = source.load(&target).unwrap();
            let said = sending_lines(&found, "https://app.test", source.reports_flags());
            assert_eq!(said.len(), lines, "{said:?}");
            assert_eq!(
                said[0],
                "ssoxy: sending 1 cookie(s) from test to https://app.test: _ga"
            );
            if flags {
                assert!(
                    said[1].starts_with("ssoxy: None of the 1 cookie(s)"),
                    "{said:?}"
                );
            }
            assert!(
                said.iter().all(|l| !l.contains("never-printed")),
                "{said:?}"
            );
        }
        // What the read warned of comes after the cookies line.
        let mut found = Guest(false).load(&target).unwrap();
        found.warnings.push("a folder was not listed".into());
        let said = sending_lines(&found, "https://app.test", false);
        assert_eq!(said[1], "ssoxy: a folder was not listed", "{said:?}");
    }

    /// The command is looked up on the `PATH` it will get: `tool.cmd` is found by `tool`, `.exe`
    /// before `.cmd` in the same folder, and the first folder wins. A name that isn't there goes on
    /// as typed, for the system's own lookup.
    #[cfg(windows)]
    #[test]
    fn a_bare_name_finds_a_cmd_script_on_the_commands_path() {
        use super::program;
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for (dir, file) in [
            (&first, "only-cmd.cmd"),
            (&first, "both.cmd"),
            (&first, "both.exe"),
            (&second, "both.cmd"),
            (&second, "second.bat"),
        ] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();
        let find = |name: &str| {
            let path = format!("PATH={}", path.to_str().unwrap());
            let args = run_args(&["https://app.test", "--env", &path, "--", name]);
            program(&args)
        };
        assert_eq!(find("only-cmd"), first.path().join("only-cmd.cmd"));
        assert_eq!(find("only-cmd.cmd"), first.path().join("only-cmd.cmd"));
        assert_eq!(find("both"), first.path().join("both.exe"));
        assert_eq!(find("second"), second.path().join("second.bat"));
        assert_eq!(find("nowhere"), "nowhere");
    }

    /// A command given with a folder was not looked up on `PATH`, so the error doesn't say so.
    #[test]
    fn a_missing_full_path_is_not_blamed_on_path() {
        let missing = |program| {
            let e = std::io::Error::from(std::io::ErrorKind::NotFound);
            super::spawn_error(program, e).to_string()
        };
        let by_name = missing("no-such-tool");
        assert!(by_name.contains("could not find no-such-tool"), "{by_name}");
        assert!(
            by_name.contains("on PATH") && by_name.contains("install-tools"),
            "{by_name}"
        );
        let by_path = missing(if cfg!(windows) {
            r"C:\no\such\tool.exe"
        } else {
            "/no/such/tool"
        });
        assert!(
            by_path.contains("check the path") && !by_path.contains("on PATH"),
            "{by_path}"
        );
    }

    /// `t <argv>` parsed as `run`'s arguments.
    fn run_args(argv: &[&str]) -> crate::config::RunArgs {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        Cli::try_parse_from(std::iter::once("t").chain(argv.iter().copied()))
            .unwrap()
            .run
    }

    /// `{ca}` becomes the CA file's path, in the arguments and --env values.
    #[test]
    fn the_ca_placeholder_names_the_file() {
        let args = run_args(&[
            "https://app.test",
            "--env",
            "C={ca}",
            "--",
            "x",
            "--cacert={ca}",
        ]);
        let cmd = build_child(&args, "http://127.0.0.1:1", "s", Some("/t/ca.pem".as_ref()));
        let env = cmd.as_std().get_envs().find(|(k, _)| *k == "C");
        assert_eq!(env.and_then(|(_, v)| v).unwrap(), "/t/ca.pem");
        let arg: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(arg, ["--cacert=/t/ca.pem"]);
    }

    /// Replaces only the placeholders: the site's own URL is left alone, and the token goes into
    /// --env values only, since the command's arguments are visible to every user.
    #[test]
    fn replaces_the_placeholders() {
        let headers = r#"VAULT_HEADERS={"Authorization":"Bearer {token}","X":"{token}"}"#;
        let args = run_args(&[
            "http://app.test",
            "--env",
            headers,
            "--env",
            "U={url}/x?t={token}&site=http://app.test",
            "--env",
            "HTTP_PROXY={proxy}",
            "--",
            "x",
            "{url}",
            "--api={url}/api/",
            "http://app.test",
            "{token}",
            "{proxy}",
        ]);
        let cmd = build_child(&args, "http://127.0.0.1:1", "s3cret", None);
        let env = |name: &str| {
            let v = cmd.as_std().get_envs().find(|(k, _)| *k == name);
            v.and_then(|(_, v)| Some(v?.to_str()?.to_owned()))
        };
        assert_eq!(
            env("VAULT_HEADERS").as_deref(),
            Some(r#"{"Authorization":"Bearer s3cret","X":"s3cret"}"#)
        );
        assert_eq!(
            env("U").as_deref(),
            Some("http://127.0.0.1:1/x?t=s3cret&site=http://app.test")
        );
        assert_eq!(
            env("HTTP_PROXY").as_deref(),
            Some("http://ssoxy:s3cret@127.0.0.1:1")
        );
        let argv: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(
            argv,
            [
                "http://127.0.0.1:1",
                "--api=http://127.0.0.1:1/api/",
                "http://app.test",
                "{token}",
                "{proxy}"
            ]
        );
    }

    #[test]
    fn needs_the_url_somewhere_and_the_token_in_an_env_value_only() {
        let fails = |argv: &[&str], start: &str| {
            let e = ensure_target_reachable(&run_args(argv)).unwrap_err();
            assert!(e.to_string().starts_with(start), "{argv:?}: {e}");
        };
        // The site's own URL no longer counts.
        let site = ["http://app.test", "--env", "T={token}", "--", "x"];
        fails(
            &[&site[..], &["http://app.test"]].concat(),
            "put {url} where",
        );
        fails(&["http://app.test", "--", "x", "{url}"], "put {token} in");
        // Other users on the machine can read the command's arguments.
        fails(
            &[&site[..], &["{url}", "--token={token}"]].concat(),
            "{token} can't go in the command's arguments: pass it through --env",
        );
        // {proxy} holds the token too.
        fails(
            &[
                "http://app.test",
                "--env",
                "P={proxy}",
                "--",
                "x",
                "{proxy}",
            ],
            "{proxy} can't go in the command's arguments: pass it through --env",
        );
        // A tool's own template syntax, such as curl's, gets its fix on the same first line.
        let curl = ["{url}", "--expand-user", "ssoxy:{{token}}"];
        let e = ensure_target_reachable(&run_args(&[&site[..], &curl].concat())).unwrap_err();
        let first = e.to_string().lines().next().unwrap().to_owned();
        assert!(first.ends_with("such as curl's {{token}}"), "{e}");
        for ok in [
            &["--env", "U={url}", "--env", "T={token}", "--", "x"][..],
            &["--env", "T={token}", "--", "x", "--url={url}/api"],
            // As the command's HTTP proxy, ssoxy takes the site's own URL.
            &["--env", "HTTP_PROXY={proxy}", "--", "x", "http://app.test"],
        ] {
            let argv = [&["http://app.test"][..], ok].concat();
            assert!(ensure_target_reachable(&run_args(&argv)).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn a_proxy_in_one_spelling_goes_in_both() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let child = |env: &[&str]| -> Vec<(String, String)> {
            let flags = env.iter().flat_map(|e| ["--env", e]);
            let argv = ["t", "http://app.test"]
                .into_iter()
                .chain(flags)
                .chain(["--", "x"]);
            let cli = Cli::try_parse_from(argv).unwrap();
            let cmd = build_child(&cli.run, "http://127.0.0.1:1", "s", None);
            let envs = cmd.as_std().get_envs();
            envs.filter_map(|(k, v)| Some((k.to_str()?.into(), v?.to_str()?.into())))
                .collect()
        };
        // Windows keeps one variable whatever the case, so look it up the way it does.
        let get = |envs: &[(String, String)], name: &str| {
            let same = |k: &String| k == name || (cfg!(windows) && k.eq_ignore_ascii_case(name));
            envs.iter()
                .rev()
                .find(|(k, _)| same(k))
                .map(|(_, v)| v.clone())
        };
        let proxy = "http://ssoxy:s@127.0.0.1:1";
        for names in [["HTTP_PROXY", "http_proxy"], ["HTTPS_PROXY", "https_proxy"]] {
            for given in names {
                let envs = child(&[&format!("{given}={{proxy}}")]);
                for name in names {
                    assert_eq!(get(&envs, name).as_deref(), Some(proxy), "{given}: {name}");
                }
            }
        }
        // One scheme's proxy is not the other's.
        let envs = child(&["https_proxy={proxy}"]);
        assert_eq!(get(&envs, "http_proxy"), None);
        if cfg!(not(windows)) {
            // The other spelling set by --env too stays as given.
            let envs = child(&["HTTP_PROXY={proxy}", "http_proxy=http://corp:3128"]);
            assert_eq!(get(&envs, "HTTP_PROXY").as_deref(), Some(proxy));
            assert_eq!(
                get(&envs, "http_proxy").as_deref(),
                Some("http://corp:3128")
            );
            // Another proxy is the user's business.
            let envs = child(&["T={token}", "HTTP_PROXY=http://corp:3128"]);
            assert_eq!(get(&envs, "http_proxy"), None);
        }
    }

    #[test]
    fn the_child_s_no_proxy_takes_the_last_env_and_gets_loopback() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let cli = Cli::try_parse_from([
            "t",
            "http://app.test",
            "--env",
            "T={token}",
            "--env",
            "https_proxy=http://corp:3128",
            "--env",
            "NO_PROXY=old.example",
            "--env",
            "NO_PROXY=corp.example",
            "--",
            "x",
        ])
        .unwrap();
        let cmd = build_child(&cli.run, "http://127.0.0.1:1", "s", None);
        // Windows keeps one variable whatever the case, so look it up the way it does.
        let no_proxy = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| k.eq_ignore_ascii_case("NO_PROXY"))
            .and_then(|(_, v)| v?.to_str());
        assert_eq!(no_proxy, Some("corp.example,127.0.0.1,localhost"));
    }

    #[test]
    fn adds_loopback_to_no_proxy_and_keeps_the_users_list() {
        let cases = [
            ("", "127.0.0.1,localhost"),
            ("corp.example", "corp.example,127.0.0.1,localhost"),
            ("corp.example, ", "corp.example,127.0.0.1,localhost"),
            ("localhost", "localhost,127.0.0.1"),
            ("127.0.0.1, LOCALHOST", "127.0.0.1, LOCALHOST"),
            ("*", "*"),
            (
                ".corp.example,10.0.0.0/8",
                ".corp.example,10.0.0.0/8,127.0.0.1,localhost",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(with_loopback(input), want, "input: {input:?}");
        }
    }

    #[test]
    fn sets_both_no_proxy_names_only_when_neither_is_set() {
        let proxy = |n: &str| (n == "https_proxy").then(|| "http://corp:3128".to_owned());
        let none = loopback_no_proxy(proxy);
        assert_eq!(
            none,
            [
                ("NO_PROXY", "127.0.0.1,localhost".into()),
                ("no_proxy", "127.0.0.1,localhost".into())
            ]
        );
        // Adding the lowercase one would hide the user's uppercase list from clients that prefer
        // lowercase.
        let upper = loopback_no_proxy(|n| match n {
            "NO_PROXY" => Some("corp".into()),
            n => proxy(n),
        });
        assert_eq!(upper, [("NO_PROXY", "corp,127.0.0.1,localhost".into())]);
        let both = loopback_no_proxy(|n| Some(n.into()));
        assert_eq!(
            both,
            [
                ("NO_PROXY", "NO_PROXY,127.0.0.1,localhost".into()),
                ("no_proxy", "no_proxy,127.0.0.1,localhost".into())
            ]
        );
    }

    /// `--login-url` changes where the message says to log in, and no other URL in it: here
    /// the capture method's, which names where it looked.
    #[tokio::test]
    async fn a_logged_out_start_keeps_other_urls_in_the_message() {
        use crate::cookie::{CookieSource, Found, NoCookies};
        use clap::Parser;
        struct Capture;
        impl CookieSource for Capture {
            fn load(&self, target: &url::Url) -> anyhow::Result<Found> {
                Err(NoCookies(format!(
                    "Chrome sent no cookies to {target}api/me: log in there, then try again"
                ))
                .into())
            }
            fn start_logged_out(&self) -> bool {
                false
            }
        }
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let state = tempfile::tempdir().unwrap();
        let mut cli = Cli::try_parse_from([
            "t",
            "https://app.example.org/",
            "--env",
            "T={token}",
            "--login-url",
            "https://sso.example.org/login",
            "--no-open",
            "--",
            "x",
            "{url}/",
        ])
        .unwrap();
        cli.run.state_dir = Some(state.path().to_owned());
        let e = super::run_with_cookie_source(cli.run, std::sync::Arc::new(Capture))
            .await
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "Chrome sent no cookies to https://app.example.org/api/me: log in there, then try again"
        );
    }

    /// `limits` keeps the session off the login page too: loading it would send it there.
    #[tokio::test]
    async fn a_login_page_outside_the_limit_is_not_opened() {
        use crate::cookie::{CookieSource, Found, NoCookies};
        use clap::Parser;
        #[derive(Default)]
        struct SignedOut(std::sync::Mutex<usize>);
        impl CookieSource for SignedOut {
            fn load(&self, _: &url::Url) -> anyhow::Result<Found> {
                Err(NoCookies("signed out".into()).into())
            }
            /// Opens nothing: it counts the calls.
            fn open_login(&self, _: &url::Url) {
                *self.0.lock().unwrap() += 1;
            }
            fn start_logged_out(&self) -> bool {
                false
            }
        }
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let mut config = crate::settings::Config::default();
        let api = crate::limits::Limit {
            paths: vec!["/api/*".into()],
            ..Default::default()
        };
        config.limits.insert("app.test".into(), api);
        // It is the login page that must be within the limit, not the target.
        for (target, login, opens) in [
            ("api/me", None, 1),
            ("admin", None, 0),
            ("api/me", Some("admin"), 0),
            ("admin", Some("api/login"), 1),
        ] {
            let state = tempfile::tempdir().unwrap();
            let target = format!("https://app.test/{target}");
            let login = login.map(|path| format!("--login-url=https://app.test/{path}"));
            let mut argv = vec!["t", &target, "--env", "T={token}"];
            argv.extend(login.as_deref());
            argv.extend(["--", "x", "{url}/"]);
            let mut cli = Cli::try_parse_from(argv).unwrap();
            cli.run.state_dir = Some(state.path().to_owned());
            // The tests' SSOXY_NO_OPEN sets it, and this source opens nothing.
            cli.run.no_open = false;
            cli.run.limits = crate::limits::Limits::of(&config);
            let source = std::sync::Arc::new(SignedOut::default());
            super::run_with_cookie_source(cli.run, source.clone())
                .await
                .unwrap_err();
            assert_eq!(*source.0.lock().unwrap(), opens, "{target} {login:?}");
        }
    }

    #[test]
    fn leaves_no_proxy_alone_without_a_proxy_variable() {
        // A system proxy only: a new no_proxy would make Python ignore it for every host.
        assert!(loopback_no_proxy(|_| None).is_empty());
        assert!(loopback_no_proxy(|n| (n == "HTTP_PROXY").then(String::new)).is_empty());
        assert!(loopback_no_proxy(|n| (n == "no_proxy").then(|| "corp".into())).is_empty());
    }
}
