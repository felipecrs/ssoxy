//! The tree of `felipecrs/agent-plugins`, written from one source: this file and the text files in
//! `packaging/agent-plugins/` (ADR 0046). `cargo xtask plugins` runs it, the release workflow
//! pushes what it writes, and a test in the `ssoxy` crate includes this file to check it against
//! the real command line. Nothing here depends on the rest of xtask.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::{fs, io};

const README: &str = include_str!("../../packaging/agent-plugins/README.md");
const PLUGIN_README: &str = include_str!("../../packaging/agent-plugins/plugin-README.md");
const VALIDATE: &str = include_str!("../../packaging/agent-plugins/validate.yml");
const OPENCODE: &str = include_str!("../../packaging/agent-plugins/opencode/index.js");

/// The oldest ssoxy the plugin's files work with: the one that has `ssoxy hook`. Not the plugin's
/// own version, which is the release's, so a plugin updated from Git doesn't tell users of a
/// package manager that lags a release behind to update. Raise it only when the files need more.
const MIN_VERSION: &str = "0.11.0";

const INSTALL: &str = "https://ssoxy.felipecrs.com/getting-started/install/";
const SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0";
const DESCRIPTION: &str = "Web search and pages as Markdown loaded by your own browser, with your signed-in session, through ssoxy: its MCP server, its skills, and a hook that sends the host's own page fetch to it.";

/// What a host may run before the host's own fetch and search, as each names them: Claude Code's
/// matcher is `WebFetch|WebSearch`; Copilot's is a regex on its runtime names (`web_fetch`,
/// `web_search`) and VS Code's `fetch_webpage`.
const CLAUDE_MATCHER: &str = "WebFetch|WebSearch";
const COPILOT_MATCHER: &str = "web_fetch|web_search|fetch_webpage";

/// Writes the tree for ssoxy `version` into `out` and returns the files it wrote, relative to
/// `out`, sorted. `root` is the ssoxy checkout, for the skills and the licence. `out` must not
/// exist, be empty, or be the output of an earlier run, which is replaced.
pub fn build(out: &Path, version: &str, root: &Path) -> io::Result<Vec<PathBuf>> {
    if out.join(".git").exists() {
        return Err(io::Error::other(format!(
            "{} is a git clone: build into a folder of its own and copy it",
            out.display()
        )));
    }
    if out.join(".claude-plugin/marketplace.json").exists() {
        fs::remove_dir_all(out)?;
    }
    if out.exists() && fs::read_dir(out)?.next().is_some() {
        return Err(io::Error::other(format!(
            "{} is not empty and not an earlier output: remove it first",
            out.display()
        )));
    }
    let plugin = out.join("plugins/ssoxy");
    let write = |path: PathBuf, text: String| -> io::Result<()> {
        fs::create_dir_all(path.parent().expect("a file"))?;
        fs::write(path, text)
    };
    let json = |path: &str, value: Value| {
        let text = serde_json::to_string_pretty(&value).expect("JSON") + "\n";
        write(out.join(path), text)
    };

    let marketplace = marketplace(version);
    json(".claude-plugin/marketplace.json", marketplace.clone())?;
    json(".github/plugin/marketplace.json", marketplace)?;
    write(out.join("README.md"), README.to_owned())?;
    write(
        out.join(".github/workflows/validate.yml"),
        VALIDATE.to_owned(),
    )?;
    if let Ok(licence) = fs::read_to_string(root.join("LICENSE")) {
        write(out.join("LICENSE"), licence)?;
    }

    let author = json!({ "name": "felipecrs", "url": "https://github.com/felipecrs" });
    let about = json!({
        "name": "ssoxy",
        "version": version,
        "description": DESCRIPTION,
        "author": author,
        "homepage": "https://ssoxy.felipecrs.com",
        "repository": "https://github.com/felipecrs/ssoxy",
        "license": "MIT",
        "keywords": ["web", "search", "fetch", "mcp", "sso", "browser"],
    });
    let mut agent = json!({ "$schema": format!("{SCHEMA}/plugin.schema.json") });
    agent
        .as_object_mut()
        .unwrap()
        .extend(about.as_object().unwrap().clone());
    // Hermes' deadline for a call to the plugin's server. `ssoxy web mcp` can wait five minutes
    // for the user's Allow (ADR 0049), and Hermes' default is 300 s: see ADR 0062.
    agent["extensions"] = json!({
        "com.nousresearch.hermes": { "servers": { "ssoxy": { "timeout": 900 } } },
    });
    let json = |path: &str, value: Value| {
        let text = serde_json::to_string_pretty(&value).expect("JSON") + "\n";
        write(plugin.join(path), text)
    };
    // Claude Code reads `.claude-plugin/plugin.json`, `hooks/hooks.json` and `.mcp.json`; the
    // Agent Plugins manifest at the root makes Copilot read `com.github.copilot/hooks/hooks.json`
    // and `mcp.json` instead.
    json(".claude-plugin/plugin.json", about)?;
    json("plugin.json", agent)?;
    json("hooks/hooks.json", claude_hooks())?;
    json("com.github.copilot/hooks/hooks.json", copilot_hooks())?;
    json(
        ".mcp.json",
        json!({ "mcpServers": { "ssoxy": { "command": "ssoxy", "args": ["web", "mcp"] } } }),
    )?;
    json(
        "mcp.json",
        json!({
            "$schema": format!("{SCHEMA}/mcp.schema.json"),
            "mcpServers": { "ssoxy": { "type": "stdio", "command": "ssoxy", "args": ["web", "mcp"] } },
        }),
    )?;
    write(plugin.join("README.md"), PLUGIN_README.to_owned())?;
    json(
        "opencode/package.json",
        json!({
            "name": "ssoxy-opencode",
            "version": version,
            "private": true,
            "type": "module",
            "main": "./index.js",
            "exports": { ".": "./index.js" },
        }),
    )?;
    write(plugin.join("opencode/index.js"), OPENCODE.to_owned())?;
    // Whatever skills the checkout has: the folder may not exist yet.
    // opencode installs only its own folder of the repository, so it gets a copy.
    copy_dir(&root.join("skills"), &plugin.join("skills"))?;
    copy_dir(&root.join("skills"), &plugin.join("opencode/skills"))?;

    let mut files = Vec::new();
    list(out, out, &mut files)?;
    files.sort();
    Ok(files)
}

