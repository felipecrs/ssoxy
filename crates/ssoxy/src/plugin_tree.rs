//! Tests of the agent plugin's tree (ADR 0046). The generator is `cargo xtask plugins`'s, included
//! here so that every `ssoxy` command line the tree holds is read by the real command-line parser,
//! and a tree that has drifted from the commands fails a test, not a user's session.
use super::Cli;
use clap::Parser;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[path = "../../../xtask/src/plugins.rs"]
mod generator;

/// A release of the plugin, newer than the oldest ssoxy its files work with.
const VERSION: &str = "0.12.3";
const MIN_VERSION: &str = "0.11.0";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The tree, written to a folder that goes with `TempDir`.
fn tree() -> (tempfile::TempDir, PathBuf, Vec<PathBuf>) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let files = generator::build(&out, VERSION, &root()).unwrap();
    (dir, out, files)
}

fn json(out: &Path, file: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(out.join(file)).unwrap()).unwrap()
}

/// Every string in a JSON document.
fn strings<'a>(v: &'a Value, into: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => into.push(s),
        Value::Array(a) => a.iter().for_each(|v| strings(v, into)),
        Value::Object(o) => o.values().for_each(|v| strings(v, into)),
        _ => {}
    }
}

/// The `ssoxy` commands a shell line runs: the parts between `||` and `;` that start with `ssoxy`.
/// What an `echo` says is not one.
fn shell_commands(line: &str) -> Vec<String> {
    line.split("||")
        .flat_map(|part| part.split(';'))
        .map(str::trim)
        .filter(|part| part.starts_with("ssoxy "))
        .map(str::to_owned)
        .collect()
}

/// The `ssoxy` commands in a Markdown text: the code spans that start with it.
fn spans(markdown: &str) -> Vec<String> {
    let spans = markdown.split('`').skip(1).step_by(2);
    spans
        .filter(|s| s.starts_with("ssoxy "))
        .map(str::to_owned)
        .collect()
}

/// The arguments the opencode script gives `ssoxy`: the lines marked `// ssoxy args`.
fn script_commands(js: &str) -> Vec<String> {
    let lines = js.lines().filter(|l| l.ends_with("// ssoxy args"));
    lines
        .map(|l| {
            let list = l.split_once('[').unwrap().1.split_once(']').unwrap().0;
            let words: Vec<_> = list
                .split(',')
                .map(|w| w.trim().trim_matches('"'))
                .collect();
            format!("ssoxy {}", words.join(" "))
        })
        .collect()
}

fn parses(command: &str) {
    let words = command.split_whitespace().map(|w| w.trim_matches('\''));
    if let Err(e) = Cli::try_parse_from(words) {
        panic!("`{command}` does not parse: {e}");
    }
}

#[test]
fn the_tree_has_what_each_host_reads() {
    let (_dir, _out, files) = tree();
    let mut expected: BTreeSet<String> = [
        ".claude-plugin/marketplace.json",
        ".github/plugin/marketplace.json",
        ".github/workflows/validate.yml",
        "README.md",
        "plugins/ssoxy/.claude-plugin/plugin.json",
        "plugins/ssoxy/.mcp.json",
        "plugins/ssoxy/README.md",
        "plugins/ssoxy/com.github.copilot/hooks/hooks.json",
        "plugins/ssoxy/hooks/hooks.json",
        "plugins/ssoxy/mcp.json",
        "plugins/ssoxy/opencode/index.js",
        "plugins/ssoxy/opencode/package.json",
        "plugins/ssoxy/plugin.json",
    ]
    .map(String::from)
    .into();
    if root().join("LICENSE").exists() {
        expected.insert("LICENSE".into());
    }
    // Whatever skills this checkout has, for every host: the folder may not be there yet.
    let mut skills = Vec::new();
    let mut walk = vec![root().join("skills")];
    while let Some(dir) = walk.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => walk.push(path),
                false => skills.push(path.strip_prefix(root().join("skills")).unwrap().to_owned()),
            }
        }
    }
    for skill in skills {
        for at in ["plugins/ssoxy/skills", "plugins/ssoxy/opencode/skills"] {
            expected.insert(format!(
                "{at}/{}",
                skill.to_string_lossy().replace('\\', "/")
            ));
        }
    }
    let files: BTreeSet<String> = files
        .iter()
        .map(|f| f.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(files, expected);
}

