//! Windows gives a child every inheritable handle, so a process ssoxy leaves running held its
//! caller's pipes open, and the caller saw no end of file. No card and no window: this test binary
//! stands in for ssoxy and for the process left running. A test binary of its own, since that
//! stand-in is picked by the word `client::spawn` passes, `overlay`.
//!
//! The chain of processes ends whatever the harness's filters match: a test starts one with
//! `STARTS` set, only such a one starts a stand-in, and a stand-in, which has `PROCESS_ENV` set,
//! starts nothing. Every process started here gets `CREATE_NO_WINDOW`.
#![cfg(windows)]
use ssoxy_overlay::client;
use std::{
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// What `starts_it` leaves running: `card` or `other`.
const STARTS: &str = "SSOXY_TEST_STDIO_STARTS";
/// The file that lets the stand-in go.
const DONE: &str = "SSOXY_TEST_STDIO_DONE";
/// A console program started by a process with no console opens a window without it.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The process left running: says it is there, and stays until the caller has read its pipes, or
/// for 20 s.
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

/// ssoxy: starts a process that outlives it, and exits.
#[test]
#[expect(clippy::zombie_processes, reason = "it is to outlive this process")]
fn starts_it() {
    // A stand-in has `STARTS` too, and starts nothing.
    if std::env::var_os(client::PROCESS_ENV).is_some() {
        return;
    }
    let exe = std::env::current_exe().unwrap();
    match std::env::var(STARTS).as_deref() {
        // Nothing done about this process's own handles: the card's process is to get none.
        Ok("card") => client::spawn(&exe).unwrap(),
        // Any other program, such as a browser Explorer could not start.
        Ok("other") => {
            client::keep_stdio_to_ourselves();
            Command::new(exe)
                .arg("overlay")
                .env(client::PROCESS_ENV, "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap();
        }
        _ => {}
    }
}

/// Runs `caller`, which ends at once, and reads its pipes to their end.
fn reads_to_the_end(mut caller: Command, starts: &str) {
    // Only in the harness cargo started: nothing started here comes back to start more.
    assert!(std::env::var_os(STARTS).is_none() && std::env::var_os(client::PROCESS_ENV).is_none());
    // The harness's own handles, which `caller` would otherwise pass on.
    client::keep_stdio_to_ourselves();
    let done = std::env::temp_dir().join(format!("ssoxy-stdio-{}-{starts}", std::process::id()));
    let started = Instant::now();
    let out = caller
        .creation_flags(CREATE_NO_WINDOW)
        .env(STARTS, starts)
        .env(DONE, &done)
        .output()
        .unwrap();
    let took = started.elapsed();
    while !done.with_extension("there").exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "not started");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::write(&done, "").unwrap();
    assert!(out.status.success(), "{starts}: {out:?}");
    assert!(
        took < Duration::from_secs(10),
        "{starts}: no end of file for {took:?}"
    );
}

/// `cmd` keeps an inheritable copy of the stdout it redirects, which ssoxy can't know of.
#[test]
fn a_handle_the_shell_kept_does_not_reach_the_card_s_process() {
    let exe = std::env::current_exe().unwrap();
    let mut shell = Command::new("cmd");
    shell.raw_arg(format!(
        "/s /c \"\"{}\" --exact starts_it >nul\"",
        exe.display()
    ));
    reads_to_the_end(shell, "card");
}

#[test]
fn another_process_left_running_holds_no_pipe_of_the_caller_s() {
    let mut ssoxy = Command::new(std::env::current_exe().unwrap());
    ssoxy.args(["--exact", "starts_it"]);
    reads_to_the_end(ssoxy, "other");
}
