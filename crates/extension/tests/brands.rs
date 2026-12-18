//! The extension names the browser it runs in (docs/adr/0028-one-endpoint-per-browser.md), checked
//! in each real browser: an unpacked copy, loaded into a throwaway profile, whose native host
//! doesn't exist, so no host starts. It runs in CI with `SSOXY_STORE_E2E` naming the browsers: the
//! e2e-store workflow, which installs them.
use serde_json::{Value, json};
use ssoxy_cdp::mux::Mux;
use ssoxy_core::config::BrowserKind;
use ssoxy_extension::{EXTENSION_ID, HOST_NAME};
use std::path::Path;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

#[tokio::test]
#[ignore = "needs Chrome, Edge and Brave; the e2e-store workflow runs it"]
async fn the_extension_names_each_browser_it_runs_in() {
    let (Some(list), Some(_)) = (
        std::env::var("SSOXY_STORE_E2E").ok(),
        std::env::var_os("CI"),
    ) else {
        eprintln!("skipping: runs only in CI, with SSOXY_STORE_E2E naming the browsers");
        return;
    };
    let mut failed = Vec::new();
    for name in list.split(',') {
        let said = says(name).await;
        eprintln!("{name}: the extension says {said}");
        // Brave Origin has Brave's brands and `navigator.brave`, so its extension says "brave", as
        // Brave's does: the host tells the two apart by the browser that started it
        // (docs/adr/0083-brave-origin.md). The browser it names is not in the e2e-store workflow.
        let expected = if name == "brave-origin" {
            "brave"
        } else {
            name
        };
        if said != expected {
            failed.push(format!("{name}: the extension says {said}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// What the extension's `browserId()` answers in the browser `name`, with the browser's brands.
async fn says(name: &str) -> Value {
    let kind = match name {
        "chrome" => BrowserKind::Chrome,
        "edge" => BrowserKind::Edge,
        "brave" => BrowserKind::Brave,
        "brave-origin" => BrowserKind::BraveOrigin,
        "chromium" => BrowserKind::Chromium,
        _ => panic!("unknown browser {name} in SSOXY_STORE_E2E"),
    };
    let exe = ssoxy_cdp::executable(kind).unwrap_or_else(|e| panic!("{e:#}"));
    let home = tempfile::tempdir().unwrap();
    let extension = home.path().join("extension");
    std::fs::create_dir(&extension).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("extension");
    for file in std::fs::read_dir(source).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), extension.join(file.file_name())).unwrap();
    }
    let background = std::fs::read_to_string(extension.join("background.js")).unwrap();
    std::fs::write(
        extension.join("background.js"),
        background.replace(HOST_NAME, "io.example.none"),
    )
    .unwrap();

    let flags = ["--headless", "--enable-unsafe-extension-debugging"];
    let mux = Mux::launch(&exe, &home.path().join("profile"), &flags).unwrap();
    let loaded = mux
        .call(
            "Extensions.loadUnpacked",
            json!({ "path": extension }),
            None,
            WAIT,
        )
        .await
        .unwrap_or_else(|e| panic!("{name}: loading the extension: {e:#}"));
    assert_eq!(loaded["id"], EXTENSION_ID);
    let mut worker = None;
    for _ in 0..100 {
        let targets = mux.call("Target.getTargets", json!({}), None, WAIT);
        worker = targets.await.unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| {
                t["type"] == "service_worker" && t["url"].as_str().unwrap().contains(EXTENSION_ID)
            })
            .map(|t| t["targetId"].clone());
        if worker.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let attach = json!({ "targetId": worker.expect("the service worker"), "flatten": true });
    let attached = mux.call("Target.attachToTarget", attach, None, WAIT);
    let session = attached.await.unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    // The worker's target shows up before its script has run.
    let probe = json!({
        "expression": "typeof browserId === 'function' \
            ? [browserId(), navigator.userAgentData.brands.map((b) => b.brand).join(', ')] : null",
        "returnByValue": true,
    });
    for _ in 0..100 {
        let r = mux.call("Runtime.evaluate", probe.clone(), Some(&session), WAIT);
        let value = r.await.unwrap()["result"]["value"].clone();
        if let Some([said, brands]) = value.as_array().map(Vec::as_slice) {
            eprintln!("{name}: brands {brands}");
            return said.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{name}: the service worker's script never ran")
}
