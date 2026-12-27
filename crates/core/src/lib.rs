//! ssoxy core: the method-independent machinery behind the `ssoxy` binary.
//!
//! It owns the loopback reverse proxy and its security checks, the cookie jar, expiry detection,
//! the login-page open, the overlay card, the `mcp` bridge, the shared CLI surface, the
//! hidden `probe` client, and the [`cookie::CookieSource`] seam each method plugs into. A method
//! crate adds only its own cookie source, and `crates/ssoxy` picks one by `--method`.

/// std's `eprintln!` with the line written at once. std writes each piece of a line with a call of
/// its own, so a line from another thread or process on the same pipe (a wrapper and its child
/// under an MCP host) can land in the middle of it. Defined before the modules, it stands in for
/// std's throughout this crate; other crates call `ssoxy_core::eprintln!`.
#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::eprint_line(::std::format!("{}\n", ::std::format_args!($($arg)*)))
    };
}

/// Runs the hidden `probe` client and exits when `args` (the process's, after a shim's name has
/// been resolved) make it the command, in a build with the `test-hooks` feature; does nothing in
/// any other.
pub fn probe_if_asked(args: &[std::ffi::OsString]) {
    #[cfg(feature = "test-hooks")]
    probe::serve_if_asked(args);
    #[cfg(not(feature = "test-hooks"))]
    let _ = args;
}

/// Set while ssoxy's stderr is a terminal that ssoxy made raw for the command's own pseudo-terminal
/// (`rewrite`): the terminal then starts no new line at a `\n` by itself.
#[cfg(unix)]
static CRLF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The lines [`eprintln!`] kept while [`hold_stderr`] was on.
static HELD: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// Keeps what [`eprintln!`] says, instead of writing it, until [`take_held`] hands it back: a
/// full-screen dashboard owns the terminal, and a warning written under it would tear its frame.
pub fn hold_stderr() {
    *HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Vec::new());
}

/// Stops holding, and writes what is still held.
pub fn release_stderr() {
    let held = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    for line in held.into_iter().flatten() {
        eprint_line(format!("{line}\n"));
    }
}

/// What [`eprintln!`] said since [`hold_stderr`] (or the last call), one entry per line; it keeps
/// holding.
pub fn take_held() -> Vec<String> {
    let mut held = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    held.as_mut().map(std::mem::take).unwrap_or_default()
}

/// What [`eprintln!`] writes: `line`, at once, with a `\r` before each `\n` while the terminal is
/// raw.
#[doc(hidden)]
pub fn eprint_line(line: String) {
    if let Some(held) = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        held.extend(line.lines().map(str::to_owned));
        return;
    }
    #[cfg(unix)]
    if CRLF.load(std::sync::atomic::Ordering::Relaxed) {
        return std::eprint!("{}", line.replace('\n', "\r\n"));
    }
    std::eprint!("{line}");
}

pub mod allow;
pub mod ask;
pub mod bridge;
pub mod browser;
pub mod code;
pub mod config;
pub mod cookie;
pub mod expiry;
pub mod jar;
pub mod limits;
pub mod log;
pub mod mcp_config;
pub mod notify;
pub mod output;
pub mod overlay;
pub mod packaged;
pub mod policy;
#[cfg(feature = "test-hooks")]
pub mod probe;
pub mod proxy;
pub mod reload;
pub mod request;
mod rewrite;
pub mod run;
pub mod sapisid;
pub mod serve;
pub mod settings;
pub mod shim;
mod sysproxy;
pub mod takeover;
pub mod upstream;

/// Whether this machine sends its requests through a proxy: one of `HTTP_PROXY`, `HTTPS_PROXY` and
/// `ALL_PROXY`, or the Windows or macOS system proxy. A client that doesn't use it can't reach every
/// site the user's browser reaches.
pub fn proxy_in_use() -> bool {
    sysproxy::in_use()
}

/// The shared end-to-end test harness (a fake SSO-protected upstream). Off in release builds;
/// method crates enable the `testkit` feature as a dev-dependency to drive it from their e2e tests.
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
