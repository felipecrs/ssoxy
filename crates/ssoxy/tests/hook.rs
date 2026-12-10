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
