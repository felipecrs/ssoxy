//! Session-expiry detection and the deduped browser login.
pub mod detect;
pub mod login;

/// How the line that says a session expired begins (`ssoxy request` and the proxy print it): a
/// caller that has only the words to go by, such as `ssoxy web mcp` reading a child's stderr,
/// tells this stop from the allow list's by it. A site can imitate it, which only changes which
/// message the caller picks.
pub const EXPIRED_PREFIX: &str = "ssoxy: the session for ";
