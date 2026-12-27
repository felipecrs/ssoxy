//! `ssoxy mcp config`: the entry that adds a site to an MCP host's own config file, ready to
//! paste. The host starts `ssoxy run <site>` (a stdio MCP server that needs the site's session) or
//! `ssoxy mcp <site>` (a remote one), so the entry holds no URL, token or cookie: the site is in
//! ssoxy's config file. The formats are those of each host's docs, which docs/adr/0037-the-command-tree.md
//! cites.
use crate::settings::{Config, Site};
use anyhow::{Result, anyhow, bail};
use clap::{Args, ValueEnum};
use serde::Serialize;
use url::Url;

/// An MCP host whose config file `mcp config` writes an entry for.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum Host {
    /// `.mcp.json` in a project, or the user's `~/.claude.json`.
    ClaudeCode,
    /// `.vscode/mcp.json` in a workspace, or the user profile's `mcp.json`.
    Vscode,
    /// `.cursor/mcp.json` in a project, or `~/.cursor/mcp.json`.
    Cursor,
    /// `claude_desktop_config.json`, which Settings > Developer > Edit Config opens.
    ClaudeDesktop,
    /// Hermes Agent's `config.yaml`, under `mcp_servers` (YAML, not JSON: ADR 0062).
    Hermes,
}

/// The variables Hermes passes on to a server's process, by name: it starts a stdio server with
/// `PATH`, `HOME` and a few more only (measured with Hermes 1.0.3, ADR 0062), so what ssoxy reads
/// from its environment is forwarded from Hermes' own, as `${NAME}`. Hermes leaves out a variable
/// that is not set, and ssoxy then runs as if it had never been mentioned.
const HERMES_ENV: [&str; 6] = [
    "SSOXY_HOME",
    "SSOXY_CONFIG",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
];

impl Host {
    /// The key of the file's object that holds the servers.
    fn key(self) -> &'static str {
        match self {
            Self::Vscode => "servers",
            Self::Hermes => "mcp_servers",
            _ => "mcpServers",
        }
    }

    /// Whether the entry says `"type": "stdio"`: VS Code's docs require it, and Cursor's table
    /// lists it as required. Claude Code reads an entry without one as stdio, and Claude Desktop's
    /// docs show none.
    fn types_stdio(self) -> bool {
        matches!(self, Self::Vscode | Self::Cursor)
    }

    /// Where the entry goes, for the line `mcp config` prints on stderr.
    fn file(self) -> &'static str {
        match self {
            Self::ClaudeCode => ".mcp.json in your project, or ~/.claude.json",
            Self::Vscode => ".vscode/mcp.json in your workspace, or `MCP: Open User Configuration`",
            Self::Cursor => ".cursor/mcp.json in your project, or ~/.cursor/mcp.json",
            Self::ClaudeDesktop => {
                "claude_desktop_config.json (Settings > Developer > Edit Config)"
            }
            Self::Hermes => {
                "config.yaml of Hermes (~/.hermes/config.yaml, %LOCALAPPDATA%\\hermes\\config.yaml on Windows), \
                 merged into its `mcp_servers:` (`hermes mcp add` writes an entry without the `env:` block)"
            }
        }
    }
}

/// `ssoxy mcp config`.
#[derive(Args, Debug, Clone)]
pub struct ConfigArgs {
    /// The site to add: a name in the config, or the URL of a remote MCP server.
    #[arg(value_name = "SITE")]
    pub site: String,
    /// The MCP host to write the entry for.
    #[arg(long, value_enum)]
    pub host: Host,
    /// The entry's name in the host (default: the site's name, or the server's host name).
    #[arg(long)]
    pub name: Option<String>,
    /// Name this ssoxy by its full path, for a host that starts programs without your `PATH` (a
    /// desktop app on macOS), instead of `ssoxy`.
    #[arg(long)]
    pub absolute: bool,
    #[command(flatten)]
    pub json: crate::output::Json,
}

/// What `mcp config` answers (`data`).
#[derive(Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Printed {
    /// The entry as JSON, in the key the host's file keeps its servers under: merge its server into
    /// the file's. For Hermes, whose file is YAML, it is the same entry as data; stdout has the YAML.
    pub config: serde_json::Value,
    /// Where it goes and what else to do, as a person reads it on stderr.
    pub note: String,
}

