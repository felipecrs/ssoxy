//! ssoxy core: the method-independent machinery behind the `ssoxy` binary.
//!
//! It owns the loopback reverse proxy and its security checks, the cookie jar, expiry detection,
//! the login-page open, the desktop notifications, the `mcp` bridge, the shared CLI surface, the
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

/// Set while ssoxy's stderr is a terminal that ssoxy made raw for the command's own pseudo-terminal
/// (`rewrite`): the terminal then starts no new line at a `\n` by itself.
#[cfg(unix)]
static CRLF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What [`eprintln!`] writes: `line`, at once, with a `\r` before each `\n` while the terminal is
/// raw.
#[doc(hidden)]
pub fn eprint_line(line: String) {
    #[cfg(unix)]
    if CRLF.load(std::sync::atomic::Ordering::Relaxed) {
        return std::eprint!("{}", line.replace('\n', "\r\n"));
    }
    std::eprint!("{line}");
}

pub mod ask;
pub mod bridge;
pub mod browser;
pub mod code;
pub mod config;
pub mod cookie;
pub mod expiry;
pub mod jar;
pub mod log;
pub mod notify;
pub mod output;
pub mod policy;
pub mod probe;
pub mod proxy;
mod rewrite;
pub mod run;
pub mod serve;
pub mod settings;
pub mod shim;
mod sysproxy;
pub mod takeover;
pub mod upstream;

/// The shared end-to-end test harness (a fake SSO-protected upstream). Off in release builds;
/// method crates enable the `testkit` feature as a dev-dependency to drive it from their e2e tests.
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
