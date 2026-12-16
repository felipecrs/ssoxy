//! A policy that reaches ssoxy's own browser after it started (a cloud-managed Chrome, seconds
//! after the start, past the policy check): the browser prints that remote debugging is disallowed,
//! stops serving the pipe and stays alive on its profile. The page in flight must fail with the
//! policy at once, and every later one too, with no second browser started on the held profile.
//!
//! The fake browser is this binary, started with the flags `Browser` gives a browser. It answers
//! the few commands a page load sends, and its probe of the page never succeeds. Only the browser
//! of the page load (it has `--screen-info`) prints the policy line, `SSOXY_FAKE_POLICY_MS` after
//! it starts, not the policy check's. It holds a lock on its profile while it lives, and writes a
//! line to `SSOXY_FAKE_STARTS` when it starts. No real browser starts here.
//!
//! The file `SSOXY_FAKE_MODE` says what the page-load browser does at that time: `policy` prints
//! the policy line and goes silent; `hang` closes its pipe and stays alive, as a browser that
//! hangs does, with no policy line; `race` prints the policy line the moment after it answers the
//! page's first probe, so that the answer and the line reach ssoxy together.
use serde_json::{Value, json};
use ssoxy_cdp::Stop;
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, Via};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

const POLICY_LINE: &str = "DevTools remote debugging is disallowed by the system admin.";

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
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let starts = scratch.path().join("starts");
    // SAFETY: nothing else runs yet, so no thread reads the environment.
    unsafe {
        std::env::set_var(
            ssoxy_core::browser::BROWSER_PATH_ENV,
            std::env::current_exe().unwrap(),
        );
        std::env::set_var("SSOXY_FAKE_STARTS", &starts);
        std::env::set_var("SSOXY_FAKE_MODE", scratch.path().join("mode"));
        std::env::set_var("SSOXY_FAKE_POLICY_MS", "1500");
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mode = |m: &str| std::fs::write(scratch.path().join("mode"), m).unwrap();
    mode("policy");
    rt.block_on(late_policy(&starts));
    std::fs::remove_file(&starts).unwrap();
    mode("hang");
    rt.block_on(a_browser_that_hangs(&starts));
    mode("race");
    rt.block_on(a_policy_that_comes_with_the_answer_to_a_probe());
    println!("late_policy: ok");
}

