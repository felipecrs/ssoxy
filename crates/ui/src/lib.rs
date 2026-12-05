//! The screen helpers the capture method drives the browser with: off the clipboard on Windows and
//! macOS, over AT-SPI on Linux. The screen method that started them, `ssoxy-ui` (ADR 0006), was
//! dropped by ADR 0025; see docs/adr/0007-visible-cookie-capture.md.
pub mod screen;