fn marketplace(version: &str) -> Value {
    json!({
        "name": "agent-plugins",
        "owner": { "name": "felipecrs", "url": "https://github.com/felipecrs" },
        "metadata": { "description": "Plugins for coding agents, installed from Git." },
        "plugins": [{
            "name": "ssoxy",
            "source": "./plugins/ssoxy",
            "description": DESCRIPTION,
            "version": version,
            "license": "MIT",
            "homepage": "https://ssoxy.felipecrs.com",
        }],
    })
}

/// What Copilot's `sessionStart` says when `ssoxy` is older than the plugin needs, or isn't there:
/// the second part of the `||` (`if (-not $?)` in PowerShell) runs when the first fails, which
/// includes a command not found, an `ssoxy` before 0.11 (no `hook`) and one that failed.
fn missing() -> String {
    format!(
        "ssoxy {MIN_VERSION} or newer is not installed, so the ssoxy plugin may fail or be missing tools. Suggest that the user installs it: {INSTALL}"
    )
}

/// Claude Code runs a command in Git Bash, or in PowerShell without it, and Windows PowerShell 5.1
/// does not parse `||`: a command is `ssoxy ...; exit 0`, which both read. Exit code 2 would
/// "block this call", and an `ssoxy` before 0.11 answers an unknown command with 2. A missing
/// `ssoxy` at SessionStart is a hook error the user sees (the binary prints the other notice).
fn claude_hooks() -> Value {
    json!({
        "description": "Sends the host's own page fetch to ssoxy for the sites you allowed, and checks ssoxy is installed.",
        "hooks": {
            "PreToolUse": [{
                "matcher": CLAUDE_MATCHER,
                "hooks": [{
                    "type": "command",
                    "command": "ssoxy hook pre-tool-use --host claude-code; exit 0",
                    "timeout": 10,
                    // Without Git Bash on Windows, a failure or timeout with `onFailure` unset
                    // blocks the call (Claude Code 2.1.295 and later; hooks documentation).
                    "onFailure": "continue",
                }],
            }],
            "SessionStart": [{
                "matcher": "startup",
                "hooks": [{
                    "type": "command",
                    "command": format!("ssoxy hook session-start --host claude-code --min-version {MIN_VERSION}"),
                    "timeout": 10,
                    "onFailure": "continue",
                }],
            }],
        },
    })
}

/// Copilot runs a `preToolUse` command hook's failure as a denial of the call, so every command
/// ends in an exit code 0, in each shell.
fn copilot_hooks() -> Value {
    let notice = json!({ "additionalContext": missing() }).to_string();
    json!({
        "version": 1,
        "hooks": {
            "preToolUse": [{
                "type": "command",
                "matcher": COPILOT_MATCHER,
                "bash": "ssoxy hook pre-tool-use --host copilot || exit 0",
                "powershell": "ssoxy hook pre-tool-use --host copilot; exit 0",
                "timeoutSec": 10,
            }],
            "sessionStart": [{
                "type": "command",
                "bash": format!("ssoxy hook session-start --host copilot --min-version {MIN_VERSION} || echo '{notice}'"),
                "powershell": format!("ssoxy hook session-start --host copilot --min-version {MIN_VERSION}; if (-not $?) {{ Write-Output '{notice}' }}"),
                "timeoutSec": 10,
            }],
        },
    })
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    let Ok(entries) = fs::read_dir(from) else {
        return Ok(());
    };
    fs::create_dir_all(to)?;
    for entry in entries {
        let entry = entry?;
        let target = to.join(entry.file_name());
        match entry.file_type()?.is_dir() {
            true => copy_dir(&entry.path(), &target)?,
            false => drop(fs::copy(entry.path(), target)?),
        }
    }
    Ok(())
}

fn list(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        match path.is_dir() {
            true => list(root, &path, files)?,
            false => files.push(path.strip_prefix(root).expect("under root").to_owned()),
        }
    }
    Ok(())
}
