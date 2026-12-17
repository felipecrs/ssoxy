//! What every command that prints data prints, and how it fails (ADR 0038).
//!
//! With `--json`, one object on stdout and nothing else there:
//!
//! ```json
//! { "ok": true, "data": { }, "warnings": [] }
//! { "ok": false, "error": { "code": "needs_user", "message": "…" }, "warnings": [] }
//! ```
//!
//! `data` is what the same call answers an MCP host as `structuredContent`. Without `--json`, the
//! data is plain text on stdout and every message for a person goes to stderr. Only `--json`
//! chooses: a pipe never does. The exit code is the same either way (see [`crate::code::Code`]).
use serde::Serialize;
use serde_json::{Map, Value};

/// The contract's version, which `ssoxy schema` reports. A field may be added at any version;
/// one is never removed, renamed or given another meaning. A change that does that is a new
/// version.
pub const CONTRACT: u32 = 1;

/// The `--json` flag every command that prints data takes.
#[derive(clap::Args, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Json {
    /// Print one JSON object on stdout, `{"ok", "data" or "error", "warnings"}`, and nothing else
    /// there. `data` is what the MCP tool answers as `structuredContent`. Messages for a person
    /// still go to stderr.
    #[arg(long)]
    pub json: bool,
}

/// Wrong arguments or a wrong combination of them: `invalid_input`, and exit code 2, as clap's own
/// usage errors have.
#[derive(Debug)]
pub struct Usage(pub String);

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Usage {}

/// An [`anyhow::Error`] for wrong arguments.
pub fn usage(message: impl Into<String>) -> anyhow::Error {
    Usage(message.into()).into()
}

/// `bail!` for wrong arguments: [`usage`].
#[macro_export]
macro_rules! bail_usage {
    ($($arg:tt)*) => {
        return ::std::result::Result::Err($crate::output::usage(::std::format!($($arg)*)))
    };
}

/// The envelope for `ok`, with `data` (an answer, whole or partial) or `error`.
pub fn envelope(
    ok: bool,
    data: Option<&Value>,
    error: Option<&Value>,
    warnings: &[String],
) -> Value {
    let mut o = Map::new();
    o.insert("ok".into(), ok.into());
    if let Some(data) = data {
        o.insert("data".into(), data.clone());
    }
    if let Some(error) = error {
        o.insert("error".into(), error.clone());
    }
    o.insert(
        "warnings".into(),
        Value::Array(warnings.iter().cloned().map(Value::String).collect()),
    );
    Value::Object(o)
}

/// What a command's answer is on stdout, as `json` asks: the envelope, or `text`. `ok` is whether
/// the command did all of its job (it exits 0); `false` with `data` is an answer that is partial.
pub fn render(json: Json, ok: bool, data: &Value, warnings: &[String], text: &str) -> String {
    match json.json {
        true => json_printable(&envelope(ok, Some(data), None, warnings)),
        false => text.to_owned(),
    }
}

/// What a failure is on stdout: the envelope with `--json`, and nothing else (in text, the caller
/// reports it on stderr).
pub fn render_error(json: Json, error: &Value, warnings: &[String]) -> String {
    match json.json {
        true => json_printable(&envelope(false, None, Some(error), warnings)),
        false => String::new(),
    }
}

/// Prints a command's answer: [`render`] on stdout, and in text its `warnings` on stderr.
pub fn emit(json: Json, ok: bool, data: &Value, warnings: &[String], text: &str) {
    let out = render(json, ok, data, warnings, text);
    if !out.is_empty() {
        println!("{out}");
    }
    if !json.json {
        for w in warnings {
            crate::eprintln!("ssoxy: {w}");
        }
    }
}

/// Prints a failure: [`render_error`] on stdout.
pub fn emit_error(json: Json, error: &Value, warnings: &[String]) {
    let out = render_error(json, error, warnings);
    if !out.is_empty() {
        println!("{out}");
    }
}

/// Whether the command line `args` asks for the envelope, for a failure before clap has parsed
/// them: `--json` before any `--`, after which the arguments are a command's own. `--json=true`
/// too: clap rejects the value, but the caller asked. Never for `request`, whose `--json` is curl's,
/// a body to send.
pub fn json_asked(args: &[std::ffi::OsString]) -> bool {
    let json = |a: &std::ffi::OsString| {
        a.to_str()
            .is_some_and(|a| a == "--json" || a.starts_with("--json="))
    };
    !args.get(1).is_some_and(|a| a == "request") && args.iter().take_while(|a| *a != "--").any(json)
}

