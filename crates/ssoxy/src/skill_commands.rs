//! The `ssoxy` command lines the skills in `skills/` teach: each parses with the CLI, and each
//! `run` (a `shim add` saves one) passes the checks `run` makes before it starts a command, so a
//! renamed flag or a line that can't work fails here and not in an agent's session. The recipes
//! under `skills/*/references` are copies of the docs pages, so this covers theirs too.
use super::{Cli, Command};
use clap::Parser as _;
use clap::error::ErrorKind::{
    DisplayHelp, DisplayHelpOnMissingArgumentOrSubcommand, DisplayVersion, InvalidValue,
    MissingRequiredArgument,
};
use clap::error::{ContextKind, ContextValue};
use std::path::{Path, PathBuf};

/// Text of a shell segment that names ssoxy without being a command of its own, with the reason. Any
/// other segment of a shell line that names it but doesn't start with `ssoxy` fails the test: a
/// line like `x=$(ssoxy ...)` would otherwise go unchecked.
const NOT_COMMANDS: &[(&str, &str)] = &[(
    "command -v ssoxy",
    "install-tools.md checks what a login shell finds",
)];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// A shell block or a host entry: the whole command.
    Whole,
    /// Inline code in prose, which may name a command without its arguments.
    Mention,
}

struct Line {
    file: String,
    argv: Vec<String>,
    kind: Kind,
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => markdown_files(&path, out),
            false if path.extension().is_some_and(|e| e == "md") => out.push(path),
            false => {}
        }
    }
}

/// Whether a host entry's `command` is ssoxy: `ssoxy`, `ssoxy.exe`, or a path to either.
fn is_ssoxy(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    name.strip_suffix(".exe").unwrap_or(name) == "ssoxy"
}

/// The argument lists of `{"command": "ssoxy", "args": [...]}` anywhere in `value`.
fn host_entries(value: &serde_json::Value, out: &mut Vec<Vec<String>>) {
    match value {
        serde_json::Value::Object(map) => {
            if map
                .get("command")
                .and_then(|c| c.as_str())
                .is_some_and(is_ssoxy)
                && let Some(args) = map.get("args").and_then(|a| a.as_array())
            {
                let args = args.iter().filter_map(|a| a.as_str());
                out.push(
                    ["ssoxy"]
                        .into_iter()
                        .chain(args)
                        .map(str::to_owned)
                        .collect(),
                );
            }
            map.values().for_each(|v| host_entries(v, out));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| host_entries(v, out)),
        _ => {}
    }
}

