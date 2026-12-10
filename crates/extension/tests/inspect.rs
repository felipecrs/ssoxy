//! The extension's `inspect()` (docs/adr/0051-probe-a-page-by-structure.md): the step that tells
//! `ssoxy web probe` what a page does and holds, as structure only. It runs the real function from
//! `background.js` under `node` against a page of fakes (`tests/inspect.mjs`) and holds it to
//! never giving a value: not a request's query, a JSON blob's strings or a cookie's. Skipped on a
//! machine without node, never in CI.
use std::process::Command;

#[test]
fn inspect_reports_the_pages_structure_and_never_a_value() {
    let ran = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/inspect.mjs"))
        .output();
    let out = match ran {
        Ok(out) => out,
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to test the extension's inspect()"
            );
            eprintln!("skipped: no working node on the PATH");
            return;
        }
    };
    assert!(
        out.status.success(),
        "inspect.mjs failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
