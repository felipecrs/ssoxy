//! Open the login page in the browser, deduped across wrappers. OWNER: expiry worker.
use url::Url;

/// Opens `login_url` unless another wrapper opened one for `target` within the cooldown
/// (lock/timestamp file under the OS cache dir; `dir` overrides it for tests).
/// Returns true if this call won the dedupe (and, unless `no_open`, opened the browser).
pub fn open_once(
    _target: &Url,
    _login_url: &Url,
    _dir: Option<&std::path::Path>,
    _no_open: bool,
) -> bool {
    false
}
