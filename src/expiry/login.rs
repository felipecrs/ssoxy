//! Open the login page in the browser, deduped across wrappers.
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const COOLDOWN_SECS: i64 = 60;

/// Opens `login_url` unless another wrapper opened one for `target` within the cooldown
/// (timestamp file under the OS cache dir; `dir` overrides it for tests).
/// Returns true if this call won the dedupe (and, unless `no_open`, opened the browser).
pub fn open_once(target: &Url, login_url: &Url, dir: Option<&Path>, no_open: bool) -> bool {
    let Some(base) = cache_base(dir) else {
        return false;
    };
    if std::fs::create_dir_all(&base).is_err() {
        return false;
    }
    let path = base.join(format!("{}.login", encode_origin(target)));
    let now = now_unix();
    // shortcut: best-effort read-then-write dedupe (same-user, same-machine). A rare concurrent
    // interleaving may open two tabs; harmless. Upgrade to O_EXCL claiming if that ever bites.
    if let Ok(prev) = std::fs::read_to_string(&path)
        && let Ok(ts) = prev.trim().parse::<i64>()
        && now - ts < COOLDOWN_SECS
    {
        return false;
    }
    if std::fs::write(&path, now.to_string()).is_err() {
        return false;
    }
    if !no_open {
        let _ = open::that(login_url.as_str());
    }
    true
}

/// `dir` if given, else `<cache>/ssoxy`.
fn cache_base(dir: Option<&Path>) -> Option<PathBuf> {
    match dir {
        Some(d) => Some(d.to_path_buf()),
        None => Some(dirs::cache_dir()?.join("ssoxy")),
    }
}

/// Filesystem-safe encoding of the target origin, so distinct targets get distinct files.
fn encode_origin(target: &Url) -> String {
    target
        .origin()
        .ascii_serialization()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
