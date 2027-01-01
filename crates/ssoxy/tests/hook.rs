//! `ssoxy hook` as a host runs it (docs/adr/0046-agent-plugins.md): the host's JSON on stdin, its own
//! deny on stdout, exit code 0 whatever happens. No browser is touched and no extension is
//! connected: the decision is the config file's and the catalog's, and the one question put to the
//! machine is whether the extension is there.
use ssoxy_extension::{PROTOCOL, encode, read_frame};
use std::io::Write;
use std::process::{Child, Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    /// A home whose config file says `config`.
    fn new(config: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.jsonc"), config).unwrap();
        Home { dir }
    }

    /// Runs the hook for `host`, with `input` on stdin: its exit code (always 0, asserted) and
    /// stdout.
    fn hook(&self, event: &str, host: &str, input: &str) -> String {
        let endpoint = self.endpoint();
        let mut child = Command::new(BIN)
            .args(["hook", event, "--host", host])
            .env("SSOXY_HOME", self.dir.path().join("home"))
            .env("SSOXY_CONFIG", self.dir.path().join("config.jsonc"))
            .env("SSOXY_ENDPOINT", endpoint)
            .env("SSOXY_NO_OPEN", "1")
            // Where Linux and macOS keep the host manifests: none of this machine's.
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ssoxy");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "a hook never fails the host");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Where this home's extension hosts listen: its own, never a real one.
    fn endpoint(&self) -> String {
        match cfg!(windows) {
            true => format!(
                r"\\.\pipe\ssoxy-test-{}",
                self.dir.path().file_name().unwrap().to_string_lossy()
            ),
            false => self.dir.path().join("host.sock").display().to_string(),
        }
    }

    /// An extension connected in `browser`: the native host the browser would start, which
    /// listens once the extension says hello. Alive until it is killed.
    fn extension(&self, browser: &str) -> Child {
        let mut host = Command::new(BIN)
            .arg("chrome-extension://test/")
            .env("SSOXY_ENDPOINT", self.endpoint())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn the native host");
        let hello = serde_json::json!({
            "type": "hello", "protocol": PROTOCOL, "version": "0.11.0", "browser": browser,
        });
        let stdin = host.stdin.as_mut().unwrap();
        stdin
            .write_all(&encode(hello.to_string().as_bytes()))
            .unwrap();
        stdin.flush().unwrap();
        // `ready`: it listens.
        read_frame(host.stdout.as_mut().unwrap())
            .unwrap()
            .expect("ready");
        host
    }

    /// Registers a native host for Chrome, as `ssoxy setup` does: with no extension connected,
    /// the browser is then only closed.
    fn register(&self) {
        let profile = match () {
            () if cfg!(windows) => "home/hosts/chrome",
            () if cfg!(target_os = "macos") => {
                "Library/Application Support/Google/Chrome/NativeMessagingHosts"
            }
            () => "google-chrome/NativeMessagingHosts",
        };
        let dir = self.dir.path().join(profile);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = serde_json::json!({ "path": BIN });
        std::fs::write(
            dir.join("io.github.felipecrs.ssoxy.json"),
            manifest.to_string(),
        )
        .unwrap();
    }

    fn state(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("home/state/hook-denied.json"))
            .unwrap_or_default()
    }
}

fn fetch(session: &str, url: &str) -> String {
    serde_json::json!({
        "session_id": session, "tool_name": "WebFetch", "tool_input": { "url": url, "prompt": "p" },
    })
    .to_string()
}

const ALLOWED: &str = r#"{ "allow": ["*.docs.test-site.example"], "method": "cookies" }"#;

