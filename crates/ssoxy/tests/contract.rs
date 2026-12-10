//! The output contract (ADR 0038) as the real binary keeps it, for the commands that need no
//! browser: what `--json` prints on stdout, on success and on a usage error, and the exit code.
//! What each command's `data` holds is in the golden files, checked by the crate that prints it.
use serde_json::Value;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// `ssoxy args` with a home of its own, opening nothing and asking no one.
fn ssoxy(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("SSOXY_HOME", home)
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .env("SSOXY_NO_OPEN", "1")
        .env_remove("SSOXY_CONFIG")
        .env_remove("SSOXY_SHIM")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Stdout as the one JSON object it must be.
fn envelope(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("stdout is not one JSON object ({e}): {}", text(&out.stdout));
    })
}

#[test]
fn a_command_that_answers_prints_the_envelope_and_nothing_else_on_stdout() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["shim", "list", "--json"][..],
        &["shim", "sync", "--json"],
        &["schema", "shim", "list", "--json"],
    ] {
        let out = ssoxy(home.path(), args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&out.stderr)
        );
        let got = envelope(&out);
        let keys: Vec<&str> = got
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["ok", "data", "warnings"], "{args:?}");
        assert_eq!(got["ok"], true, "{args:?}");
    }
    let out = ssoxy(home.path(), &["schema", "shim", "list", "--json"]);
    let got = envelope(&out);
    assert_eq!(got["data"]["contract"], 1);
    assert_eq!(got["data"]["commands"][0]["command"], "shim list");
}

#[test]
fn without_json_stdout_is_text_and_a_pipe_does_not_change_that() {
    let home = tempfile::tempdir().unwrap();
    // The output is piped here, as for an agent: it is still not JSON.
    let out = ssoxy(home.path(), &["shim", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(serde_json::from_slice::<Value>(&out.stdout).is_err());
}

#[test]
fn a_usage_error_is_the_envelope_with_json_and_exit_code_2() {
    let home = tempfile::tempdir().unwrap();
    let out = ssoxy(
        home.path(),
        &["web", "search", "x", "--json", "--no-such-flag"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let got = envelope(&out);
    let keys: Vec<&str> = got
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["ok", "error", "warnings"]);
    assert_eq!(got["ok"], false);
    assert_eq!(got["error"]["code"], "invalid_input");
    assert!(
        got["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--no-such-flag"),
        "{got}"
    );
    // Clap's own text, with its usage, stays on stderr.
    assert!(
        text(&out.stderr).contains("Usage:"),
        "{}",
        text(&out.stderr)
    );

    // `--json` takes no value, and a caller that gives one still gets the envelope.
    let out = ssoxy(home.path(), &["web", "search", "x", "--json=true"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let got = envelope(&out);
    assert_eq!(got["error"]["code"], "invalid_input");
    assert!(
        got["error"]["message"].as_str().unwrap().contains("--json"),
        "{got}"
    );

    // Without `--json`, stdout stays empty.
    let out = ssoxy(home.path(), &["web", "search", "x", "--no-such-flag"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "{}", text(&out.stdout));

    // A `--json` after `--` is the command's own.
    let out = ssoxy(
        home.path(),
        &["run", "--no-such-flag", "--", "tool", "--json"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
}

#[test]
fn help_is_still_help() {
    let home = tempfile::tempdir().unwrap();
    let out = ssoxy(home.path(), &["web", "search", "--help", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        text(&out.stdout).contains("Usage:"),
        "{}",
        text(&out.stdout)
    );
}
