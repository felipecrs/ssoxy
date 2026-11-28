//! Machine-readable per-target status file under the OS cache dir. OWNER: expiry worker.
//! Contains no cookie values: {target, state: "ok"|"expired", since_unix, pid}.
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    Expired,
}

/// Write the status file; returns its path. `dir` overrides the OS cache dir (tests).
pub fn write(target: &Url, state: State, dir: Option<&Path>) -> io::Result<PathBuf> {
    let base = cache_base(dir)?;
    std::fs::create_dir_all(&base)?;
    let path = base.join(format!("{}.status.json", encode_origin(target)));
    let body = serde_json::json!({
        "target": target.as_str(),
        "state": match state { State::Ok => "ok", State::Expired => "expired" },
        "since_unix": now_unix(),
        "pid": std::process::id(),
    });
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&body).map_err(io::Error::other)?,
    )?;
    Ok(path)
}

/// `dir` if given, else `<cache>/ssoxy`. Shared by the login dedupe file.
pub(crate) fn cache_base(dir: Option<&Path>) -> io::Result<PathBuf> {
    match dir {
        Some(d) => Ok(d.to_path_buf()),
        None => Ok(dirs::cache_dir()
            .ok_or_else(|| io::Error::other("no OS cache dir"))?
            .join("ssoxy")),
    }
}

/// Filesystem-safe encoding of the target origin, so distinct targets get distinct files.
pub(crate) fn encode_origin(target: &Url) -> String {
    target
        .origin()
        .ascii_serialization()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
