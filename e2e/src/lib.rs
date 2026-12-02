//! End-to-end tests for the screen methods: run the real `ssoxy-ui` and `ssoxy-capture` binaries
//! against the fake upstream in a Windows, macOS or Wayland desktop session, driving a real Chrome.
//! The tests live in
//! `tests/screen.rs`; this lib only exposes the pinned constants (see [`consts`]) that xtask
//! compiles too. See docs/e2e-tests.md.
pub mod consts;
