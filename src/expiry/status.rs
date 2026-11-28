//! Machine-readable per-target status file under the OS cache dir. OWNER: expiry worker.
//! Contains no cookie values: {target, state: "ok"|"expired", since_unix, pid}.
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    Expired,
}

/// Write the status file; returns its path. `dir` overrides the OS cache dir (tests).
pub fn write(
    _target: &Url,
    _state: State,
    _dir: Option<&std::path::Path>,
) -> std::io::Result<std::path::PathBuf> {
    Err(std::io::Error::other("not implemented"))
}
