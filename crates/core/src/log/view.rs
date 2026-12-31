//! `ssoxy log`: reads the local log (ADR 0044). It needs no browser and no extension, only the
//! file, which it reads whole, newest last, from `log.jsonl.1` and `log.jsonl`. A line it can't
//! read (the last one, while another ssoxy is writing it) is counted and skipped; an event it
//! doesn't know is shown as it was written.
use super::older;
use crate::output::{self, Json, printable};
use crate::settings::Paths;
use anyhow::Result;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

/// What `ssoxy log` takes.
#[derive(clap::Args, Debug)]
pub struct Args {
    /// Only entries from this long ago or later: `30m`, `2h`, `7d` or `2w`; or from a date
    /// (`2026-12-09`) or a timestamp (`2026-12-09T14:00:00Z`), both UTC.
    #[arg(long, value_name = "WHEN")]
    since: Option<String>,
    /// Only this kind of entry: `action`, `tool`, or a command's name such as `run` or `web`.
    /// Repeatable.
    #[arg(long, value_name = "EVENT")]
    event: Vec<String>,
    /// Only entries about this host, such as `www.example.com`: the site a command used your
    /// session for, or the page an action or a tool call was about.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// Only entries of this MCP client, by the name it gave (`claude-code`).
    #[arg(long, value_name = "NAME")]
    client: Option<String>,
    /// The latest N entries that match; 0 for all of them.
    #[arg(long, default_value_t = 20, value_name = "N")]
    limit: usize,
    #[command(flatten)]
    json: Json,
}

/// What `ssoxy log` answers (`data`).
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Entries {
    /// The log read, `log.jsonl`; the older half is the same name and `.1`.
    pub file: String,
    /// The latest entries that match, oldest first, as they were written: an object with an
    /// `event` and an `at`, and the fields of its event (see "The local log" in the docs).
    pub entries: Vec<Value>,
    /// How many entries match.
    pub entries_total: usize,
    /// The 1-based position, among those that match, of the first one shown.
    pub entries_first: usize,
    /// There are more matches than are shown: raise `--limit`, or narrow the search.
    pub more: bool,
    /// Lines that could not be read, and were left out.
    pub unreadable: usize,
}

impl Args {
    /// Whether it prints `--json`'s envelope.
    pub fn json(&self) -> Json {
        self.json
    }
}

/// Which entries to show.
#[derive(Debug, Default)]
pub struct Filter {
    pub since: Option<Timestamp>,
    pub events: Vec<String>,
    pub host: Option<String>,
    pub client: Option<String>,
    /// 0 for all.
    pub limit: usize,
}

/// Reads the log at `path` (and its older half) through `filter`.
pub fn read(path: &Path, filter: &Filter) -> Entries {
    let mut found: Vec<(Timestamp, Value)> = Vec::new();
    let mut unreadable = 0;
    // A missing file is an empty log; one that can't be read is the same: there is nothing to show.
    for file in [older(path), path.to_owned()] {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        for line in bytes
            .split(|b| *b == b'\n')
            .filter(|l| !l.trim_ascii().is_empty())
        {
            match serde_json::from_slice::<Value>(line) {
                Ok(v) if v.is_object() => found.push((at(&v).unwrap_or(Timestamp::MIN), v)),
                _ => unreadable += 1,
            }
        }
    }
    // A long-running command writes its line when it ends, with the time it began.
    found.sort_by_key(|(at, _)| *at);
    let matching: Vec<Value> = (found.into_iter())
        .filter(|(at, v)| matches(v, *at, filter))
        .map(|(_, v)| v)
        .collect();
    let total = matching.len();
    let shown = match filter.limit {
        0 => total,
        n => n.min(total),
    };
    Entries {
        file: path.display().to_string(),
        entries: matching.into_iter().skip(total - shown).collect(),
        entries_total: total,
        entries_first: total - shown + 1,
        more: shown < total,
        unreadable,
    }
}

fn at(v: &Value) -> Option<Timestamp> {
    v.get("at")?.as_str()?.parse().ok()
}

