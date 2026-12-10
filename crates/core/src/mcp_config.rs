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
}

impl Host {
    /// The key of the file's object that holds the servers.
    fn key(self) -> &'static str {
        match self {
            Self::Vscode => "servers",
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
    /// The JSON the host's file takes the entry in, as printed: merge its server into the file's.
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

/// The entry for `args.site`, as the JSON object the host's file holds it in, and the line saying
/// where it goes. `exe` is what the host runs.
pub fn entry(args: &ConfigArgs, config: &Config, exe: &str) -> Result<(String, String)> {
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
            // Cursor's remote entry has no type.
            _ => Entry::Http {
                kind: (host != Host::Cursor).then_some("http"),
                url: format!("http://127.0.0.1:{port}/mcp"),
            },
        },
        Run::Command(args) => Entry::Stdio {
            kind: host.types_stdio().then_some("stdio"),
            command: exe.to_owned(),
            args,
        },
    };
    let body = serde_json::to_string_pretty(&entry)?.replace('\n', "\n    ");
    let json = format!(
        "{{\n  {}: {{\n    {}: {body}\n  }}\n}}",
        serde_json::to_string(host.key())?,
        serde_json::to_string(&name)?,
    );
    let note = match run_note(&entry, &args.site) {
        Some(n) => format!("Add this to {}. {n}", host.file()),
        None => format!("Add this to {}.", host.file()),
    };
    Ok((json, note))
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
        let (text, note) = entry(&args("daemon", Host::ClaudeCode), &c, "ssoxy").unwrap();
        let printed = Printed {
            config: serde_json::from_str(&text).unwrap(),
            note,
        };
        let json = crate::output::Json { json: true };
        let data = serde_json::to_value(&printed).unwrap();
        let out = crate::output::render(json, true, &data, &[], "");
        crate::testkit::golden("mcp_config", &out);
    }

    #[test]
    fn a_stdio_server_is_started_through_run_with_each_hosts_shape() {
        let c = config(SITES);
        let json = |host| entry(&args("grafana", host), &c, "ssoxy").unwrap().0;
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
        let (json, note) = entry(&args("grafana", Host::Vscode), &c, "ssoxy").unwrap();
        assert_eq!(
            json,
            "{\n  \"servers\": {\n    \"grafana\": {\n      \"type\": \"stdio\",\n      \"command\": \"ssoxy\",\n      \"args\": [\n        \"run\",\n        \"grafana\"\n      ]\n    }\n  }\n}"
        );
        assert!(note.contains(".vscode/mcp.json"), "{note}");
    }

    #[test]
    fn a_remote_server_goes_through_mcp_by_name_or_url_and_a_port_means_http() {
        let c = config(SITES);
        let remote = |site: &str, host| entry(&args(site, host), &c, "/opt/ssoxy").unwrap().0;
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
        let json = entry(&a, &c, "ssoxy").unwrap().0;
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(v["mcpServers"]["jira \"prod\""].is_object(), "{json}");
    }
}