/// `text` without `//` comments, as JSONC has them: not those inside a string.
fn without_comments(text: &str) -> String {
    let mut out = String::new();
    let (mut in_string, mut escaped, mut chars) = (false, false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (in_string, c) {
            (true, _) if escaped => escaped = false,
            (true, '\\') => escaped = true,
            (true, '"') => in_string = false,
            (false, '"') => in_string = true,
            (false, '/') if chars.peek() == Some(&'/') => {
                while chars.next_if(|&n| n != '\n').is_some() {}
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// Whether `token` puts ssoxy where a command goes inside something else: `x=$(ssoxy`, `` `ssoxy ``.
fn runs_ssoxy(token: &str) -> bool {
    token == "ssoxy"
        || token
            .strip_suffix("ssoxy")
            .is_some_and(|rest| rest.ends_with(['=', '(', '`']))
}

/// The commands of a shell block: a line that starts with `ssoxy` (after a `$`, `>` or `PS>`
/// prompt), or a segment of one cut at `&&`, `||`, `;` and `|`. A line continues with `\` or a
/// backtick, and a command with a quote left open goes on to the next lines. Other lines are text
/// (output, `export PATH=...`, prose with an apostrophe) and not read, except that a segment that
/// runs ssoxy inside something else, as `x=$(ssoxy ...)` does, can't be checked and fails unless
/// `NOT_COMMANDS` lists it.
fn shell_commands(file: &str, body: &str, out: &mut Vec<Line>) {
    let lines: Vec<&str> = body.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let mut text = lines[i].trim().to_owned();
        i += 1;
        while text.ends_with(['\\', '`']) && i < lines.len() {
            text.pop();
            text.push(' ');
            text.push_str(lines[i].trim());
            i += 1;
        }
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let command = |t: &str| {
            let t = t.trim_start_matches("PS>").trim_start_matches(['$', '>']);
            t.trim_start().starts_with("ssoxy ")
        };
        let mut tokens = shlex::split(&text);
        while tokens.is_none() && command(&text) && i < lines.len() {
            text.push('\n');
            text.push_str(lines[i]);
            i += 1;
            tokens = shlex::split(&text);
        }
        let Some(tokens) = tokens else {
            assert!(!command(&text), "{file}: unbalanced quotes: {text}");
            continue;
        };
        let mut tokens = tokens.as_slice();
        while let [first, rest @ ..] = tokens
            && matches!(first.as_str(), "$" | ">" | "PS>")
        {
            tokens = rest;
        }
        for segment in tokens.split(|t| matches!(t.as_str(), "&&" | "||" | ";" | "|")) {
            let Some(first) = segment.first() else {
                continue;
            };
            if first == "ssoxy" {
                out.push(Line {
                    file: file.to_owned(),
                    argv: segment.to_vec(),
                    kind: Kind::Whole,
                });
            } else if segment.iter().any(|t| runs_ssoxy(t)) {
                let text = segment.join(" ");
                let allowed = NOT_COMMANDS.iter().any(|(part, _)| text.contains(part));
                assert!(
                    allowed,
                    "{file}: `{text}` runs ssoxy inside something else, so it can't be checked: \
                     write the command on its own line, or list it in NOT_COMMANDS"
                );
            }
        }
    }
}

/// Every command line of every Markdown file under `root`.
fn lines(root: &Path) -> Vec<Line> {
    let mut files = Vec::new();
    markdown_files(root, &mut files);
    files.sort();
    assert!(files.len() > 10, "{files:?}");
    let mut out = Vec::new();
    for path in &files {
        let file = path
            .strip_prefix(root)
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/");
        let text = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        // The fence being read: its marker, its language and its lines. A fence may sit under a
        // list item, and `~~~` fences too; one with no language is text.
        let mut block: Option<(&str, String, String)> = None;
        for line in text.lines() {
            let trimmed = line.trim_start();
            let fence = ["```", "~~~"]
                .into_iter()
                .find_map(|m| Some((m, trimmed.strip_prefix(m)?)));
            match (&mut block, fence) {
                (None, Some((marker, lang))) => {
                    block = Some((marker, lang.trim().to_owned(), String::new()))
                }
                (Some((marker, lang, body)), Some((m, _))) if *marker == m => {
                    match lang.as_str() {
                        "json" | "jsonc" => {
                            if body.contains("ssoxy") {
                                let json = serde_json::from_str(&without_comments(body))
                                    .unwrap_or_else(|e| {
                                        panic!(
                                            "{file}: a block that names ssoxy isn't JSON ({e}):\n{body}"
                                        )
                                    });
                                let mut found = Vec::new();
                                host_entries(&json, &mut found);
                                out.extend(found.into_iter().map(|argv| Line {
                                    file: file.clone(),
                                    argv,
                                    kind: Kind::Whole,
                                }));
                            }
                        }
                        "sh" | "bash" | "zsh" | "shell" | "powershell" | "pwsh" | "console" => {
                            shell_commands(&file, body, &mut out)
                        }
                        _ => {}
                    }
                    block = None;
                }
                (Some((_, _, body)), _) => {
                    body.push_str(line);
                    body.push('\n');
                }
                (None, None) => {
                    // Inline code: `ssoxy allow add app.example.org`.
                    for code in line.split('`').skip(1).step_by(2) {
                        if code.starts_with("ssoxy ") {
                            let argv = shlex::split(code)
                                .unwrap_or_else(|| panic!("{file}: unbalanced quotes: {code}"));
                            out.push(Line {
                                file: file.clone(),
                                argv,
                                kind: Kind::Mention,
                            });
                        }
                    }
                }
            }
        }
        assert!(block.is_none(), "{file}: a code fence is never closed");
    }
    out
}

/// Parses `argv` as the CLI does. `shim add NAME URL OPTIONS` takes its tail as free arguments, so
/// the tail is read again the way `shim add` does, as `ssoxy run URL OPTIONS -- NAME`.
fn check(line: &Line) -> Result<(), String> {
    let at = format!("{}: `{}`", line.file, line.argv.join(" "));
    let tolerated = |e: &clap::Error| {
        let kind = e.kind();
        // A mention may name a command, or a flag, without what it takes.
        let unfinished = [
            MissingRequiredArgument,
            DisplayHelpOnMissingArgumentOrSubcommand,
        ]
        .contains(&kind)
            || (kind == InvalidValue && e.to_string().contains("a value is required for"));
        [DisplayHelp, DisplayVersion].contains(&kind) || (line.kind == Kind::Mention && unfinished)
    };
    // A site's name stands where the URL goes (`ssoxy run app -- app`), and the binary reads its
    // settings from the config file before clap parses. Here the name becomes a URL, and what the
    // site's settings would give (`{url}` in its environment) can't be checked.
    let by_name = std::cell::Cell::new(false);
    let parse = |argv: &[String]| match Cli::try_parse_from(argv) {
        Ok(cli) => Ok(Some(cli)),
        Err(e) if tolerated(&e) => Ok(None),
        Err(e) => {
            let name = match e.get(ContextKind::InvalidValue) {
                Some(ContextValue::String(name)) if e.to_string().contains("<SITE>") => name,
                _ => return Err(format!("{at} doesn't parse: {e}")),
            };
            let url = format!("https://{name}.example.org");
            let argv: Vec<String> = argv
                .iter()
                .map(|a| if a == name { url.clone() } else { a.clone() })
                .collect();
            by_name.set(true);
            Cli::try_parse_from(argv)
                .map(Some)
                .map_err(|e| format!("{at} doesn't parse: {e}"))
        }
    };
    let Some(cli) = parse(&line.argv)? else {
        return Ok(());
    };
    let mut run = match cli.command {
        Command::Run(cmd) => Some(cmd.run),
        _ => None,
    };
    if let [_, shim, add, name, tail @ ..] = line.argv.as_slice()
        && shim == "shim"
        && add == "add"
        && !tail.is_empty()
    {
        let mut argv = vec!["ssoxy".to_owned(), "run".to_owned()];
        argv.extend(tail.iter().cloned());
        if !tail.contains(&"--".to_owned()) {
            argv.extend(["--".to_owned(), name.clone()]);
        }
        run = match parse(&argv)?.map(|cli| cli.command) {
            Some(Command::Run(cmd)) => Some(cmd.run),
            _ => None,
        };
    }
    // The checks `run` makes before it starts: `{url}` and `{token}` in the right places.
    // A mention that parsed in full is held to it as well: the skill's table is mentions.
    match run {
        Some(run) if !by_name.get() => ssoxy_core::run::ensure_target_reachable(&run)
            .map_err(|e| format!("{at} can't run: {e:#}")),
        _ => Ok(()),
    }
}

#[test]
fn the_commands_the_skills_teach_parse_and_can_run() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    let lines = lines(&root);
    let failures: Vec<_> = lines.iter().filter_map(|l| check(l).err()).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // The skill's own steps are among them, so the test can't pass by finding nothing.
    for step in ["setup", "allow", "mcp", "run", "shim"] {
        let found = lines.iter().any(|l| {
            l.file == "ssoxy-connect/SKILL.md" && l.argv.get(1).is_some_and(|w| w == step)
        });
        assert!(found, "SKILL.md teaches no `ssoxy {step}` line");
    }
    let whole = lines.iter().filter(|l| l.kind == Kind::Whole).count();
    assert!(whole > 25, "{whole}");
}