/// What the host starts, or connects to.
#[derive(Serialize)]
#[serde(untagged)]
enum Entry {
    Stdio {
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        kind: Option<&'static str>,
        command: String,
        args: Vec<String>,
    },
    Http {
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        kind: Option<&'static str>,
        url: String,
    },
}

/// What `entry` makes: the text to print, the same entry as data (what `--json` carries), and where it goes.
#[derive(Debug)]
pub struct Rendered {
    /// The file's own text: JSON, or YAML for Hermes.
    pub text: String,
    /// The same, as JSON.
    pub config: serde_json::Value,
    pub note: String,
}

/// The entry for `args.site`, as the object the host's file holds it in, and the line saying
/// where it goes. `exe` is what the host runs.
pub fn entry(args: &ConfigArgs, config: &Config, exe: &str) -> Result<Rendered> {
    let (name, run) = resolve(&args.site, config)?;
    let name = args.name.clone().unwrap_or(name);
    let host = args.host;
    let entry = match run {
        Run::Http(port) => match host {
            Host::ClaudeDesktop => bail!(
                "{name} serves over HTTP, which a command in claude_desktop_config.json can't \
                 reach: Claude Desktop takes servers it starts (a remote one goes in as a custom \
                 connector). Remove \"port\" from the site to have Claude Desktop start it"
            ),
            // Cursor's remote entry has no type, and neither has Hermes' (it reads the `url`).
            _ => Entry::Http {
                kind: (!matches!(host, Host::Cursor | Host::Hermes)).then_some("http"),
                url: format!("http://127.0.0.1:{port}/mcp"),
            },
        },
        Run::Command(args) => Entry::Stdio {
            kind: host.types_stdio().then_some("stdio"),
            command: exe.to_owned(),
            args,
        },
    };
    let note = match run_note(&entry, &args.site) {
        Some(n) => format!("Add this to {}. {n}", host.file()),
        None => format!("Add this to {}.", host.file()),
    };
    if host == Host::Hermes {
        return Ok(hermes(&name, &entry, note));
    }
    let body = serde_json::to_string_pretty(&entry)?.replace('\n', "\n    ");
    let text = format!(
        "{{\n  {}: {{\n    {}: {body}\n  }}\n}}",
        serde_json::to_string(host.key())?,
        serde_json::to_string(&name)?,
    );
    let config = serde_json::from_str(&text)?;
    Ok(Rendered { text, config, note })
}