#[test]
fn every_ssoxy_command_in_the_tree_parses() {
    let (_dir, out, _) = tree();
    let mut found = BTreeSet::new();
    for file in [
        "plugins/ssoxy/hooks/hooks.json",
        "plugins/ssoxy/com.github.copilot/hooks/hooks.json",
    ] {
        let doc = json(&out, file);
        let mut all = Vec::new();
        strings(&doc, &mut all);
        found.extend(all.into_iter().flat_map(shell_commands));
    }
    for file in ["plugins/ssoxy/.mcp.json", "plugins/ssoxy/mcp.json"] {
        let server = &json(&out, file)["mcpServers"]["ssoxy"];
        let args: Vec<_> = server["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        found.insert(format!(
            "{} {}",
            server["command"].as_str().unwrap(),
            args.join(" ")
        ));
    }
    for file in ["README.md", "plugins/ssoxy/README.md"] {
        found.extend(spans(&std::fs::read_to_string(out.join(file)).unwrap()));
    }
    found.extend(script_commands(
        &std::fs::read_to_string(out.join("plugins/ssoxy/opencode/index.js")).unwrap(),
    ));
    for command in &found {
        parses(command);
    }
    // Each command the hosts run is among them, so that finding none can't pass.
    for expected in [
        "ssoxy hook pre-tool-use --host claude-code",
        "ssoxy hook session-start --host claude-code --min-version 0.11.0",
        "ssoxy hook pre-tool-use --host copilot",
        "ssoxy hook session-start --host copilot --min-version 0.11.0",
        "ssoxy hook pre-tool-use --host opencode",
        "ssoxy hook pre-tool-use --host hermes",
        "ssoxy web mcp",
        "ssoxy allow add <host>",
        "ssoxy web fetch <url>",
    ] {
        assert!(
            found.contains(expected),
            "{expected} is not in the tree: {found:#?}"
        );
    }
}

/// A host reads a hook that fails as a refusal: Claude Code an exit code of 2, which an `ssoxy`
/// before 0.11 answers an unknown command with, and Copilot any exit code but 0 (ADR 0046).
#[test]
fn no_pre_tool_use_hook_can_fail() {
    let (_dir, out, _) = tree();
    let claude = json(&out, "plugins/ssoxy/hooks/hooks.json");
    let hook = &claude["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "WebFetch|WebSearch");
    // Claude Code runs it in PowerShell without Git Bash, and Windows PowerShell 5.1 does not
    // parse `||` or `&&`: `; exit 0` reads the same in both shells.
    let command = hook["hooks"][0]["command"].as_str().unwrap();
    assert!(command.ends_with("; exit 0"), "{command}");
    // Claude Code without Git Bash blocks the call when a hook fails, unless told not to.
    assert_eq!(hook["hooks"][0]["onFailure"], "continue");
    // The plugin asks for the oldest ssoxy its files work with, not for its own release.
    let start = claude["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        start.ends_with(&format!("--min-version {MIN_VERSION}")),
        "{start}"
    );
    for command in [command, start] {
        assert!(
            !command.contains("||") && !command.contains("&&"),
            "{command}"
        );
    }
    assert_eq!(
        claude["hooks"]["SessionStart"][0]["hooks"][0]["onFailure"],
        "continue"
    );
    let copilot = json(&out, "plugins/ssoxy/com.github.copilot/hooks/hooks.json");
    let hook = &copilot["hooks"]["preToolUse"][0];
    assert!(hook["bash"].as_str().unwrap().ends_with("|| exit 0"));
    assert!(hook["powershell"].as_str().unwrap().ends_with("; exit 0"));
    assert!(hook["matcher"].as_str().unwrap().contains("web_fetch"));
}

#[test]
fn the_manifests_agree() {
    let (_dir, out, _) = tree();
    let claude = json(&out, ".claude-plugin/marketplace.json");
    assert_eq!(claude, json(&out, ".github/plugin/marketplace.json"));
    let entry = &claude["plugins"][0];
    let claude_plugin = json(&out, "plugins/ssoxy/.claude-plugin/plugin.json");
    let agent_plugin = json(&out, "plugins/ssoxy/plugin.json");
    for plugin in [&claude_plugin, &agent_plugin] {
        assert_eq!(
            (&plugin["name"], &plugin["version"]),
            (&entry["name"], &entry["version"])
        );
    }
    assert_eq!(entry["version"], VERSION);
    assert_eq!(entry["source"], "./plugins/ssoxy");
    assert_eq!(
        agent_plugin["$schema"],
        "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json"
    );
    // Hermes' call deadline for the server (ADR 0062); only the Agent Plugins manifest has it.
    assert_eq!(
        agent_plugin["extensions"]["com.nousresearch.hermes"]["servers"]["ssoxy"]["timeout"],
        900
    );
    assert!(claude_plugin.get("extensions").is_none());
    let mcp = json(&out, "plugins/ssoxy/mcp.json");
    assert_eq!(
        mcp["$schema"],
        "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json"
    );
    // The opencode folder is what opencode installs: it names the version too.
    assert_eq!(
        json(&out, "plugins/ssoxy/opencode/package.json")["version"],
        VERSION
    );
}

#[test]
fn a_folder_with_other_files_is_not_written_over() {
    let dir = tempfile::tempdir().unwrap();
    // Nor a git clone, which may be empty or hold only what the plugin repository does.
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    assert!(generator::build(dir.path(), VERSION, &root()).is_err());
    std::fs::remove_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join("mine.txt"), "").unwrap();
    assert!(generator::build(dir.path(), VERSION, &root()).is_err());
    // An earlier output is replaced.
    let out = dir.path().join("again");
    generator::build(&out, VERSION, &root()).unwrap();
    generator::build(&out, VERSION, &root()).unwrap();
}