fn matches(v: &Value, at: Timestamp, f: &Filter) -> bool {
    let text = |key: &str| v.get(key).and_then(Value::as_str);
    let event_ok =
        f.events.is_empty() || f.events.iter().any(|e| Some(e.as_str()) == text("event"));
    let since_ok = f
        .since
        .is_none_or(|since| at >= since && at != Timestamp::MIN);
    let host_ok = f.host.as_ref().is_none_or(|want| {
        let want = want.to_ascii_lowercase();
        let hosts = v.get("hosts").and_then(Value::as_array);
        let listed = hosts.into_iter().flatten().filter_map(Value::as_str);
        let url_host = text("url").and_then(|u| url::Url::parse(u).ok());
        let url_host = url_host.as_ref().and_then(|u| u.host_str());
        // An action's own `host` was its client's name, until it became `client`.
        let host = text("host").filter(|_| text("event") != Some("action"));
        host.into_iter()
            .chain(listed)
            .chain(url_host)
            .any(|h| h.eq_ignore_ascii_case(&want))
    });
    // `host` was an action's client before it was a site's host: an older line still says so.
    let client_ok = f.client.as_ref().is_none_or(|want| {
        let client = text("client").or_else(|| {
            (text("event") == Some("action"))
                .then(|| text("host"))
                .flatten()
        });
        client.is_some_and(|c| c.eq_ignore_ascii_case(want))
    });
    event_ok && since_ok && host_ok && client_ok
}

/// `since` as a moment: how long before `now` (`30m`, `2h`, `7d`, `2w`), a date, or a timestamp.
pub fn parse_since(since: &str, now: Timestamp) -> Result<Timestamp> {
    let since = since.trim();
    // `30m`, `2h`, `7d`, `2w`: a number and one letter. Anything that is out of range is a usage
    // error like any other text that is no time, never a panic.
    if let Some((split, unit)) = since.char_indices().last()
        && let Ok(n) = since[..split].parse::<i64>()
    {
        let hours = |per: i64| {
            n.checked_mul(per)
                .and_then(|h| jiff::Span::new().try_hours(h).ok())
        };
        let span = match unit {
            'm' => jiff::Span::new().try_minutes(n).ok(),
            'h' => hours(1),
            'd' => hours(24),
            'w' => hours(24 * 7),
            _ => None,
        };
        if let Some(at) = span.and_then(|span| now.checked_sub(span).ok()) {
            return Ok(at);
        }
    }
    if let Ok(at) = since.parse::<Timestamp>() {
        return Ok(at);
    }
    if let Ok(date) = since.parse::<jiff::civil::Date>() {
        return Ok(jiff::tz::TimeZone::UTC.to_timestamp(date.at(0, 0, 0, 0))?);
    }
    crate::bail_usage!(
        "--since {since:?} is not a time: use `30m`, `2h`, `7d`, `2w`, a date such as 2026-12-09 or a \
         timestamp such as 2026-12-09T14:00:00Z"
    )
}

/// What a line says it is about, in a few words: a command's words, a tool's name, or an action
/// and the site it ran on. An event this version doesn't know has none.
fn what(v: &Value) -> String {
    let text = |key: &str| v.get(key).and_then(Value::as_str);
    match (text("command"), text("tool"), text("action")) {
        (Some(command), ..) => command.to_owned(),
        (_, Some(tool), _) => tool.to_owned(),
        (_, _, Some(action)) => match text("site") {
            Some(site) => format!("{action} on {site}"),
            None => action.to_owned(),
        },
        _ => String::new(),
    }
}

