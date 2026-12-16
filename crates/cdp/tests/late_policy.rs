//! A policy that reaches a new profile after the browser started: the browser prints that remote
//! debugging is disallowed, stops serving the pipe and stays alive on its profile (a managed
//! Chrome, seconds after it started). ssoxy must kill it, so the next start finds the profile free,
//! and report the policy for every call after.
//!
//! The fake browser is this binary, started with the flags `Mux::launch` gives a browser. It
//! reads `policy_after_ms` from its profile: after that long it prints the policy line and goes
//! silent. It holds a lock on its profile while it lives and exits with Chrome's code 21 when
//! another holds it, as a second Chrome on a profile does. No real browser starts here.
use serde_json::{Value, json};
use ssoxy_cdp::{Stop, mux::Mux};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const POLICY_LINE: &str = "DevTools remote debugging is disallowed by the system admin.";
const PROFILE_IN_USE: i32 = 21;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // cargo-nextest lists a binary's tests with `--list --format terse`, and the ignored ones with
    // `--ignored` added: this one is a single test, with none ignored.
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            println!("late_policy: test");
        }
        return;
    }
    if let Some(dir) = args.iter().find_map(|a| a.strip_prefix("--user-data-dir=")) {
        fake_browser(Path::new(dir), &args);
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        the_policy_arrives_after_a_call(&dir).await;
        the_policy_arrives_in_a_call(&dir).await;
        no_policy_leaves_the_browser_alone(&dir).await;
        println!("late_policy: ok");
    });
}

/// The browser's side: answers each command with `{}` until the policy line, then says nothing and
/// stays alive. A command `Hold` is never answered.
fn fake_browser(dir: &Path, args: &[String]) -> ! {
    let lock = File::create(dir.join("SingletonLock")).unwrap();
    if lock.try_lock().is_err() {
        eprintln!("The profile appears to be in use by another Chrome process.");
        std::process::exit(PROFILE_IN_USE);
    }
    let after: Option<u64> = std::fs::read_to_string(dir.join("policy_after_ms"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let (from, mut to) = pipes(args);
    let silent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s = silent.clone();
    std::thread::spawn(move || {
        if let Some(ms) = after {
            std::thread::sleep(Duration::from_millis(ms));
            eprintln!("{POLICY_LINE}");
            s.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // Never outlives a test that crashed.
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    });
    let mut r = BufReader::new(from);
    let mut msg = Vec::new();
    while r.read_until(0, &mut msg).is_ok_and(|n| n > 0) {
        msg.pop();
        let m: Value = serde_json::from_slice(&msg).unwrap();
        msg.clear();
        if silent.load(std::sync::atomic::Ordering::Relaxed) {
            // The pipe is no longer served; the process stays.
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        if m["method"] == "Hold" {
            continue;
        }
        let reply = json!({ "id": m["id"], "result": {} }).to_string();
        if to
            .write_all(reply.as_bytes())
            .and_then(|_| to.write_all(b"\0"))
            .is_err()
        {
            break;
        }
    }
    std::process::exit(0)
}

/// The browser's ends of its DevTools pipe: fds 3 and 4 on Unix, the handles named by
/// `--remote-debugging-io-pipes` on Windows.
fn pipes(args: &[String]) -> (File, File) {
    #[cfg(unix)]
    {
        use std::os::fd::FromRawFd;
        let _ = args;
        // SAFETY: `Mux::launch` gives the browser these two descriptors, which nothing else owns.
        unsafe { (File::from_raw_fd(3), File::from_raw_fd(4)) }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{FromRawHandle, RawHandle};
        let both = args
            .iter()
            .find_map(|a| a.strip_prefix("--remote-debugging-io-pipes="))
            .unwrap();
        let (r, w) = both.split_once(',').unwrap();
        let handle = |h: &str| h.parse::<usize>().unwrap() as RawHandle;
        // SAFETY: `Mux::launch` made these handles inheritable and passed their values here.
        unsafe {
            (
                File::from_raw_handle(handle(r)),
                File::from_raw_handle(handle(w)),
            )
        }
    }
}

/// A fresh profile whose browser prints the policy line after `policy_after_ms`, if given.
fn profile(root: &Path, policy_after_ms: Option<u64>) -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(root).unwrap();
    if let Some(ms) = policy_after_ms {
        std::fs::write(dir.path().join("policy_after_ms"), ms.to_string()).unwrap();
    }
    dir
}

fn start(dir: &Path) -> Mux {
    Mux::launch(&std::env::current_exe().unwrap(), dir, &[]).unwrap()
}

const SECS5: Duration = Duration::from_secs(5);

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_policy(e: &anyhow::Error) -> bool {
    e.downcast_ref() == Some(&Stop::PolicyBlocked)
}

/// Call 1 works, the policy arrives, call 2 gets the policy: the browser is killed and reaped, the
/// profile is free, and a browser started on it is not "in use".
async fn the_policy_arrives_after_a_call(root: &Path) {
    let dir = profile(root, Some(400));
    let mux = start(dir.path());
    mux.call("Browser.getVersion", json!({}), None, SECS5)
        .await
        .unwrap();
    until("the connection ends", || mux.is_closed()).await;
    until("the browser is killed", || !mux.is_running()).await;
    assert!(mux.is_blocked());
    let e = (mux.call("Browser.getVersion", json!({}), None, SECS5))
        .await
        .unwrap_err();
    assert!(is_policy(&e), "{e:#}");
    mux.kill(); // Safe to repeat.

    // What the second call used to do: start a browser on the same profile. It finds it free.
    let second = start(dir.path());
    assert!(
        second
            .call("Browser.getVersion", json!({}), None, SECS5)
            .await
            .is_ok(),
        "the profile is still held (exit code {:?})",
        second.exit_code()
    );
    assert_ne!(second.exit_code(), Some(PROFILE_IN_USE));
}

/// The policy arrives while a call waits: it fails with the policy, it does not hang.
async fn the_policy_arrives_in_a_call(root: &Path) {
    let dir = profile(root, Some(400));
    let mux = start(dir.path());
    let began = Instant::now();
    let e = (mux.call("Hold", json!({}), None, Duration::from_secs(30)))
        .await
        .unwrap_err();
    assert!(is_policy(&e), "{e:#}");
    assert!(began.elapsed() < Duration::from_secs(10), "it waited");
    until("the browser is killed", || !mux.is_running()).await;
}

/// Without a policy the browser is not touched: calls go on working, and dropping the `Mux` kills
/// it.
async fn no_policy_leaves_the_browser_alone(root: &Path) {
    let dir = profile(root, None);
    let mux = start(dir.path());
    for _ in 0..3 {
        mux.call("Browser.getVersion", json!({}), None, SECS5)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(mux.is_running() && !mux.is_closed() && !mux.is_blocked());
    drop(mux);
    // The profile is free once the `Mux` is gone.
    let again = start(dir.path());
    again
        .call("Browser.getVersion", json!({}), None, SECS5)
        .await
        .unwrap();
}
