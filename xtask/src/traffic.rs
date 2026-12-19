//! `cargo xtask traffic` (`mise run traffic:snapshot`): one line of the repository's GitHub traffic
//! (views, clones, referrers, paths), appended to the file `SSOXY_TRAFFIC_LOG` names. GitHub keeps
//! only 14 days of it, so a file outside the repository, written at least once a week, is the only
//! longer record. It needs `gh` signed in with push access to the repository.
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
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    file.write_all(format!("{line}\n").as_bytes())?;
    println!("appended one line to {}", log.display());
    Ok(())
}