/// `text` with its control characters but line breaks and tabs escaped, for the terminal: what a
/// page or a cookie says must not drive it. Format characters stay, as emoji and Persian or Indic
/// text need ZWJ and ZWNJ, and they don't drive a terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c.is_control() && c != '\n' && c != '\t' {
            true => c.escape_unicode().to_string(),
            false => c.to_string(),
        })
        .collect()
}

/// `value` as pretty JSON with the control characters serde_json leaves raw (DEL and C1) escaped
/// as `\u00XX`. Pretty JSON holds raw controls only inside strings, besides its line breaks, so it
/// stays valid.
pub fn json_printable(value: &impl Serialize) -> String {
    let json = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
    json.chars()
        .map(|c| match c.is_control() && c != '\n' {
            true => format!("\\u{:04x}", c as u32),
            false => c.to_string(),
        })
        .collect()
}

/// What a `--dry-run` says it would change, one line each: a file written, a link made, a value
/// removed. It is the answer of a dry run, so it goes where an answer does: [`take_would`] hands it
/// to the command, which puts it in its `data` and its text.
static WOULD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Says that a dry run would `line`, such as `would write /path`.
pub fn would(line: impl Into<String>) {
    WOULD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(line.into());
}

/// What was said with [`would`] so far, taken.
pub fn take_would() -> Vec<String> {
    std::mem::take(
        &mut *WOULD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// A failure as the end of a command reports it: the `error` object, the run's `warnings`, what a
/// person reads on stderr, and the exit code.
pub struct Report {
    pub error: Value,
    pub warnings: Vec<String>,
    pub text: String,
    pub code: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_has_ok_then_data_or_error_then_warnings() {
        let data = serde_json::json!({"names": ["a"]});
        let ok = envelope(true, Some(&data), None, &[]);
        assert_eq!(
            serde_json::to_string(&ok).unwrap(),
            r#"{"ok":true,"data":{"names":["a"]},"warnings":[]}"#
        );
        let err = serde_json::json!({"code": "other", "message": "boom"});
        let failed = envelope(false, None, Some(&err), &["careful".into()]);
        assert_eq!(
            serde_json::to_string(&failed).unwrap(),
            r#"{"ok":false,"error":{"code":"other","message":"boom"},"warnings":["careful"]}"#
        );
    }

    /// What `cookies`, `shim list` and `shim sync` print with `--json`, as the golden files say.
    #[test]
    fn the_json_of_the_core_commands_is_the_contract() {
        use crate::shim::{ShimInfo, Shims, Synced, SyncedShim};
        let json = Json { json: true };
        fn golden<T: Serialize>(name: &str, ok: bool, data: &T) {
            let data = serde_json::to_value(data).unwrap();
            let json = Json { json: true };
            crate::testkit::golden(name, &render(json, ok, &data, &[], ""));
        }
        let names = crate::cookie::Names {
            target: "https://app.example/".into(),
            from: "Chrome, profile Default".into(),
            names: vec!["sid".into(), "csrf".into()],
        };
        golden("cookies", true, &names);
        let shims = Shims {
            directory: "/home/user/.local/share/ssoxy/shims".into(),
            on_path: true,
            shims: vec![ShimInfo {
                name: "tool".into(),
                command: vec!["ssoxy".into(), "run".into(), "tool".into()],
                problems: vec!["tool is not on the PATH: install it".into()],
            }],
            orphans: vec!["old".into()],
        };
        golden("shim_list", true, &shims);
        let synced = Synced {
            shims: vec![
                SyncedShim {
                    name: "tool".into(),
                    state: "linked",
                    error: None,
                },
                SyncedShim {
                    name: "other".into(),
                    state: "failed",
                    error: Some("it is a directory".into()),
                },
            ],
            removed: vec!["old".into()],
            kept: Vec::new(),
            would: Vec::new(),
        };
        golden("shim_sync", false, &synced);
        let allowed = crate::allow::Allowed {
            file: "/home/user/.config/ssoxy/config.jsonc".into(),
            allow: vec!["app.example.org".into(), "*.example.com".into()],
        };
        golden("allow_list", true, &allowed);
        // A failure is `error` and no `data`.
        let error = serde_json::json!({"code": "invalid_input", "message": "no such site"});
        let out = render_error(json, &error, &["a warning".into()]);
        crate::testkit::golden("error_invalid_input", &out);
    }

    #[test]
    fn json_cannot_drive_the_terminal() {
        let value = serde_json::json!({"title": "a\u{1b}]52;c;aGk=\u{7} \u{7f}b\u{9b}2J\nc"});
        let json = json_printable(&value);
        assert!(!json.chars().any(|c| c.is_control() && c != '\n'), "{json}");
        assert!(json.contains(r"\u007fb\u009b2J"), "{json}");
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), value);
    }
}
