//! The extension's `sites.js` as the popup and the welcome page use it (docs/adr/0079-the-binary-tells-the-extension-when-to-update.md):
//! the status line names the ssoxy that is connected, and says to update the extension when ssoxy
//! says so. It runs the real file under `node` (`tests/connection.mjs`) against a fake DOM that keeps
//! text. Skipped on a machine without node, never in CI.
use std::process::Command;

#[test]
fn the_status_line_names_ssoxy_and_says_when_the_extension_is_old() {
    let ran = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/connection.mjs"))
        .output();
    let out = match ran {
        Ok(out) => out,
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to test the extension's sites.js"
            );
            eprintln!("skipped: no working node on the PATH");
            return;
        }
    };
    assert!(
        out.status.success(),
        "connection.mjs failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
