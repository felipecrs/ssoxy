//! `cargo xtask traffic` (`mise run traffic:snapshot`): one line of the repository's GitHub traffic
//! (views, clones, referrers, paths), appended to the file `SSOXY_TRAFFIC_LOG` names. GitHub keeps
//! only 14 days of it, so a file outside the repository, written at least once a week, is the only
//! longer record. It needs `gh` signed in with push access to the repository. Each line holds
//! GitHub's whole 14-day window, so a week's lines overlap: merge them by the day of each `views`
//! and `clones` entry before adding anything up.
use jiff::Timestamp;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};
use xshell::{Shell, cmd};

use crate::Result;

const REPO: &str = "felipecrs/ssoxy";
const LOG_VAR: &str = "SSOXY_TRAFFIC_LOG";

/// Appends the line to the file `SSOXY_TRAFFIC_LOG` names, which must lie outside `root`, the
/// checkout, in a folder that exists.
pub fn snapshot(root: &Path) -> Result {
    let log = env::var_os(LOG_VAR)
        .filter(|log| !log.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {LOG_VAR} to the file to append to, outside the repository"))?;
    check_outside(&log, root)?;
    // Opened before the four requests, so a path that can't be written costs none of them.
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| format!("can't open {}: {e}", log.display()))?;

    let sh = Shell::new()?;
    let get = |what: &str| -> Result<Value> {
        let path = format!("repos/{REPO}/traffic/{what}");
        Ok(serde_json::from_str(&cmd!(sh, "gh api {path}").read()?)?)
    };
    let line = json!({
        "at": Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "repo": REPO,
        "views": get("views")?,
        "clones": get("clones")?,
        "referrers": get("popular/referrers")?,
        "paths": get("popular/paths")?,
    });
    // One write, so a run that is cut short leaves no half a line.
    file.write_all(format!("{line}\n").as_bytes())?;
    println!("appended one line to {}", log.display());
    Ok(())
}

/// Fails when the folder of `log` doesn't exist or lies inside `root`.
fn check_outside(log: &Path, root: &Path) -> Result {
    let dir = log.parent().filter(|dir| !dir.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    let dir = dir.canonicalize().map_err(|e| {
        format!(
            "the folder of {LOG_VAR}, {}, can't be used: {e}",
            dir.display()
        )
    })?;
    if dir.starts_with(root.canonicalize()?) {
        return Err(format!("{LOG_VAR} is inside the repository: {}", log.display()).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_outside;
    use std::{env, path::Path};

    #[test]
    fn refuses_a_log_inside_the_checkout_or_in_a_missing_folder() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert!(check_outside(&root.join("traffic.jsonl"), root).is_err());
        assert!(check_outside(&root.join("xtask/src/traffic.jsonl"), root).is_err());
        assert!(check_outside(&root.join("xtask/..//xtask/traffic.jsonl"), root).is_err());
        assert!(check_outside(&root.join("no-such-folder/traffic.jsonl"), root).is_err());
        assert!(check_outside(&env::temp_dir().join("traffic.jsonl"), root).is_ok());
    }
}
