//! The extension's `wanted.js` (docs/adr/0049-wait-for-the-allow.md): the list of sites ssoxy asked
//! for and the extension refused, which the popup shows under "Requested by ssoxy", and the marks
//! of a site the user allowed once. It runs the real file under `node` (`tests/wanted.mjs`) against
//! an in-memory storage area: one entry for a wait however often ssoxy polls, a day's life, a short
//! list, and marks that run out. Skipped on a machine without node, never in CI.
use std::process::Command;

#[test]
fn the_request_list_and_the_once_marks_follow_their_rules() {
    let ran = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/wanted.mjs"))
        .output();
    let out = match ran {
        Ok(out) => out,
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to test the extension's wanted.js"
            );
            eprintln!("skipped: no working node on the PATH");
            return;
        }
    };
    assert!(
        out.status.success(),
        "wanted.mjs failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