#[test]
fn claude_code_gets_its_deny_once_and_the_second_try_goes_through() {
    let home = Home::new(ALLOWED);
    let call = fetch("s1", "https://a.docs.test-site.example/page?x=1");
    let denied = home.hook("pre-tool-use", "claude-code", &call);
    let v: serde_json::Value = serde_json::from_str(&denied).unwrap();
    let out = &v["hookSpecificOutput"];
    assert_eq!(out["hookEventName"], "PreToolUse");
    assert_eq!(out["permissionDecision"], "deny");
    let reason = out["permissionDecisionReason"].as_str().unwrap();
    assert!(
        reason.contains("ssoxy web fetch 'https://a.docs.test-site.example/page?x=1'"),
        "{reason}"
    );
    // The same page again, in the same session: the agent chose WebFetch, so it goes through.
    assert_eq!(home.hook("pre-tool-use", "claude-code", &call), "");
    // The state keeps no URL.
    assert!(!home.state().contains("test-site"), "{}", home.state());
    // Another session, or another page, is stopped as before.
    assert!(
        home.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s2", "https://a.docs.test-site.example/page?x=1")
        )
        .contains("deny")
    );
    assert!(
        home.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s1", "https://a.docs.test-site.example/other")
        )
        .contains("deny")
    );
}

#[test]
fn copilot_vscode_and_opencode_get_the_flat_deny() {
    let home = Home::new(ALLOWED);
    let cli = r#"{"sessionId":"c1","toolName":"web_fetch","toolArgs":"{\"url\":\"https://a.docs.test-site.example/\"}"}"#;
    let vscode = r#"{"session_id":"v1","tool_name":"fetch_webpage","tool_input":{"urls":["https://a.docs.test-site.example/"]}}"#;
    for (host, input) in [
        ("copilot", cli),
        ("vscode", vscode),
        (
            "opencode",
            &fetch("o1", "https://a.docs.test-site.example/"),
        ),
    ] {
        let v: serde_json::Value =
            serde_json::from_str(&home.hook("pre-tool-use", host, input)).unwrap();
        assert_eq!(v["permissionDecision"], "deny", "{host}");
        assert!(
            v["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .contains("ssoxy web fetch")
        );
    }
}

#[test]
fn what_is_not_the_hooks_goes_through_without_a_word() {
    let home = Home::new(ALLOWED);
    for input in [
        // A host nobody allowed, and no catalog entry for.
        fetch("s", "https://elsewhere.example/page"),
        // Another tool, and a call that is not JSON.
        r#"{"tool_name":"Bash","tool_input":{"command":"curl https://a.docs.test-site.example/"}}"#
            .to_owned(),
        "not json".to_owned(),
        String::new(),
    ] {
        assert_eq!(
            home.hook("pre-tool-use", "claude-code", &input),
            "",
            "{input}"
        );
    }
    // A search, which only the user's config turns on.
    let search = r#"{"session_id":"s","tool_name":"WebSearch","tool_input":{"query":"rust"}}"#;
    assert_eq!(home.hook("pre-tool-use", "claude-code", search), "");
    let on = Home::new(r#"{ "method": "cookies", "hook": { "search": true } }"#);
    assert!(
        on.hook("pre-tool-use", "claude-code", search)
            .contains("ssoxy web search 'rust'")
    );
    // The fetch redirect turned off.
    let off = Home::new(
        r#"{ "allow": ["a.docs.test-site.example"], "method": "cookies", "hook": { "fetch": false } }"#,
    );
    assert_eq!(
        off.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s", "https://a.docs.test-site.example/")
        ),
        ""
    );
}

#[test]
fn without_the_extension_or_with_a_broken_config_the_call_goes_through() {
    // The extension method, with no extension connected: ssoxy could not load the page.
    let home = Home::new(r#"{ "allow": ["a.docs.test-site.example"] }"#);
    assert_eq!(
        home.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s", "https://a.docs.test-site.example/")
        ),
        ""
    );
    let broken = Home::new("{ not json");
    assert_eq!(
        broken.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s", "https://www.kabum.com.br/x")
        ),
        ""
    );
}

