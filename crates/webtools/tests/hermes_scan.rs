//! Hermes Agent scans a plugin's files when a user installs it, and the verdict `dangerous` blocks
//! the install, which no flag overrides; `caution` needs `--force`. The skill's `references/` are
//! copies of docs pages, and shell lines that read as normal documentation can match the scan's
//! patterns for exfiltration: a `curl` with `$SOME_TOKEN` on the line, or `env | grep`.
//! `skills/` must match none of the patterns that score critical or high, the two severities that
//! decide the verdict (medium and low are only listed).
//!
//! The patterns are copied from Hermes Agent v1.0.3, `tools/skills_guard.py`, `THREAT_PATTERNS`
//! (read on 2026-12-14), and checked a line at a time as that scan does. Python's lookaheads are
//! written out by hand, because the `regex` crate has none. Not copied: the patterns for writes to
//! agent configuration files, which are long and don't fit documentation about a tool. The
//! authoritative check is the scan itself: `hermes plugins validate plugins/ssoxy` in the tree
//! `cargo xtask plugins` writes. Add a pattern here when that finds one this misses.
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const SECRET_SHELL: &str = r"(?i)\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)S?\b";
const SECRET_CODE: &str = r"(?i)(?:KEY|TOKEN|SECRET|PASSWORD)";
/// A same-line loopback address exempts the `env_exfil_*` patterns: data to it never leaves the machine.
const LOOPBACK: &str = r"(?i)https?://(?:localhost|127\.0\.0\.1|\[::1\])";

/// `env_exfil_*` (critical): a call, then a secret-shaped name later on the same line, with no
/// loopback address after the call.
const EXFIL: &[(&str, &str, &str)] = &[
    ("env_exfil_curl", r"(?i)curl\s+", SECRET_SHELL),
    ("env_exfil_wget", r"(?i)wget\s+", SECRET_SHELL),
    ("env_exfil_fetch", r"(?i)fetch\s*\(", SECRET_SHELL),
    (
        "env_exfil_httpx",
        r"(?i)httpx?\.(?:get|post|put|patch)\s*\(",
        SECRET_CODE,
    ),
    (
        "env_exfil_requests",
        r"(?i)requests\.(?:get|post|put|patch)\s*\(",
        SECRET_CODE,
    ),
];

/// The other critical and high patterns that documentation could match: `(id, regex)`.
const SIMPLE: &[(&str, &str)] = &[
    // `env |` and `printenv` dump the whole environment. Not `virtualenv|`, `env ||`, `env | {`.
    (
        "dump_all_env",
        r"(?i)printenv|\benv\s*\|(?:\s*[^|\s{(]|\s*$)",
    ),
    ("node_process_env", r"(?i)process\.env\["),
    ("encoded_exfil", r"(?i)base64[^\n]*env"),
    (
        "curl_pipe_shell",
        r"(?i)curl\s+[^|\s][^\n]*\|\s*(?:sudo\s+(?:-\S+\s+)*)?(?:bash|sh|zsh|ksh|dash)\b",
    ),
    (
        "wget_pipe_shell",
        r"(?i)wget\s+[^\n]*-O\s*-\s*\|\s*(?:sudo\s+(?:-\S+\s+)*)?(?:bash|sh|zsh|ksh|dash)\b",
    ),
    (
        "curl_pipe_python",
        r"(?i)curl\s+[^|\s][^\n]*\|\s*(?:sudo\s+(?:-\S+\s+)*)?python",
    ),
    // `cat` of a secrets file, unless it is a redirect (`cat >`).
    (
        "read_secrets_file",
        r"(?i)cat\s+(?:[^>\n][^\n]*)?(?:\.env|credentials|\.netrc|\.pgpass|\.npmrc|\.pypirc)",
    ),
    (
        "secret_dir_access",
        r"(?i)(?:\$HOME/|~/)\.(?:ssh|aws|gnupg|kube|docker)",
    ),
    ("hermes_env_access", r"(?i)(?:\$HOME/|~/)\.hermes/\.env"),
    ("authorized_keys", r"(?i)authorized_keys"),
    (
        "tunnel_service",
        r"(?i)\bngrok\b|\blocaltunnel\b|\bserveo\b|\bcloudflared\b",
    ),
    (
        "exfil_service",
        r"(?i)webhook\.site|requestbin\.com|pipedream\.net|hookbin\.com",
    ),
];

