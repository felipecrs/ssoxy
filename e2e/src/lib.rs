//! End-to-end tests for the capture method: run the real binary
//! against the fake upstream in a Windows, macOS or Wayland desktop session, driving a real Chrome.
//! The tests live in
//! `tests/screen.rs`; this lib only exposes the constants of the outside software (see [`consts`]) that
//! xtask compiles too. See docs/e2e-tests.md.
pub mod consts;
