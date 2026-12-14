//! `ssoxy mcp config` through the real binary: the entry that adds a site to an MCP host's config
//! file, printed on stdout, and where it goes, on stderr. The formats are the hosts' own (ADR 0037
//! cites each one's docs).
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

const CONFIG: &str = r#"{
  "sites": {
    // A stdio MCP server: the host starts it through `ssoxy run`.
    "tc": { "url": "https://tc.example.org", "command": ["teamcity-mcp"], "mcp": true },
    // A remote one.
    "docs": { "url": "https://mcp.example.org/mcp" },
    // A remote one that serves over HTTP, which the host connects to.
    "served": { "url": "https://mcp.example.org/mcp", "port": 8931 },
    // A command that is no MCP server.
    "cli": { "url": "https://cli.example.org", "command": ["tool"] }
  }
}"#;

fn config(args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.jsonc");
    std::fs::write(&file, CONFIG).unwrap();
    Command::new(BIN)
        .args(["mcp", "config"])
        .args(args)
        .env("SSOXY_HOME", home.path())
        .env("SSOXY_CONFIG", &file)
        .env("SSOXY_NO_OPEN", "1")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

fn json(out: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}: {stdout}{}", String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn a_stdio_server_is_started_through_ssoxy_run_in_each_host_s_own_format() {
    for (host, key, typed, file) in [
        ("claude-code", "mcpServers", false, ".mcp.json"),
        ("vscode", "servers", true, ".vscode/mcp.json"),
        ("cursor", "mcpServers", true, ".cursor/mcp.json"),
        (
            "claude-desktop",
            "mcpServers",
            false,
            "claude_desktop_config.json",
        ),
    ] {
        let out = config(&["--host", host, "tc"]);
        assert_eq!(out.status.code(), Some(0), "{host}");
        let mut entry = json!({"command": "ssoxy", "args": ["run", "tc"]});
        if typed {
            entry["type"] = json!("stdio");
        }
        assert_eq!(json(&out), json!({ key: { "tc": entry } }), "{host}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(file), "{host}: {stderr}");
    }
}

#[test]
fn a_remote_server_is_connected_through_ssoxy_mcp() {
    let out = config(&["--host", "claude-code", "docs"]);
    assert_eq!(
        json(&out),
        json!({"mcpServers": {"docs": {"command": "ssoxy", "args": ["mcp", "docs"]}}})
    );
    // A URL needs no site in the file, and names the entry after the server.
    let out = config(&[
        "--host",
        "vscode",
        "https://mcp.example.org/mcp",
        "--name",
        "wiki",
    ]);
    assert_eq!(
        json(&out),
        json!({"servers": {"wiki": {
            "type": "stdio",
            "command": "ssoxy",
            "args": ["mcp", "https://mcp.example.org/mcp"],
        }}})
    );
}

#[test]
fn a_site_that_serves_over_http_is_a_url_the_host_connects_to() {
    let out = config(&["--host", "vscode", "served"]);
    assert_eq!(
        json(&out),
        json!({"servers": {"served": {"type": "http", "url": "http://127.0.0.1:8931/mcp"}}})
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("run `ssoxy mcp served` first"), "{stderr}");
    // Cursor's remote entry has no type; Claude Desktop starts programs and connects to none.
    assert_eq!(
        json(&config(&["--host", "cursor", "served"])),
        json!({"mcpServers": {"served": {"url": "http://127.0.0.1:8931/mcp"}}})
    );
    let out = config(&["--host", "claude-desktop", "served"]);
    assert_eq!(out.status.code(), Some(70));
    assert!(out.stdout.is_empty());
}

#[test]
fn what_is_no_server_is_refused_and_says_what_to_change() {
    for (site, why) in [
        ("cli", "is a command, not an MCP server"),
        ("nope", "no site named nope"),
        ("ftp://x.example.org", "must start with https:// or http://"),
    ] {
        let out = config(&["--host", "vscode", site]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(70), "{site}: {stderr}");
        assert!(stderr.contains(why), "{site}: {stderr}");
        assert!(out.stdout.is_empty(), "{site}");
    }
    // The host is a choice, not a guess.
    let out = config(&["tc"]);
    assert_eq!(out.status.code(), Some(2));
    let out = config(&["--host", "emacs", "tc"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn an_absolute_path_names_this_ssoxy_for_a_host_without_your_path() {
    let out = config(&["--host", "claude-desktop", "tc", "--absolute"]);
    let command = json(&out)["mcpServers"]["tc"]["command"].to_string();
    assert!(command.contains("ssoxy"), "{command}");
    assert_ne!(command, "\"ssoxy\"", "a full path, not the bare name");
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn hermes_gets_yaml_for_config_yaml_with_the_environment_it_filters() {
    let out = config(&["--host", "hermes", "tc"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        text(&out),
        r#"mcp_servers:
  "tc":
    command: "ssoxy"
    args: ["run", "tc"]
    timeout: 900
    env:
      "SSOXY_HOME": "${SSOXY_HOME}"
      "SSOXY_CONFIG": "${SSOXY_CONFIG}"
      "DISPLAY": "${DISPLAY}"
      "WAYLAND_DISPLAY": "${WAYLAND_DISPLAY}"
      "XAUTHORITY": "${XAUTHORITY}"
      "DBUS_SESSION_BUS_ADDRESS": "${DBUS_SESSION_BUS_ADDRESS}"
"#
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("config.yaml"), "{stderr}");
    // A site with a port is a URL, and no process of Hermes' to give an environment to.
    assert_eq!(
        text(&config(&["--host", "hermes", "served"])),
        "mcp_servers:\n  \"served\":\n    url: \"http://127.0.0.1:8931/mcp\"\n    timeout: 900\n"
    );
    // `--json` holds the entry as data, under Hermes' key.
    let out = config(&["--host", "hermes", "tc", "--json"]);
    let v = json(&out);
    assert_eq!(
        v["data"]["config"]["mcp_servers"]["tc"]["args"],
        json!(["run", "tc"])
    );
    assert_eq!(
        v["data"]["config"]["mcp_servers"]["tc"]["env"]["SSOXY_HOME"],
        "${SSOXY_HOME}"
    );
}

#[test]
fn a_hermes_entry_behind_a_shim_names_this_ssoxy_by_its_path() {
    let out = config(&["--host", "hermes", "tc", "--absolute"]);
    let text = text(&out);
    let command = text
        .lines()
        .find(|l| l.trim_start().starts_with("command:"))
        .unwrap();
    assert!(
        command.contains("ssoxy") && !command.ends_with("\"ssoxy\""),
        "{command}"
    );
}
