//! ssoxy core: the method-independent machinery behind every per-method binary.
//!
//! It owns the loopback reverse proxy and its security checks, the cookie jar, expiry detection,
//! the login-page open, the desktop notifications, the `mcp` bridge, the shared CLI surface, the
//! hidden `probe` client, and the [`upstream::Upstream`] / [`cookie::CookieSource`] seam each method
//! plugs into. A method crate adds only its own cookie source or request backend plus a thin `main`.
pub mod ask;
pub mod bridge;
pub mod browser;
pub mod config;
pub mod cookie;
pub mod expiry;
pub mod jar;
pub mod notify;
pub mod probe;
pub mod proxy;
pub mod run;
pub mod takeover;
pub mod upstream;

/// The shared end-to-end test harness (a fake SSO-protected upstream). Off in release builds;
/// method crates enable the `testkit` feature as a dev-dependency to drive it from their e2e tests.
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