fn fake_browser(dir: &Path, args: &[String]) -> ! {
    let own = args.iter().any(|a| a.starts_with("--screen-info"));
    let lock = File::create(dir.join("SingletonLock")).unwrap();
    if lock.try_lock().is_err() {
        eprintln!("The profile appears to be in use by another Chrome process.");
        std::process::exit(21);
    }
    if own {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::var_os("SSOXY_FAKE_STARTS").unwrap())
            .unwrap();
        writeln!(f, "start").unwrap();
    }
    let mode = std::fs::read_to_string(std::env::var_os("SSOXY_FAKE_MODE").unwrap());
    let is = |m: &str| mode.as_ref().is_ok_and(|mode| mode.trim() == m);
    let (hang, race) = (is("hang"), is("race"));
    let after: u64 = std::env::var("SSOXY_FAKE_POLICY_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap();
    let (from, mut to) = pipes(args);
    let silent = Arc::new(AtomicBool::new(false));
    let s = silent.clone();
    std::thread::spawn(move || {
        if own && !race {
            std::thread::sleep(Duration::from_millis(after));
            if !hang {
                eprintln!("{POLICY_LINE}");
            }
            s.store(true, Ordering::Relaxed);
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
        if silent.load(Ordering::Relaxed) {
            // The pipe is no longer served, or closed; the process stays.
            if hang {
                drop((to, r));
            }
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let result = match m["method"].as_str().unwrap_or_default() {
            "Browser.getVersion" => json!({ "userAgent": "HeadlessChrome/1 Test" }),
            "Target.createTarget" => json!({ "targetId": "t1" }),
            "Target.attachToTarget" => json!({ "sessionId": "s1" }),
            "Page.createIsolatedWorld" => json!({ "executionContextId": 1 }),
            "Runtime.evaluate"
                if m["params"]["expression"]
                    .to_string()
                    .contains("HighEntropy") =>
            {
                json!({ "result": { "value": { "brands": [{ "brand": "Test", "version": "1" }] } } })
            }
            // The page never has its content.
            "Runtime.evaluate" => json!({ "exceptionDetails": { "text": "no context" } }),
            _ => json!({}),
        };
        let probe = result.get("exceptionDetails").is_some();
        let reply = json!({ "id": m["id"], "result": result }).to_string();
        let sent = to
            .write_all(reply.as_bytes())
            .and_then(|_| to.write_all(b"\0"));
        if race && own && probe {
            // The answer is on its way, and the line follows at once.
            eprintln!("{POLICY_LINE}");
            silent.store(true, Ordering::Relaxed);
        }
        if sent.is_err() || m["method"] == "Browser.close" {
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
        // SAFETY: the launcher gives the browser these two descriptors, which nothing else owns.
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
        // SAFETY: the launcher made these handles inheritable and passed their values here.
        unsafe {
            (
                File::from_raw_handle(handle(r)),
                File::from_raw_handle(handle(w)),
            )
        }
    }
}

fn started(file: &Path) -> usize {
    std::fs::read_to_string(file).map_or(0, |s| s.lines().count())
}

/// Whether nothing holds the profile: the fake browser's lock is free.
fn profile_is_free(dir: &Path) -> bool {
    File::open(dir.join("SingletonLock")).is_ok_and(|f| f.try_lock().is_ok())
}

fn is_policy(e: &anyhow::Error) -> bool {
    e.downcast_ref() == Some(&Stop::PolicyBlocked)
}

async fn late_policy(starts: &Path) {
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let url = Url::parse("https://page.test/").unwrap();

    // The page in flight: its probe never answers, and the policy arrives while it waits. It
    // fails with the policy, long before the page's own 25 s.
    let began = Instant::now();
    let e = browser.open(&url, Load::default()).await.unwrap_err();
    assert!(is_policy(&e), "{e:#}");
    assert!(format!("{e:#}").contains("your organization disallows remote debugging"));
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "the page waited {:?}",
        began.elapsed()
    );
    assert_eq!(started(starts), 1);

    // The next page: the browser from before is killed, and no other starts on its profile.
    let e = browser.open(&url, Load::default()).await.unwrap_err();
    assert!(is_policy(&e), "{e:#}");
    assert_eq!(started(starts), 1, "a second browser started");
    let profile = browser.profile_dir().unwrap();
    assert!(
        profile_is_free(&profile),
        "the browser still holds its profile"
    );

    // And every one after, from what the first one learned.
    let e = browser.open(&url, Load::default()).await.unwrap_err();
    assert!(is_policy(&e), "{e:#}");
    assert_eq!(started(starts), 1, "a browser started after the policy");

    browser.shutdown().await;
    let _: PathBuf = profile;
}

/// A browser that closes its pipe and stays alive, with no policy line: not a policy, and not a
/// reason to leave it holding its profile. The next page kills it and starts a new one.
async fn a_browser_that_hangs(starts: &Path) {
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let url = Url::parse("https://page.test/").unwrap();
    let e = browser.open(&url, Load::default()).await.unwrap_err();
    assert!(!is_policy(&e), "{e:#}");
    assert_eq!(started(starts), 1);
    let e = browser.open(&url, Load::default()).await.unwrap_err();
    assert!(!format!("{e:#}").contains("holds that profile"), "{e:#}");
    assert_eq!(started(starts), 2, "no new browser started on the profile");
    browser.shutdown().await;
}

/// The policy line comes the moment after the answer to the page's first probe (`no context`, here
/// and always): the probe's error and the browser's end race, and the page must fail with the
/// policy whichever comes first. Many browsers, since the window is short.
async fn a_policy_that_comes_with_the_answer_to_a_probe() {
    let url = Url::parse("https://page.test/").unwrap();
    for i in 0..12 {
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let e = browser.open(&url, Load::default()).await.unwrap_err();
        assert!(is_policy(&e), "browser {i}: {e:#}");
        assert!(format!("{e:#}").contains("your organization disallows remote debugging"));
        browser.shutdown().await;
    }
}