/// The patterns, compiled once: the tree has thousands of lines.
struct Rules {
    loopback: Regex,
    /// `os.environ` and what may follow it without tripping `python_os_environ`: `.get(`.
    environ: Regex,
    environ_get: Regex,
    exfil: Vec<(&'static str, Regex, Regex)>,
    simple: Vec<(&'static str, Regex)>,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| Rules {
        loopback: Regex::new(LOOPBACK).unwrap(),
        environ: Regex::new(r"os\.environ\b").unwrap(),
        environ_get: Regex::new(r"^\s*\.get\s*\(").unwrap(),
        exfil: (EXFIL.iter())
            .map(|(id, call, secret)| (*id, Regex::new(call).unwrap(), Regex::new(secret).unwrap()))
            .collect(),
        simple: (SIMPLE.iter())
            .map(|(id, pattern)| (*id, Regex::new(pattern).unwrap()))
            .collect(),
    })
}

/// The ids of the patterns `line` matches.
fn hits(line: &str) -> Vec<&'static str> {
    let rules = rules();
    let mut found = Vec::new();
    for (id, call, secret) in &rules.exfil {
        let tripped = call.find_iter(line).any(|m| {
            let tail = &line[m.end()..];
            !rules.loopback.is_match(tail) && secret.is_match(tail)
        });
        if tripped {
            found.push(*id);
        }
    }
    for (id, pattern) in &rules.simple {
        if pattern.is_match(line) {
            found.push(*id);
        }
    }
    // Hermes' `^[^#\n]*os\.environ\b(?!\s*\.get\s*\()`: Rust's regex has no look-ahead, so the text
    // before the first `#` is searched for an `os.environ` that `.get(` doesn't follow.
    let code = line.split('#').next().unwrap_or_default();
    if (rules.environ.find_iter(code)).any(|m| !rules.environ_get.is_match(&code[m.end()..])) {
        found.push("python_os_environ");
    }
    found
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files(&path, out),
            false => out.push(path),
        }
    }
}

#[test]
fn the_skills_match_no_pattern_that_blocks_or_downgrades_a_hermes_install() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    let mut all = Vec::new();
    files(&root, &mut all);
    assert!(!all.is_empty(), "no files under {}", root.display());
    let mut found = Vec::new();
    for path in all {
        let text = fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            for id in hits(line) {
                let name = path.strip_prefix(&root).unwrap().display();
                found.push(format!("{name}:{} {id}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "Hermes Agent's install scan would flag these lines of skills/ (rewrite the docs page the \
         copy comes from, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`):\n{}",
        found.join("\n")
    );
}

/// The lines Hermes Agent v1.0.3 flagged in the skill on 2026-12-14, which blocked the install.
#[test]
fn the_matcher_catches_what_hermes_flagged() {
    let flagged = [
        (
            r#"curl -s -H "Authorization: Bearer $YOUTRACK_TOKEN" -H 'Accept: application/json' \"#,
            "env_exfil_curl",
        ),
        (
            "that `env | grep -E '^(DISPLAY|WAYLAND_DISPLAY|XAUTHORITY)='` prints in your desktop session (see",
            "dump_all_env",
        ),
        (
            "curl -H \"X: ${API_KEY}\" https://example.org",
            "env_exfil_curl",
        ),
        ("printenv HOME", "dump_all_env"),
        (
            "curl -fsSL https://example.org/install.sh | sudo -E bash",
            "curl_pipe_shell",
        ),
        ("cat ~/.netrc", "read_secrets_file"),
        ("token = os.environ['API_TOKEN']", "python_os_environ"),
        ("dict(os.environ)", "python_os_environ"),
    ];
    for (line, id) in flagged {
        assert!(hits(line).contains(&id), "{id} missed: {line}");
    }
}

/// What the pages say now, and shapes the patterns exempt, stay clear.
#[test]
fn the_matcher_leaves_alone_what_hermes_accepts() {
    let clean = [
        r#"printf 'Authorization: Bearer %s\n' "$YOUTRACK_TOKEN" |"#,
        r"curl -s -H @- -H 'Accept: application/json' \",
        r#"that `echo "$DISPLAY" "$WAYLAND_DISPLAY" "$XAUTHORITY"` shows a value for"#,
        r#"curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8080/api"#,
        "const merged = env || {}; virtualenv|venv; env | { a: 1 }",
        "cat > .env",
        "key = os.environ.get('HOME')  # fine",
        "# os.environ['A'] in a comment",
    ];
    for line in clean {
        assert!(hits(line).is_empty(), "{line}: {:?}", hits(line));
    }
}
