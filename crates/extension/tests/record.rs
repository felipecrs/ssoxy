//! The extension's `record()` and `recorded()`
//! (docs/adr/0110-record-the-pages-own-script-request.md): the step that keeps the answer a
//! page's own script request (JSONP) gets. It runs the real functions from `background.js` under
//! `node` against a page of fakes (`tests/record.mjs`); `act.rs` runs them in a browser. Skipped
//! on a machine without node, never in CI.
use std::process::Command;

#[test]
fn record_keeps_the_answer_of_the_pages_own_script_request() {
    let ran = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/record.mjs"))
        .output();
    let out = match ran {
        Ok(out) => out,
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to test the extension's record()"
            );
            eprintln!("skipped: no working node on the PATH");
            return;
        }
    };
    assert!(
        out.status.success(),
        "record.mjs failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
