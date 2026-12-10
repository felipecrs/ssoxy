//! The extension under enterprise policies, in a real Chrome on a throwaway profile. Each test needs
//! its policy set machine-wide, which CI does one policy at a time on Linux
//! (`/etc/opt/chrome/policies/managed`) and macOS (`/Library/Managed Preferences`), so they are
//! ignored and named `policy_disallowing_*`.
#![cfg(unix)]
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::{config::BrowserKind, testkit as common};
use ssoxy_extension::EXTENSION_ID;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
const WAIT: Duration = Duration::from_secs(30);

fn ssoxy(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .env("SSOXY_STATE_DIR", home)
        .env("SSOXY_CONFIG", common::allow_hosts(home, &["127.0.0.1"])) // the fake site, not the test's subject
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("HOME", home)
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

/// Where `install` writes the extension, with `home` as the home folder.
fn extension(home: &Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/ssoxy/extension")
    } else {
        home.join("ssoxy/extension")
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `install` in `home`, which must succeed, and what it printed.
fn install(home: &Path) -> String {
    let out = ssoxy(home, &["install", "--browser", "chrome", "--unpacked"]);
    assert!(out.status.success(), "install: {}", text(&out.stderr));
    text(&out.stdout)
}

fn launch(profile: &Path) -> cdp::Browser {
    let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
    let flags = ["--headless", "--enable-unsafe-extension-debugging"];
    cdp::Browser::launch(&exe, profile, &flags).unwrap()
}

fn load(browser: &mut cdp::Browser, extension: &Path) -> anyhow::Result<Value> {
    let path = json!({ "path": extension });
    browser.session.call("Extensions.loadUnpacked", path, WAIT)
}

/// Policy: `ExtensionInstallBlocklist` is `["*"]` and `ExtensionInstallAllowlist` names the
/// extension. `install` must say Chrome loads no unpacked extension then, and Chrome must refuse it.
#[test]
#[ignore = "needs a machine policy; CI sets it"]
fn policy_disallowing_unpacked_extensions() {
    let home = tempfile::tempdir().unwrap();
    let said = install(home.path());
    assert!(
        said.contains("ExtensionInstallBlocklist contains \"*\"")
            && said.contains("loads no unpacked extension"),
        "{said}"
    );
    let mut browser = launch(&home.path().join("profile"));
    let loaded = load(&mut browser, &extension(home.path()));
    browser.close();
    let refused = loaded.expect_err("Chrome loaded the unpacked extension despite the policy");
    eprintln!("Chrome refused it, as install said: {refused:#}");
}

/// Policy: `NativeMessagingUserLevelHosts` is false, and CI ran `install --browser chrome --system`
/// as root first. `install` must not ask for it again, and `run` must reach the extension through
/// the machine-wide host from a profile that has no host manifest of its own.
#[test]
#[ignore = "needs a machine policy and a machine-wide host; CI sets both"]
fn policy_disallowing_user_level_hosts() {
    let system = Path::new(if cfg!(target_os = "macos") {
        "/Library/Google/Chrome/NativeMessagingHosts/io.github.felipecrs.ssoxy.json"
    } else {
        "/etc/opt/chrome/native-messaging-hosts/io.github.felipecrs.ssoxy.json"
    });
    assert!(
        system.exists(),
        "run `sudo ssoxy install --browser chrome --system` first"
    );
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    // A private endpoint, never a real host's. The browser hands its environment to the host.
    // SAFETY: CI runs each policy test alone, before this one starts a thread or a process.
    unsafe { std::env::set_var("SSOXY_ENDPOINT", &endpoint) };
    let said = install(home.path());
    assert!(!said.contains("NativeMessagingUserLevelHosts"), "{said}");
    let extension = extension(home.path());
    let manifest = extension.join("manifest.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["host_permissions"] = json!(["http://127.0.0.1/*"]);
    std::fs::write(&manifest, m.to_string()).unwrap();

    // Not the default profile, where `install` wrote the user's manifest: only the machine's can
    // serve.
    let mut browser = launch(&home.path().join("profile"));
    let loaded = load(&mut browser, &extension).unwrap();
    assert_eq!(loaded["id"], EXTENSION_ID);
    let up = common::start();
    let target = up.origin();
    let cookie = json!({ "name": "session", "value": "from-chrome", "url": target });
    let cookies = json!({ "cookies": [cookie] });
    browser
        .session
        .call("Storage.setCookies", cookies, WAIT)
        .unwrap();

    let env = "SSOXY_PROBE_URL={url}".to_owned();
    #[rustfmt::skip]
    let run = [
        "run", &target, "--method", "extension", "--no-open", "--env", "SSOXY_TOKEN={token}",
        "--env", &env,
        "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN", "--path", "/echo",
    ];
    let started = Instant::now();
    let out = loop {
        let out = ssoxy(home.path(), &run);
        if text(&out.stdout).starts_with("STATUS 200") || started.elapsed() > WAIT * 3 {
            break out;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let tail = browser.stderr_tail();
    browser.close();
    assert!(
        out.status.success(),
        "run: {}\nbrowser: {tail}",
        text(&out.stderr)
    );
    let stdout = text(&out.stdout);
    let body = stdout.split_once("\n\n").expect("probe output").1;
    let echo: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(echo["cookie"], "session=from-chrome");
}
