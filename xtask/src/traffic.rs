//! `cargo xtask traffic` (`mise run traffic:snapshot`): one line of the repository's GitHub traffic
//! (views, clones, referrers, paths), appended to the file `SSOXY_TRAFFIC_LOG` names. GitHub keeps
//! only 14 days of it, so a file outside the repository, written at least every two weeks, is the
//! only longer record. It needs `gh` signed in with push access to the repository.
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs};
use xshell::{Shell, cmd};

type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

const REPO: &str = "felipecrs/ssoxy";
const LOG_VAR: &str = "SSOXY_TRAFFIC_LOG";

/// Appends the line to the file `SSOXY_TRAFFIC_LOG` names, which must lie outside `root`, the
/// checkout.
pub fn snapshot(root: &Path) -> Result {
    let log = env::var_os(LOG_VAR)
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {LOG_VAR} to the file to append to, outside the repository"))?;
    let dir = log.parent().filter(|dir| !dir.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    if dir.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(format!("{LOG_VAR} is inside the repository: {}", log.display()).into());
    }

    let sh = Shell::new()?;
    let get = |what: &str| -> Result<Value> {
        let path = format!("repos/{REPO}/traffic/{what}");
        Ok(serde_json::from_str(&cmd!(sh, "gh api {path}").read()?)?)
    };
    let line = json!({
        "at": utc(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()),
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

/// A Unix time as `2026-12-19T14:30:05Z`.
fn utc(secs: u64) -> String {
    // Howard Hinnant's civil_from_days, https://howardhinnant.github.io/date_algorithms.html
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let time = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3_600,
        time % 3_600 / 60,
        time % 60
    )
}

#[cfg(test)]
mod tests {
    use super::utc;

    #[test]
    fn writes_a_unix_time_as_utc() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_797_690_605), "2026-12-19T14:30:05Z");
        // A leap day, and the day after the century that is not a leap year.
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(4_107_542_400), "2100-03-01T00:00:00Z");
    }
}
