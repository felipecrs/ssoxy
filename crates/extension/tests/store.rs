//! End-to-end test of adding the extension from its store. `store::add` writes the entry that
//! `install` writes, a real browser adds the extension it names from the store, and once
//! `store::remove` takes the entry away the browser removes the extension when it next starts. A
//! public extension that is in both stores stands in for ssoxy's. It needs the browsers and the
//! network, and changes what the user's own browsers add (the entry is in their registry on
//! Windows), so it runs only in CI with `SSOXY_STORE_E2E` naming the browsers: the e2e-store
//! workflow.
use serde_json::Value;
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_extension::{HostBrowser, store};
use std::path::Path;
use std::time::{Duration, Instant};

/// uBlock Origin Lite, in the Chrome Web Store and in Edge Add-ons.
const CHROME_WEB_STORE_ID: &str = "ddkjiahejlhfcafbddmgiahcphecmpfh";
const EDGE_ADD_ONS_ID: &str = "cimighlppcgcoapaliogpjjdehbnofhn";

/// Chromium's `disable_reason::DISABLE_EXTERNAL_EXTENSION`: added by another program, waiting for
/// the user to enable it.
const EXTERNAL: u64 = 1 << 13;

#[test]
#[ignore = "changes what the user's browsers add; the e2e-store workflow runs it"]
fn browsers_add_the_extension_from_its_store_and_remove_it_with_the_entry() {
    let (Some(list), Some(_)) = (
        std::env::var("SSOXY_STORE_E2E").ok(),
        std::env::var_os("CI"),
    ) else {
        eprintln!("skipping: runs only in CI, with SSOXY_STORE_E2E naming the browsers");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    for name in list.split(',') {
        let (browser, kind) = match name {
            "chrome" => (HostBrowser::Chrome, BrowserKind::Chrome),
            "edge" => (HostBrowser::Edge, BrowserKind::Edge),
            "brave" => (HostBrowser::Brave, BrowserKind::Brave),
            "chromium" => (HostBrowser::Chromium, BrowserKind::Chromium),
            _ => panic!("unknown browser {name} in SSOXY_STORE_E2E"),
        };
        let id = match browser {
            HostBrowser::Edge => EDGE_ADD_ONS_ID,
            _ => CHROME_WEB_STORE_ID,
        };
        // On macOS and Linux the entry goes in the browser's default user data folder, the runner's.
        let profile = if cfg!(windows) {
            home.path().join(name)
        } else {
            ssoxy_core::browser::default_user_data_dir(kind).unwrap()
        };
        let entries = store::add(browser, id).unwrap();
        let _remove = std::mem::DropGuard::new((), |()| {
            let _ = store::remove(browser, id);
        });
        eprintln!("{name}: {entries:?}");
        if entries.is_empty() {
            let linux_chrome = cfg!(target_os = "linux") && browser == HostBrowser::Chrome;
            assert!(linux_chrome, "{name} takes no entry");
            continue;
        }
        let exe = cdp::executable(kind).unwrap_or_else(|e| panic!("{e:#}"));
        let installed = profile.join("Default").join("Extensions").join(id);

        let took = run(&exe, &profile, || installed.is_dir())
            .unwrap_or_else(|e| panic!("{name} added nothing: {e}"));
        let s = settings(&profile, id).expect("the browser records the extension");
        let reasons = s["disable_reasons"].as_array().cloned().unwrap_or_default();
        eprintln!(
            "{name}: added in {took:?}, location {}, disable_reasons {reasons:?}",
            s["location"]
        );
        // Chromium prompts for external extensions only on Windows and macOS
        // (`external_install_manager.cc`, `IsPromptingEnabled`).
        let asks = reasons.contains(&EXTERNAL.into());
        assert_eq!(asks, !cfg!(target_os = "linux"), "{name} asks to enable it");

        store::remove(browser, id).unwrap();
        let took = run(&exe, &profile, || !installed.exists());
        let gone = !installed.exists() && settings(&profile, id).is_none();
        assert!(gone, "{name} kept the extension: {took:?}");
        eprintln!("{name}: removed in {took:?} at the next start without the entry");
    }
}

/// Runs the browser headless on `profile` until `done` holds, for up to two minutes, then quits
/// it: how long `done` took, or the browser's last lines of output.
fn run(exe: &Path, profile: &Path, done: impl Fn() -> bool) -> Result<Duration, String> {
    let mut b = cdp::Browser::launch(exe, profile, &["--headless"]).unwrap();
    let start = Instant::now();
    while !done() && start.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_secs(1));
    }
    let took = start.elapsed();
    let done = done();
    // The extension's folder appears before the browser records it in its preferences.
    std::thread::sleep(Duration::from_secs(5));
    b.close();
    let out = b.stderr_tail();
    // Dropping `b` kills the browser if it is still running, so the next start is a new one
    // rather than a window of this one.
    drop(b);
    if done { Ok(took) } else { Err(out) }
}

/// What the profile's preferences record about the extension `id`.
fn settings(profile: &Path, id: &str) -> Option<Value> {
    ["Secure Preferences", "Preferences"]
        .into_iter()
        .map(|f| profile.join("Default").join(f))
        .filter_map(|f| std::fs::read(f).ok())
        .filter_map(|b| serde_json::from_slice::<Value>(&b).ok())
        .find_map(|p| p["extensions"]["settings"].get(id).cloned())
}
