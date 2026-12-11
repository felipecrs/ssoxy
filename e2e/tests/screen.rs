//! Live end-to-end checks for the visible-capture method, driving a real Chrome.
//!
//! These launch Chrome and inject keys and clicks, so they steal keyboard focus and need an
//! interactive desktop. On Windows they run inside a disposable Windows VM, locally or on an Ubuntu
//! CI runner with KVM, driven by `cargo xtask e2e` (`mise run e2e`). On macOS they run directly on a
//! hosted macOS runner (.github/workflows/e2e-macos.yml), and on Linux in a Wayland desktop container
//! (`cargo xtask e2e-wayland`). Either way `CI` must be set, so a bare `cargo test -p ssoxy-e2e`
//! refuses to run rather than hijack your keyboard. See docs/e2e-tests.md.
#[cfg(windows)]
use std::time::Duration;

/// The cases sit in a subfolder so Cargo does not build them as a second test binary.
#[path = "screen/capture.rs"]
mod capture;
#[path = "screen/overlay.rs"]
mod overlay;

/// The screen read steals global keyboard focus, so only one read can run at a time. cargo runs
/// tests in parallel by default; this serializes them whatever the invocation.
static SCREEN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Refuse to run outside the e2e harness: these steal focus and need Chrome. `mise run e2e` sets
/// `CI`; a developer running `cargo test -p ssoxy-e2e` by hand gets a clear message, not a hijacked
/// keyboard.
fn require_harness() -> bool {
    if std::env::var_os("CI").is_none() {
        eprintln!(
            "skipping: run the screen e2e with `mise run e2e`, which sets CI and runs it in a VM or \
             on a CI runner. Running it directly would launch Chrome and steal keyboard focus."
        );
        return false;
    }
    true
}

/// The browser the reads drive: Chrome, unless the harness names another (`SSOXY_E2E_BROWSER`, set by
/// the KDE image, where Google Chrome does not start; see e2e/linux/kde.Dockerfile).
fn browser() -> String {
    std::env::var("SSOXY_E2E_BROWSER").unwrap_or_else(|_| "chrome".to_owned())
}

/// How long [`assert_history_clean`] keeps listing after ssoxy exits, and how long the canary may
/// take to show up: under load history listed a copy up to 1.7 s late (ADR 0007, "The clipboard").
#[cfg(windows)]
const HISTORY_LATE: Duration = Duration::from_secs(3);

/// The time a run starts, for [`assert_history_clean`]. The first call also checks that clipboard
/// history records a copy at all ([`history_records_a_copy`]): history that is on but records
/// nothing, as on build 26100 with Suggested actions on, would otherwise pass every case.
#[cfg(windows)]
fn history_check_start() -> std::time::SystemTime {
    static RECORDS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // WinRT's Clipboard refuses a multithreaded apartment, so it runs on a thread of its own.
    let records = RECORDS.get_or_init(|| std::thread::spawn(history_records_a_copy).join().is_ok());
    assert!(
        *records,
        "clipboard history did not record a canary copy, so nothing would check what ssoxy leaves \
         there; the first case's output says why"
    );
    std::time::SystemTime::now()
}

/// Fail if ssoxy warned about clipboard history (Win+V), or if history lists an entry added since
/// `since` ([`history_check_start`]) within [`HISTORY_LATE`]. ssoxy deletes the browser's copies it
/// read (the URL it typed, the body, the DevTools command) from history; e2e/logon.ps1 turns
/// history on, and nothing else in the VM copies, so an entry added since is one ssoxy left there.
#[cfg(windows)]
fn assert_history_clean(since: std::time::SystemTime, stderr: &[u8]) {
    let stderr = String::from_utf8_lossy(stderr);
    assert!(
        !stderr.contains("clipboard history (Win+V)"),
        "ssoxy warned about clipboard history:\n{stderr}"
    );
    let left = std::thread::spawn(move || history_since(since))
        .join()
        .expect("list clipboard history");
    assert!(
        left.is_empty(),
        "clipboard history (Win+V) kept {} entries from the run:\n{left:#?}",
        left.len()
    );
}

/// Copy a canary text that is not excluded from history, wait for history to list it, then delete
/// it. Panics if history is off or never lists it. Call it on a new thread.
#[cfg(windows)]
fn history_records_a_copy() {
    use windows::ApplicationModel::DataTransfer::{Clipboard, DataPackage};
    sta();
    assert!(
        Clipboard::IsHistoryEnabled().expect("ask whether clipboard history is on"),
        "clipboard history is off; e2e/logon.ps1 turns it on"
    );
    let canary = format!("ssoxy-e2e-canary-{:?}", std::time::SystemTime::now());
    let package = DataPackage::new().expect("make a data package");
    package
        .SetText(&windows::core::HSTRING::from(canary.as_str()))
        .expect("put the canary in it");
    Clipboard::SetContent(&package).expect("copy the canary");
    Clipboard::Flush().expect("leave the canary on the clipboard");
    let deadline = std::time::Instant::now() + HISTORY_LATE;
    loop {
        if let Some((_, _, entry)) = history_entries().into_iter().find(|e| e.1 == canary) {
            let gone = Clipboard::DeleteItemFromHistory(&entry).expect("delete the canary");
            assert!(gone, "clipboard history would not delete the canary");
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "clipboard history did not list a canary copy within {HISTORY_LATE:?}: is Suggested \
             actions on? (e2e/logon.ps1 turns it off)"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The texts of the clipboard history entries added at or after `since`, listed until one shows up
/// or [`HISTORY_LATE`] is up. Call it on a new thread.
#[cfg(windows)]
fn history_since(since: std::time::SystemTime) -> Vec<String> {
    sta();
    let since = windows::Foundation::DateTime::try_from(since).expect("a time WinRT can hold");
    let deadline = std::time::Instant::now() + HISTORY_LATE;
    loop {
        let added: Vec<String> = history_entries()
            .into_iter()
            .filter(|(at, ..)| *at >= since)
            .map(|(_, text, _)| text)
            .collect();
        if !added.is_empty() || std::time::Instant::now() >= deadline {
            return added;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Clipboard history's entries, each with its time stamp (the latest possible when it has none)
/// and its text.
#[cfg(windows)]
fn history_entries() -> Vec<(
    windows::Foundation::DateTime,
    String,
    windows::ApplicationModel::DataTransfer::ClipboardHistoryItem,
)> {
    use windows::ApplicationModel::DataTransfer::{Clipboard, ClipboardHistoryItemsResultStatus};
    let history = Clipboard::GetHistoryItemsAsync()
        .and_then(|listing| listing.join())
        .expect("list clipboard history");
    assert_eq!(
        history.Status().expect("read the listing's status"),
        ClipboardHistoryItemsResultStatus::Success
    );
    history
        .Items()
        .expect("read the history entries")
        .into_iter()
        .map(|item| {
            let at = item
                .Timestamp()
                .unwrap_or(windows::Foundation::DateTime::MAX);
            let text = item.Content().and_then(|c| c.GetTextAsync()?.join());
            let text = text.map_or_else(|e| format!("(no text: {e})"), |t| t.to_string_lossy());
            (at, text, item)
        })
        .collect()
}

/// Make this thread a single-threaded apartment, which WinRT's Clipboard needs.
#[cfg(windows)]
fn sta() {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    // SAFETY: called first thing on a new thread, before any COM object exists on it.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .expect("enter a single-threaded apartment");
}
