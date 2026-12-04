//! ssoxy core: the method-independent machinery behind every per-method binary.
//!
//! It owns the loopback reverse proxy and its security checks, the cookie jar, expiry detection,
//! the login-page open, the desktop notifications, the `mcp` bridge, the shared CLI surface, the
//! hidden `probe` client, and the [`upstream::Upstream`] / [`cookie::CookieSource`] seam each method
//! plugs into. A method crate adds only its own cookie source or request backend plus a thin `main`.

/// std's `eprintln!` with the line written at once. std writes each piece of a line with a call of
/// its own, so a line from another thread or process on the same pipe (a wrapper and its child
/// under an MCP host) can land in the middle of it. Defined before the modules, it stands in for
/// std's throughout this crate; other crates call `ssoxy_core::eprintln!`.
#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => {
        ::std::eprint!("{}", ::std::format!("{}\n", ::std::format_args!($($arg)*)))
    };
}

pub mod ask;
pub mod bridge;
pub mod browser;
pub mod config;
pub mod cookie;
pub mod expiry;
pub mod jar;
pub mod notify;
pub mod policy;
pub mod probe;
pub mod proxy;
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
