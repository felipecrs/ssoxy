//! End-to-end tests for the screen method: run the real `ssoxy-ui` binary against the fake upstream
//! in a Windows or macOS desktop session, driving a real Chrome. The tests live in
//! `tests/screen.rs`; this lib only exposes the pinned constants (see [`consts`]) that xtask
//! compiles too. See docs/e2e-tests.md.
pub mod consts;
