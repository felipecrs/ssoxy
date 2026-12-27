//! Windows gives a child every inheritable handle, so the overlay kept its caller's pipes open and
//! the caller saw no end of file. No card and no window: this test binary stands in for ssoxy and
//! for the overlay. A test binary of its own, since that stand-in is picked by the word
//! `client::spawn` passes, `overlay`.
//!
//! The chain of processes ends whatever the harness's filters match: the test starts one with `DONE`
//! set, only such a one starts a stand-in, and a stand-in, which has `PROCESS_ENV` set, starts
//! nothing. Every process started here gets `CREATE_NO_WINDOW`.
#![cfg(windows)]
use ssoxy_overlay::client;
use std::{
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

/// Set for what the test starts: the file that lets the stand-in go.
const DONE: &str = "SSOXY_TEST_STDIO_DONE";
/// A console program started by a process with no console opens a window without it.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The overlay's stand-in: says it is there, and stays until the caller has read its pipes, or for
/// 20 s.
#[test]
fn overlay() {
    if std::env::var_os(client::PROCESS_ENV).is_some() {
        let done = std::env::var_os(DONE).unwrap();
        let done = Path::new(&done);
        std::fs::write(done.with_extension("there"), "").unwrap();
        let started = Instant::now();
        while !done.exists() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// ssoxy: starts the overlay, and exits.
#[test]
fn starts_it() {
    // A stand-in has `DONE` too, and starts nothing.
    if std::env::var_os(DONE).is_some() && std::env::var_os(client::PROCESS_ENV).is_none() {
        client::spawn(&std::env::current_exe().unwrap()).unwrap();
    }
}

/// `cmd` keeps an inheritable copy of the stdout it redirects, which ssoxy can't know of.
#[test]
fn a_handle_the_shell_kept_does_not_reach_the_card_s_process() {
    // Only in the harness cargo started: nothing started here comes back to start more.
    assert!(std::env::var_os(DONE).is_none() && std::env::var_os(client::PROCESS_ENV).is_none());
    let exe = std::env::current_exe().unwrap();
    let done = std::env::temp_dir().join(format!("ssoxy-stdio-{}", std::process::id()));
    // Left by an earlier run with this process ID, they would let the stand-in go at once.
    let _ = std::fs::remove_file(&done);
    let _ = std::fs::remove_file(done.with_extension("there"));
    let started = Instant::now();
    let out = Command::new("cmd")
        .raw_arg(format!(
            "/s /c \"\"{}\" --exact starts_it >nul\"",
            exe.display()
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .env(DONE, &done)
        .output()
        .unwrap();
    let took = started.elapsed();
    while !done.with_extension("there").exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "not started");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::write(&done, "").unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        took < Duration::from_secs(10),
        "no end of file for {took:?}"
    );
}
