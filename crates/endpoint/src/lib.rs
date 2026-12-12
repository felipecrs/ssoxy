//! What the ssoxy processes that listen for another ssoxy process share (ADR 0036, ADR 0057): the
//! native-messaging host's endpoint and the overlay's. A listener that only its user can open, and
//! the check each side makes that the other end is that user: the pipe's owner and ACL on Windows, the
//! socket peer's uid elsewhere. Without this, another user on the machine could take the endpoint's
//! name before the real one and answer in its place.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::peer_uid;
#[cfg(windows)]
pub use windows::{PipeSecurity, UserSid, check, check_owner, wide};