/// ADR 0106: with the browser closed, a catalog page still loads, without the session.
#[test]
fn a_closed_browser_stops_a_catalog_page_it_can_still_read() {
    let home = Home::new(r#"{ "allow": ["a.docs.test-site.example"] }"#);
    home.register();
    let page = fetch("s", "https://www.kabum.com.br/x");
    let out = home.hook("pre-tool-use", "claude-code", &page);
    assert!(out.contains("without your session"), "{out}");
    // What only the session could read is left to the host's tool, and so is everything with
    // the quiet tier off.
    let mine = fetch("s", "https://a.docs.test-site.example/");
    assert_eq!(home.hook("pre-tool-use", "claude-code", &mine), "");
    let off = Home::new(r#"{ "web": { "quiet": false } }"#);
    off.register();
    assert_eq!(off.hook("pre-tool-use", "claude-code", &page), "");
}

#[test]
fn a_catalog_host_is_stopped_with_nothing_allowed() {
    let home = Home::new(r#"{ "method": "cookies" }"#);
    assert!(
        home.hook(
            "pre-tool-use",
            "claude-code",
            &fetch("s", "https://www.kabum.com.br/produto")
        )
        .contains("deny")
    );
}

#[test]
fn an_extension_in_two_browsers_is_still_an_extension() {
    // `ssoxy web` asks which browser when there are two, and says so: the hook does not give up.
    let home = Home::new(r#"{ "allow": ["a.docs.test-site.example"] }"#);
    let call = fetch("s", "https://a.docs.test-site.example/");
    assert_eq!(home.hook("pre-tool-use", "claude-code", &call), "");
    let mut hosts = [home.extension("chrome"), home.extension("brave")];
    let out = home.hook("pre-tool-use", "claude-code", &call);
    assert!(out.contains("deny"), "{out}");
    // With two, the agent is told to pick one, so it does not spend a round on the question.
    assert!(out.contains("--browser <name>"), "{out}");
    // The config's browser, when it is not the one that is connected, is not ready.
    let other = Home::new(r#"{ "allow": ["a.docs.test-site.example"], "browser": "brave" }"#);
    let mut host = other.extension("chrome");
    assert_eq!(other.hook("pre-tool-use", "claude-code", &call), "");
    for h in hosts.iter_mut().chain([&mut host]) {
        let _ = h.kill();
    }
}

#[test]
fn an_intranet_name_the_user_allowed_is_stopped() {
    let home = Home::new(r#"{ "allow": ["wiki"], "method": "cookies" }"#);
    let out = home.hook(
        "pre-tool-use",
        "claude-code",
        &fetch("s", "http://wiki/Home"),
    );
    assert!(out.contains("deny"), "{out}");
}

#[test]
fn arguments_the_hook_can_not_read_still_pass_the_call() {
    let home = Home::new("{}");
    let bad: [&[&str]; 3] = [
        &["hook", "pre-tool-use", "--host", "bogus"],
        &["hook", "pre-tool-use"],
        &["hook", "nope"],
    ];
    for args in bad {
        let out = Command::new(BIN)
            .args(args)
            .env("SSOXY_HOME", home.dir.path().join("home"))
            .env("SSOXY_CONFIG", home.dir.path().join("config.jsonc"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn a_copilot_plugin_keeps_its_state_in_its_own_data_folder() {
    let home = Home::new(ALLOWED);
    let data = home.dir.path().join("plugin-data");
    let call = fetch("s", "https://a.docs.test-site.example/");
    let run = || {
        let mut child = Command::new(BIN)
            .args(["hook", "pre-tool-use", "--host", "copilot"])
            .env("SSOXY_HOME", home.dir.path().join("home"))
            .env("SSOXY_CONFIG", home.dir.path().join("config.jsonc"))
            .env("COPILOT_PLUGIN_DATA", &data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(call.as_bytes())
            .unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    assert!(run().contains("deny"));
    assert_eq!(run(), "");
    assert!(data.join("hook-denied.json").exists());
    assert_eq!(home.state(), "");
}

/// What Hermes Agent 1.0.3 wrote on stdin for `web_extract` with two pages (captured from its
/// shell-hook runner, docs/adr/0062-hermes-agent.md).
const HERMES_TWO: &str = r#"{"hook_event_name": "pre_tool_call", "tool_name": "web_extract", "tool_input": {"urls": ["https://elsewhere.example/a", "https://a.docs.test-site.example/b"]}, "session_id": "S1", "cwd": "D:\\Repos\\ssoxy", "profile": "default", "extra": {"task_id": "T1", "tool_call_id": "C1", "turn_id": "", "api_request_id": "", "middleware_trace": [], "conversation_id": "", "telemetry_schema_version": "hermes.observer.v1", "kanban_task_id": ""}}"#;

#[test]
fn hermes_gets_its_own_block_for_a_call_with_several_pages_and_the_second_try_passes() {
    let home = Home::new(ALLOWED);
    let out = home.hook("pre-tool-use", "hermes", HERMES_TWO);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    // Hermes' dialect, and nothing of Claude's: that one blocks nothing there.
    assert_eq!(v["action"], "block", "{out}");
    assert!(v.get("hookSpecificOutput").is_none() && v.get("permissionDecision").is_none());
    let message = v["message"].as_str().unwrap();
    assert!(
        message.contains("ssoxy web fetch 'https://a.docs.test-site.example/b'"),
        "{message}"
    );
    assert!(!message.contains("elsewhere"), "{message}");
    // The retry the message recommends goes through, with the known page alone and with the same
    // pages again; the page that is not ssoxy's, alone, was never stopped.
    let known = r#"{"session_id":"S1","tool_name":"web_extract","tool_input":{"urls":["https://a.docs.test-site.example/b"]}}"#;
    assert_eq!(home.hook("pre-tool-use", "hermes", known), "");
    assert_eq!(home.hook("pre-tool-use", "hermes", HERMES_TWO), "");
    let rest = HERMES_TWO.replace(
        r#""https://a.docs.test-site.example/b""#,
        r#""https://x.example/""#,
    );
    assert_eq!(home.hook("pre-tool-use", "hermes", &rest), "");
    // Another host's one-page rule is as it was: two pages, not the hook's.
    let home = Home::new(ALLOWED);
    assert_eq!(home.hook("pre-tool-use", "vscode", HERMES_TWO), "");
}

#[test]
fn hermes_search_is_the_users_to_turn_on_and_its_session_start_is_silent() {
    let search =
        r#"{"session_id":"S","tool_name":"web_search","tool_input":{"query":"rust","limit":5}}"#;
    assert_eq!(
        Home::new(ALLOWED).hook("pre-tool-use", "hermes", search),
        ""
    );
    let on = Home::new(r#"{ "method": "cookies", "hook": { "search": true } }"#);
    let v: serde_json::Value =
        serde_json::from_str(&on.hook("pre-tool-use", "hermes", search)).unwrap();
    assert_eq!(v["action"], "block");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("ssoxy web search 'rust'")
    );
    assert_eq!(
        on.hook("session-start", "hermes", "{}"),
        "",
        "a Hermes hook is a line of config.yaml"
    );
}

#[test]
fn the_reason_names_the_browsers_without_debug_text() {
    let home = Home::new(r#"{ "allow": ["a.docs.test-site.example"] }"#);
    let mut hosts = [home.extension("chrome"), home.extension("brave")];
    let out = home.hook(
        "pre-tool-use",
        "claude-code",
        &fetch("s", "https://a.docs.test-site.example/"),
    );
    assert!(out.contains("one of chrome, brave with"), "{out}");
    assert!(!out.to_lowercase().contains("some("), "{out}");
    for h in &mut hosts {
        let _ = h.kill();
    }
}
