//! The extension's `replay()` (docs/adr/0048-replay-the-pages-own-request.md): the step that calls
//! the page's own data request again, in the page. It runs the real function from `background.js`
//! under `node` against a page of fakes (`tests/replay.mjs`) and holds it to the same origin, the
//! page's own `fetch` and XHR, and a path that ends the way the catalog says. Skipped on a machine
//! without node, never in CI.
use std::process::Command;

#[test]
fn replay_calls_only_the_pages_own_request_on_its_own_origin() {
    let ran = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/replay.mjs"))
        .output();
    let out = match ran {
        Ok(out) => out,
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to test the extension's replay()"
            );
            eprintln!("skipped: no working node on the PATH");
            return;
        }
    };
    assert!(
        out.status.success(),
        "replay.mjs failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
