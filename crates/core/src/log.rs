//! The local log (ADR 0042): one file in ssoxy's data folder, `log.jsonl`, with one JSON object
//! per line. Every line has an `event` that says what kind it is and an `at` timestamp; the other
//! fields belong to the event. Today there is one event, `action`: the audit log of what
//! `ssoxy web` did on a site for you. The folder is `SSOXY_HOME`, or ssoxy's folder in the OS's
//! local data folder, as for the shims.
//!
//! The log holds no cookies and no secret of any kind. A line is written whole, with one write,
//! before the work it records goes on.
use crate::settings::Paths;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The log's file name in the data folder.
pub const FILE: &str = "log.jsonl";

/// Where the log is for `paths`.
pub fn path(paths: &Paths) -> PathBuf {
    paths.data.join(FILE)
}

/// Appends one line to the log at `path`: the JSON object `fields` serialize to, with `event`
/// first. `fields` must serialize as an object.
pub fn append(path: &Path, event: &str, fields: &impl Serialize) -> Result<()> {
    let Value::Object(fields) = serde_json::to_value(fields)? else {
        anyhow::bail!("a log line is a JSON object");
    };
    let mut line = serde_json::Map::new();
    line.insert("event".into(), event.into());
    line.extend(fields);
    let mut line = serde_json::to_string(&Value::Object(line))?;
    line.push('\n');
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut file = std::fs::OpenOptions::new();
    file.create(true).append(true);
    // What the user did, and where: for the user alone.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))
}

/// The `event` of a log line, when it is a JSON object that has one.
pub fn event(line: &str) -> Option<String> {
    let Value::Object(o) = serde_json::from_str(line).ok()? else {
        return None;
    };
    Some(o.get("event")?.as_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_its_event_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join(FILE);
        append(
            &file,
            "action",
            &serde_json::json!({"at": "t", "site": "gog"}),
        )
        .unwrap();
        append(&file, "other", &serde_json::json!({"at": "u"})).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let mut lines = text.lines();
        let first = lines.next().unwrap();
        assert!(first.starts_with(r#"{"event":"action","#), "{first}");
        assert_eq!(event(first).as_deref(), Some("action"));
        assert_eq!(event(lines.next().unwrap()).as_deref(), Some("other"));
        assert_eq!(event("{broken"), None);
        assert!(append(&file, "x", &serde_json::json!([1])).is_err());
        // Readable by the user only, on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_log_sits_in_the_data_folder() {
        let paths = Paths {
            config: PathBuf::from("c.jsonc"),
            data: PathBuf::from("data"),
        };
        assert_eq!(path(&paths), PathBuf::from("data").join("log.jsonl"));
    }
}
