//! Manual end-to-end check for the screen method's clipboard read, and the one-command way to run
//! it. It launches a real browser in a throwaway profile and injects Ctrl+L / Ctrl+A / Ctrl+C, so
//! it steals keyboard focus and needs an interactive Windows desktop. It cannot run headless or
//! unattended, so it is `#[ignore]` AND gated on `SSOXY_SCREEN_MANUAL`: a routine `mise run check`
//! and CI's `--include-ignored` both no-op it (the gate is unset), and the user runs it by hand.
//!
//! Run it (from the worktree), on a Windows desktop with Chrome installed, leaving the launched
//! window focused while it works:
//!
//! ```text
//! SSOXY_SCREEN_MANUAL=1 cargo test -p ssoxy-ui --test screen -- --ignored --nocapture
//! ```
//!
//! It prints the captured body and the expected body so you can compare, and asserts they match.
use ssoxy_core::testkit as common;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-ui");

#[test]
#[ignore = "manual: launches a browser and injects keystrokes (steals focus, needs a desktop); set SSOXY_SCREEN_MANUAL=1"]
fn screen_launch_reads_the_planted_body() {
    if std::env::var_os("SSOXY_SCREEN_MANUAL").is_none() {
        eprintln!(
            "skipping: set SSOXY_SCREEN_MANUAL=1 and run on an interactive Windows desktop with \
             Chrome to exercise the screen read"
        );
        return;
    }

    let up = common::start();
    let target = format!("{}/plant", up.origin());
    let profile = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .args([
            "run",
            &target,
            "--browser",
            "chrome",
            "--launch",
            "--user-data-dir",
            profile.path().to_str().unwrap(),
            "--token-env",
            "SSOXY_TOKEN",
            "--no-open",
            "--",
            BIN,
            "probe",
            "--bearer-env",
            "SSOXY_TOKEN",
        ])
        .env("SSOXY_TOKEN", "manual-token")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-ui");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    eprintln!("--- ssoxy-ui stderr ---\n{stderr}");
    println!("--- captured response ---\n{stdout}");
    println!("--- expected body ---\n{}", common::PLANT_BODY);

    assert!(out.status.success(), "ssoxy-ui failed:\n{stderr}");
    assert!(
        stdout.contains(common::PLANT_BODY),
        "the captured body did not contain the planted JSON {:?}:\n{stdout}",
        common::PLANT_BODY
    );
}