/// Hermes' entry: YAML for `config.yaml`, written with JSON's scalars (a double-quoted string is
/// YAML too, so nothing needs escaping by hand) and no YAML library. A server Hermes starts gets
/// the `env` block of [`HERMES_ENV`]. No `timeout`: what these entries start answers at once (the
/// `mcp` bridge waits 15 s for a sign-in at most), unlike ssoxy's own tools (`ssoxy mcp` with no site), which waits for the user
/// (ADR 0062).
fn hermes(name: &str, entry: &Entry, note: String) -> Rendered {
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    let mut body = Vec::new();
    let mut data = serde_json::Map::new();
    match entry {
        Entry::Stdio { command, args, .. } => {
            body.push(format!("command: {}", q(command)));
            body.push(format!(
                "args: [{}]",
                args.iter().map(|a| q(a)).collect::<Vec<_>>().join(", ")
            ));
            data.insert("command".into(), command.clone().into());
            data.insert("args".into(), args.clone().into());
        }
        Entry::Http { url, .. } => {
            body.push(format!("url: {}", q(url)));
            data.insert("url".into(), url.clone().into());
        }
    }
    if matches!(entry, Entry::Stdio { .. }) {
        body.push("env:".into());
        for var in HERMES_ENV {
            body.push(format!("  {}: {}", q(var), q(&format!("${{{var}}}"))));
        }
        let env = HERMES_ENV.map(|v| (v.to_owned(), format!("${{{v}}}").into()));
        data.insert("env".into(), serde_json::Map::from_iter(env).into());
    }
    let text = format!(
        "mcp_servers:\n  {}:\n{}",
        q(name),
        body.iter()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let config = serde_json::json!({ "mcp_servers": { name: data } });
    Rendered { text, config, note }
}

/// What a site comes down to.
enum Run {
    /// The host starts `ssoxy <these>`.
    Command(Vec<String>),
    /// The host connects to `ssoxy mcp <site>`, serving over HTTP on this port.
    Http(u16),
}

/// The entry's name and what runs, for `site`: a name in `config`, or a URL.
fn resolve(site: &str, config: &Config) -> Result<(String, Run)> {
    if site.contains("://") {
        let url = Url::parse(site).map_err(|e| anyhow!("{site} is not a URL: {e}"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            bail!("the MCP server's URL must start with https:// or http://");
        }
        let host = url.host_str().unwrap_or_default();
        let name: String = host
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        return Ok((name, Run::Command(vec!["mcp".into(), site.to_owned()])));
    }
    let Some((name, found)) = config.site(site) else {
        let url = format!("give the URL, such as https://{site}/mcp");
        bail!(match config.path.as_os_str().is_empty() {
            true => format!("no site named {site}: set SSOXY_CONFIG for the config file, or {url}"),
            false => format!(
                "no site named {site} in {}: add it under \"sites\", or {url}",
                config.path.display()
            ),
        });
    };
    Ok((name.to_owned(), what_runs(name, found)?))
}

/// What the host starts for the site `name`: its own stdio server through `run`, or the remote
/// one through `mcp`.
fn what_runs(name: &str, site: &Site) -> Result<Run> {
    if site.mcp {
        return Ok(Run::Command(vec!["run".into(), name.to_owned()]));
    }
    if !site.command.is_empty() || site.shim {
        bail!(
            "{name} is a command, not an MCP server: add \"mcp\": true to the site if its command \
             is a stdio MCP server"
        );
    }
    Ok(match site.port {
        Some(port) => Run::Http(port),
        None => Run::Command(vec!["mcp".into(), name.to_owned()]),
    })
}

/// A reminder for an HTTP entry: nothing starts it but the user.
fn run_note(entry: &Entry, site: &str) -> Option<String> {
    matches!(entry, Entry::Http { .. }).then(|| {
        format!("The host doesn't start it: run `ssoxy mcp {site}` first, for example at login.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: &str) -> Config {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), json).unwrap();
        Config::load(file.path()).unwrap()
    }

    fn args(site: &str, host: Host) -> ConfigArgs {
        ConfigArgs {
            site: site.into(),
            host,
            name: None,
            absolute: false,
            json: Default::default(),
        }
    }

    const SITES: &str = r#"{ "sites": {
        "grafana": { "url": "https://grafana.test", "command": ["mcp-grafana"], "mcp": true },
        "atlassian": { "url": "https://mcp.atlassian.test/v1/mcp" },
        "daemon": { "url": "https://mcp.daemon.test/mcp", "port": 8123 },
        "tc": { "url": "https://tc.test", "shim": true, "command": ["teamcity"] }
    } }"#;

    /// What `mcp config --json` prints, as the golden file says (ADR 0038).
    #[test]
    fn the_json_of_mcp_config_is_the_contract() {
        let c = config(SITES);
        let r = entry(&args("daemon", Host::ClaudeCode), &c, "ssoxy").unwrap();
        let printed = Printed {
            config: r.config,
            note: r.note,
        };
        let json = crate::output::Json { json: true };
        let data = serde_json::to_value(&printed).unwrap();
        let out = crate::output::render(json, true, &data, &[], "");
        crate::testkit::golden("mcp_config", &out);
    }

    #[test]
    fn a_stdio_server_is_started_through_run_with_each_hosts_shape() {
        let c = config(SITES);
        let json = |host| entry(&args("grafana", host), &c, "ssoxy").unwrap().text;
        let code: serde_json::Value = serde_json::from_str(&json(Host::ClaudeCode)).unwrap();
        assert_eq!(
            code,
            serde_json::json!({"mcpServers": {"grafana": {"command": "ssoxy", "args": ["run", "grafana"]}}})
        );
        let desktop: serde_json::Value = serde_json::from_str(&json(Host::ClaudeDesktop)).unwrap();
        assert_eq!(desktop, code);
        let vscode: serde_json::Value = serde_json::from_str(&json(Host::Vscode)).unwrap();
        assert_eq!(
            vscode,
            serde_json::json!({"servers": {"grafana": {"type": "stdio", "command": "ssoxy", "args": ["run", "grafana"]}}})
        );
        let cursor: serde_json::Value = serde_json::from_str(&json(Host::Cursor)).unwrap();
        assert_eq!(cursor["mcpServers"]["grafana"]["type"], "stdio");
    }

    #[test]
    fn it_prints_the_entry_ready_to_paste() {
        let c = config(SITES);
        let Rendered {
            text: json, note, ..
        } = entry(&args("grafana", Host::Vscode), &c, "ssoxy").unwrap();
        assert_eq!(
            json,
            "{\n  \"servers\": {\n    \"grafana\": {\n      \"type\": \"stdio\",\n      \"command\": \"ssoxy\",\n      \"args\": [\n        \"run\",\n        \"grafana\"\n      ]\n    }\n  }\n}"
        );
        assert!(note.contains(".vscode/mcp.json"), "{note}");
    }

    #[test]
    fn a_remote_server_goes_through_mcp_by_name_or_url_and_a_port_means_http() {
        let c = config(SITES);
        let remote = |site: &str, host| entry(&args(site, host), &c, "/opt/ssoxy").unwrap().text;
        let v: serde_json::Value =
            serde_json::from_str(&remote("atlassian", Host::ClaudeCode)).unwrap();
        assert_eq!(
            v["mcpServers"]["atlassian"],
            serde_json::json!({"command": "/opt/ssoxy", "args": ["mcp", "atlassian"]})
        );
        let url = "https://mcp.example.org/mcp";
        let v: serde_json::Value = serde_json::from_str(&remote(url, Host::Cursor)).unwrap();
        assert_eq!(
            v["mcpServers"]["mcp-example-org"]["args"],
            serde_json::json!(["mcp", url])
        );
        let v: serde_json::Value =
            serde_json::from_str(&remote("daemon", Host::ClaudeCode)).unwrap();
        assert_eq!(
            v["mcpServers"]["daemon"],
            serde_json::json!({"type": "http", "url": "http://127.0.0.1:8123/mcp"})
        );
        // Cursor's remote entry names no type.
        let v: serde_json::Value = serde_json::from_str(&remote("daemon", Host::Cursor)).unwrap();
        assert_eq!(
            v["mcpServers"]["daemon"],
            serde_json::json!({"url": "http://127.0.0.1:8123/mcp"})
        );
        let e = entry(&args("daemon", Host::ClaudeDesktop), &c, "ssoxy").unwrap_err();
        assert!(e.to_string().contains("Remove \"port\""), "{e}");
    }

    #[test]
    fn what_is_not_an_mcp_server_or_not_there_is_refused_with_the_fix() {
        let c = config(SITES);
        let e = entry(&args("tc", Host::ClaudeCode), &c, "ssoxy")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("is a command, not an MCP server") && e.contains("\"mcp\": true"),
            "{e}"
        );
        let e = entry(&args("nope", Host::ClaudeCode), &c, "ssoxy")
            .unwrap_err()
            .to_string();
        assert!(
            e.starts_with("no site named nope in ") && e.contains("such as https://nope/mcp"),
            "{e}"
        );
        let e = entry(&args("ftp://x.test/", Host::ClaudeCode), &c, "ssoxy")
            .unwrap_err()
            .to_string();
        assert!(e.contains("must start with https://"), "{e}");
    }

    #[test]
    fn a_name_flag_renames_the_entry() {
        let c = config(SITES);
        let mut a = args("atlassian", Host::ClaudeCode);
        a.name = Some("jira \"prod\"".into());
        let json = entry(&a, &c, "ssoxy").unwrap().text;
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(v["mcpServers"]["jira \"prod\""].is_object(), "{json}");
    }

    /// The text of an entry in the subset of YAML `mcp config --host hermes` writes, as the data it
    /// says: keys and scalars in JSON's syntax, one level of `env:`.
    fn read_yaml(text: &str) -> serde_json::Value {
        let mut servers = serde_json::Map::new();
        let (mut server, mut env) = (String::new(), false);
        let mut entry = serde_json::Map::new();
        let mut flush = |name: &str, entry: &mut serde_json::Map<String, serde_json::Value>| {
            if !name.is_empty() {
                servers.insert(name.to_owned(), std::mem::take(entry).into());
            }
        };
        for line in text.lines().skip(1) {
            let indent = line.len() - line.trim_start().len();
            let line = line.trim();
            let (key, value) = match line.starts_with('"') {
                // A quoted key may hold a colon: read the JSON string, and what follows it.
                true => {
                    let mut keys = serde_json::Deserializer::from_str(line).into_iter::<String>();
                    let key = keys.next().unwrap().unwrap();
                    (key, line[keys.byte_offset()..].strip_prefix(':').unwrap())
                }
                false => {
                    let (key, value) = line.split_once(':').unwrap();
                    (key.to_owned(), value)
                }
            };
            match (indent, value.trim()) {
                (2, "") => {
                    flush(&server, &mut entry);
                    (server, env) = (key, false);
                }
                (4, "") => {
                    assert_eq!(key, "env");
                    env = true;
                    entry.insert(key, serde_json::Map::new().into());
                }
                (4, v) => {
                    entry.insert(key, serde_json::from_str(v).unwrap());
                }
                (6, v) => {
                    assert!(env);
                    let vars = entry["env"].as_object_mut().unwrap();
                    vars.insert(key, serde_json::from_str(v).unwrap());
                }
                _ => panic!("{line}"),
            }
        }
        flush(&server, &mut entry);
        serde_json::json!({ "mcp_servers": servers })
    }

    /// The YAML Hermes reads, with the `env` it needs; and `--json`'s data is the same entry.
    #[test]
    fn hermes_gets_yaml_with_the_environment_it_filters() {
        let c = config(SITES);
        let r = entry(&args("grafana", Host::Hermes), &c, "ssoxy").unwrap();
        assert_eq!(
            r.text,
            r#"mcp_servers:
  "grafana":
    command: "ssoxy"
    args: ["run", "grafana"]
    env:
      "SSOXY_HOME": "${SSOXY_HOME}"
      "SSOXY_CONFIG": "${SSOXY_CONFIG}"
      "DISPLAY": "${DISPLAY}"
      "WAYLAND_DISPLAY": "${WAYLAND_DISPLAY}"
      "XAUTHORITY": "${XAUTHORITY}"
      "DBUS_SESSION_BUS_ADDRESS": "${DBUS_SESSION_BUS_ADDRESS}""#
        );
        // No timeout: `ssoxy run` and `ssoxy mcp` answer at once; `ssoxy mcp` with no site is not printed here.
        assert!(!r.text.contains("timeout") && r.config.to_string().find("timeout").is_none());
        assert!(
            r.note.contains("config.yaml") && r.note.contains("mcp_servers"),
            "{}",
            r.note
        );
        // The text and the data say the same, for every site shape.
        for (site, name) in [
            ("grafana", None),
            ("atlassian", None),
            ("daemon", None),
            ("atlassian", Some("a \"b\": c")),
        ] {
            let mut a = args(site, Host::Hermes);
            a.name = name.map(Into::into);
            let r = entry(&a, &c, r"C:\Program Files\ssoxy.exe").unwrap();
            assert_eq!(read_yaml(&r.text), r.config, "{}", r.text);
        }
    }

    #[test]
    fn a_hermes_entry_with_a_port_is_a_url_and_one_through_a_full_path_keeps_it() {
        let c = config(SITES);
        let r = entry(&args("daemon", Host::Hermes), &c, "ssoxy").unwrap();
        assert_eq!(
            r.text,
            "mcp_servers:\n  \"daemon\":\n    url: \"http://127.0.0.1:8123/mcp\""
        );
        // A path with a backslash and a quote is a YAML double-quoted string, as it is a JSON one.
        let r = entry(
            &args("atlassian", Host::Hermes),
            &c,
            r"C:\Program Files\ssoxy.exe",
        )
        .unwrap();
        assert!(
            r.text
                .contains(r#"command: "C:\\Program Files\\ssoxy.exe""#),
            "{}",
            r.text
        );
        // A name that needs quoting is quoted.
        let mut a = args("atlassian", Host::Hermes);
        a.name = Some("jira: \"prod\"".into());
        let r = entry(&a, &c, "ssoxy").unwrap();
        assert!(
            r.text
                .starts_with("mcp_servers:\n  \"jira: \\\"prod\\\"\":\n"),
            "{}",
            r.text
        );
    }
}
