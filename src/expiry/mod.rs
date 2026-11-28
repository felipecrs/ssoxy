//! Session-expiry detection, status file, deduped browser login, app adapters. OWNER: expiry worker.
//! Pure/side-effect modules the proxy calls; no dependency on proxy internals.
pub mod adapters;
pub mod detect;
pub mod login;
pub mod status;