/// The host a line is about: its `host`, or the host of the `url` of an action's line.
fn host(v: &Value) -> String {
    let text = |key: &str| v.get(key).and_then(Value::as_str);
    let hosts = v.get("hosts").and_then(Value::as_array);
    let hosts: Vec<&str> = hosts
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    match (text("event"), text("host"), hosts.is_empty()) {
        (_, _, false) => hosts.join(","),
        // An action's own `host` was its client's name, until it became `client`.
        (Some("action"), _, _) | (_, None, _) => text("url")
            .and_then(|u| url::Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default(),
        (_, Some(host), _) => host.to_owned(),
    }
}

fn outcome(v: &Value) -> String {
    let text = |key: &str| v.get(key).and_then(Value::as_str);
    match (text("outcome"), text("error")) {
        (Some(o), Some(e)) => format!("{o} ({e})"),
        (Some(o), None) => o.to_owned(),
        // An `unread` line says why instead.
        _ => text("why").unwrap_or_default().to_owned(),
    }
}

fn duration(v: &Value) -> String {
    match v.get("duration_ms").and_then(Value::as_u64) {
        Some(ms) if ms < 1000 => format!("{ms}ms"),
        Some(ms) => format!("{:.1}s", ms as f64 / 1000.0),
        None => String::new(),
    }
}

/// The entries as a table, one line each, for a person: UTC times, and each value escaped for the
/// terminal and cut short, since a line can hold what a page said.
pub fn table(entries: &[Value]) -> String {
    let rows: Vec<[String; 7]> = entries
        .iter()
        .map(|v| {
            let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
            let when = at(v).map_or_else(
                || text("at").to_owned(),
                |t| t.strftime("%Y-%m-%d %H:%M:%S").to_string(),
            );
            [
                when,
                text("event").to_owned(),
                what(v),
                host(v),
                outcome(v),
                duration(v),
                text("task").to_owned(),
            ]
            .map(|cell| super::clip(&printable(&cell.replace('\n', " ")), 48))
        })
        .collect();
    let head = [
        "AT (UTC)", "EVENT", "WHAT", "HOST", "OUTCOME", "TOOK", "TASK",
    ]
    .map(String::from);
    // A task's id, as a host's errors name it: a column only when a line has one.
    let columns = 6 + usize::from(rows.iter().any(|r| !r[6].is_empty()));
    let widths: Vec<usize> = (0..columns)
        .map(|i| {
            std::iter::once(&head)
                .chain(&rows)
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    std::iter::once(&head)
        .chain(&rows)
        .map(|r| {
            let line: Vec<String> = r
                .iter()
                .zip(&widths)
                .map(|(c, w)| format!("{c:<w$}"))
                .collect();
            line.join("  ").trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `ssoxy log`.
pub fn command(args: Args) -> Result<u8> {
    let filter = Filter {
        since: args
            .since
            .as_deref()
            .map(|s| parse_since(s, Timestamp::now()))
            .transpose()?,
        events: args.event,
        host: args.host,
        client: args.client,
        limit: args.limit,
    };
    let path = super::path(&Paths::get()?);
    let got = read(&path, &filter);
    let mut warnings = Vec::new();
    if !super::enabled() {
        warnings.push(
            "The log is off (`log.enabled` in the config file): nothing new is written, so these \
             entries are all old"
                .to_owned(),
        );
    }
    if got.unreadable > 0 {
        warnings.push(format!(
            "{} line(s) of the log could not be read and were left out (one being written right now is normal)",
            got.unreadable
        ));
    }
    let text = match got.entries.is_empty() {
        true => format!("No entries in {}.", path.display()),
        false => table(&got.entries),
    };
    if !args.json.json && got.more {
        crate::eprintln!(
            "ssoxy: showing the latest {} of {} entries: --limit 0 shows all",
            got.entries.len(),
            got.entries_total
        );
    }
    output::emit(
        args.json,
        true,
        &serde_json::to_value(&got)?,
        &warnings,
        &text,
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::FILE;
    use serde_json::json;

    fn log(dir: &Path, lines: &[Value]) -> std::path::PathBuf {
        let path = dir.join(FILE);
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn all() -> Filter {
        Filter::default()
    }

    #[test]
    fn it_shows_the_latest_entries_oldest_first_and_says_there_are_more() {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<Value> = (1..=5)
            .map(|n| json!({"event": "run", "at": format!("2026-12-0{n}T10:00:00Z"), "command": "run"}))
            .collect();
        let path = log(dir.path(), &lines);
        let got = read(&path, &Filter { limit: 2, ..all() });
        let days: Vec<&str> = got
            .entries
            .iter()
            .map(|e| &e["at"].as_str().unwrap()[..10])
            .collect();
        assert_eq!(days, ["2026-12-04", "2026-12-05"]);
        assert_eq!(
            (got.entries_total, got.entries_first, got.more),
            (5, 4, true)
        );
        let everything = read(&path, &Filter { limit: 0, ..all() });
        assert_eq!(
            (
                everything.entries.len(),
                everything.entries_first,
                everything.more
            ),
            (5, 1, false)
        );
    }

    #[test]
    fn a_missing_log_is_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let got = read(&dir.path().join(FILE), &all());
        assert_eq!(
            (got.entries.len(), got.entries_total, got.entries_first),
            (0, 0, 1)
        );
        assert!(!got.more);
    }

    #[test]
    fn a_half_written_line_and_an_unknown_event_are_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = log(
            dir.path(),
            &[json!({"event": "from_the_future", "at": "2026-12-01T00:00:00Z", "x": 1})],
        );
        // The last line, cut where another ssoxy was writing it.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut f, br#"{"event":"run","at":"2026-12-02T0"#).unwrap();
        let got = read(&path, &all());
        assert_eq!(got.entries.len(), 1);
        assert_eq!(got.entries[0]["event"], "from_the_future");
        assert_eq!(got.unreadable, 1);
        // An older version's line, with no `at`, is shown too, before the rest.
        let old = log(
            dir.path(),
            &[
                json!({"event": "action", "action": "claim", "site": "shop"}),
                json!({"event": "run", "at": "2026-12-02T00:00:00Z"}),
            ],
        );
        let got = read(&old, &all());
        assert_eq!(got.entries[0]["site"], "shop");
        assert_eq!(got.unreadable, 0);
        assert!(table(&got.entries).contains("claim on shop"));
    }

    #[test]
    fn the_older_half_comes_first_and_lines_sort_by_when_they_began() {
        let dir = tempfile::tempdir().unwrap();
        let path = log(
            dir.path(),
            &[json!({"event": "run", "at": "2026-12-03T00:00:00Z"})],
        );
        std::fs::write(
            older(&path),
            format!(
                "{}\n{}\n",
                json!({"event": "run", "at": "2026-12-04T00:00:00Z"}),
                json!({"event": "run", "at": "2026-12-01T00:00:00Z"})
            ),
        )
        .unwrap();
        let got = read(&path, &all());
        let days: Vec<&str> = got
            .entries
            .iter()
            .map(|e| &e["at"].as_str().unwrap()[8..10])
            .collect();
        assert_eq!(days, ["01", "03", "04"]);
    }

    #[test]
    fn filters_by_event_host_client_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = log(
            dir.path(),
            &[
                json!({"event": "run", "at": "2026-12-01T00:00:00Z", "command": "run", "host": "app.example.org"}),
                json!({"event": "tool", "at": "2026-12-02T00:00:00Z", "tool": "fetch", "host": "www.example.com", "client": "claude-code"}),
                json!({"event": "action", "at": "2026-12-03T00:00:00Z", "site": "shop", "url": "https://shop.test/x", "host": "claude-code", "outcome": "done"}),
                json!({"event": "allow", "at": "2026-12-04T00:00:00Z", "command": "allow add", "hosts": ["a.example.net"]}),
            ],
        );
        let n = |f: Filter| read(&path, &f).entries.len();
        assert_eq!(
            n(Filter {
                events: vec!["tool".into(), "run".into()],
                ..all()
            }),
            2
        );
        assert_eq!(
            n(Filter {
                host: Some("SHOP.TEST".into()),
                ..all()
            }),
            1
        );
        assert_eq!(
            n(Filter {
                host: Some("a.example.net".into()),
                ..all()
            }),
            1
        );
        // The action's old `host` is its client; a tool call's `client` is.
        assert_eq!(
            n(Filter {
                client: Some("claude-code".into()),
                ..all()
            }),
            2
        );
        let since = "2026-12-03T00:00:00Z".parse().unwrap();
        assert_eq!(
            n(Filter {
                since: Some(since),
                ..all()
            }),
            2
        );
    }

    #[test]
    fn since_reads_a_span_a_date_or_a_timestamp() {
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let at = |s: &str| parse_since(s, now).unwrap().to_string();
        assert_eq!(at("30m"), "2026-12-10T11:30:00Z");
        assert_eq!(at("2h"), "2026-12-10T10:00:00Z");
        assert_eq!(at("7d"), "2026-12-03T12:00:00Z");
        assert_eq!(at("2w"), "2026-11-26T12:00:00Z");
        assert_eq!(at("2026-12-09"), "2026-12-09T00:00:00Z");
        assert_eq!(at("2026-12-09T14:00:00Z"), "2026-12-09T14:00:00Z");
        // Text that is no time, and values out of range, are usage errors, never panics: a
        // multi-byte last character, a span too long for jiff, and a product that overflows.
        for bad in [
            "yesterday",
            "1é",
            "é",
            "",
            "m",
            "99999999999m",
            "9999999999999d",
            "9223372036854775807w",
            "-99999999999h",
            "1x",
        ] {
            let e = parse_since(bad, now).unwrap_err();
            assert!(
                e.downcast_ref::<output::Usage>().is_some(),
                "{bad:?}: {e:#}"
            );
        }
    }

    #[test]
    fn the_table_escapes_what_a_line_holds_and_names_the_outcome() {
        let rows = [
            json!({
                "event": "action", "at": "2026-12-01T01:02:03Z", "site": "shop",
                "action": "claim\u{1b}[2J", "url": "https://shop.test/a?x=1", "outcome": "needs_user",
            }),
            json!({
                "event": "web", "at": "2026-12-01T01:02:04Z", "command": "web fetch",
                "host": "shop.test", "outcome": "failed", "error": "http_status", "duration_ms": 1530,
            }),
        ];
        let t = table(&rows);
        assert!(!t.contains('\u{1b}') && !t.contains("TASK"), "{t}");
        let task = "0b9c6a0e-1d2f-4c3b-9a8e-7f6d5c4b3a21";
        let dropped = json!({
            "event": "dropped", "at": "2026-12-01T01:02:05Z", "tool": "fetch", "task": task,
        });
        let with_task = table(&[dropped]);
        assert!(
            with_task.lines().next().unwrap().ends_with("TASK") && with_task.ends_with(task),
            "{with_task}"
        );
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("AT (UTC)"), "{t}");
        assert!(lines[1].starts_with("2026-12-01 01:02:03  action"), "{t}");
        assert!(
            lines[1].contains("shop.test") && lines[1].contains("needs_user"),
            "{t}"
        );
        assert!(
            lines[2].contains("failed (http_status)") && lines[2].ends_with("1.5s"),
            "{t}"
        );
    }

    /// What `ssoxy log --json` prints, as the golden file says.
    #[test]
    fn the_json_of_log_is_the_contract() {
        let dir = tempfile::tempdir().unwrap();
        let path = log(
            dir.path(),
            &[
                json!({"event": "run", "at": "2026-12-09T10:00:00Z", "command": "run", "host": "app.example.org", "outcome": "done", "exit": 0, "duration_ms": 1530}),
                json!({"event": "tool", "at": "2026-12-09T10:05:00Z", "tool": "fetch", "client": "claude-code", "host": "www.example.com", "outcome": "needs_user", "error": "needs_user", "duration_ms": 420}),
            ],
        );
        let got = read(&path, &Filter { limit: 1, ..all() });
        let mut data = serde_json::to_value(&got).unwrap();
        data["file"] = "/home/user/.local/share/ssoxy/log.jsonl".into();
        let json = Json { json: true };
        let out = output::render(json, true, &data, &[], "");
        crate::testkit::golden("log", &out);
    }
}
