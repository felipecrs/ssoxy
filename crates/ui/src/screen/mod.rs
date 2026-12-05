//! The browser-driving helpers of the capture method (ADR 0007, and ADR 0009 for Linux): find,
//! launch and focus the browser, type into it, watch the user's hands, and read what the browser
//! copies without leaving it on the clipboard. They began as the screen method's (ADR 0006), which
//! ADR 0025 dropped.
#[cfg(any(windows, target_os = "macos"))]
use anyhow::Result;

/// Stops a takeover when the user types or clicks.
pub mod hands;
/// The Linux driver, for Wayland desktops: the RemoteDesktop portal types, AT-SPI reads.
#[cfg(target_os = "linux")]
pub mod linux;
/// The macOS helpers: find and launch the browser.
#[cfg(target_os = "macos")]
pub mod macos;
/// The Windows helpers: launch, focus and type into the browser, and clean up clipboard history.
#[cfg(windows)]
pub mod windows;

/// A unique marker to place on the clipboard before the copy. If the browser's copy silently does
/// nothing, the marker is still there afterward, so a failed copy is caught instead of returning
/// whatever was on the clipboard before (which could be a previous request's body).
pub fn clipboard_sentinel() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ssoxy-view-source-pending-{nanos}-{seq}")
}

/// Put a fresh [`clipboard_sentinel`] on the clipboard and return it. It is marked the way
/// password managers mark their copies, so it never shows up in clipboard history or a clipboard
/// manager: on Windows with `ExcludeClipboardContentFromMonitorProcessing`, which keeps it out of
/// clipboard history and the cloud clipboard (Microsoft's "Clipboard Formats"; `arboard` advises
/// against adding the two narrower formats next to it), on macOS with
/// `org.nspasteboard.ConcealedType`. Only ssoxy's own writes can carry these marks; the browser's
/// copy that replaces the sentinel carries none.
#[cfg(any(windows, target_os = "macos"))]
pub fn arm_sentinel(clip: &mut arboard::Clipboard) -> Result<String> {
    use anyhow::Context;
    let sentinel = clipboard_sentinel();
    let set = clip.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        set.exclude_from_monitoring()
    };
    #[cfg(target_os = "macos")]
    let set = {
        use arboard::SetExtApple;
        set.exclude_from_history()
    };
    set.text(sentinel.as_str())
        .context("could not arm the clipboard sentinel")?;
    Ok(sentinel)
}

/// Wait until the clipboard holds something other than `sentinel`, the browser's copy, and return
/// it, or `None` at the deadline: the copy did nothing.
#[cfg(any(windows, target_os = "macos"))]
pub fn wait_for_copy(
    clip: &mut arboard::Clipboard,
    sentinel: &str,
    deadline: std::time::Instant,
) -> Option<String> {
    loop {
        if let Ok(text) = clip.get_text()
            && text != sentinel
            && !text.trim().is_empty()
        {
            return Some(text);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Whether Windows uploads every copy to the cloud clipboard: sync across devices is on (WinRT's
/// `Clipboard.IsRoamingEnabled`) and set to sync automatically (`CloudClipboardAutomaticUpload` in
/// `HKCU\Software\Microsoft\Clipboard`, 1 when Settings says "Automatically sync text that I
/// copy", 0 for "Manually sync"). A missing value counts as automatic.
pub fn uploads_every_copy(roaming: bool, automatic_upload: Option<u32>) -> bool {
    roaming && automatic_upload != Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_upload_decision() {
        assert!(!uploads_every_copy(false, Some(1))); // sync off
        assert!(uploads_every_copy(true, Some(1))); // "Automatically sync text that I copy"
        assert!(!uploads_every_copy(true, Some(0))); // "Manually sync text that I copy"
        assert!(uploads_every_copy(true, None));
    }

    #[test]
    fn sentinel_is_unique() {
        let a = clipboard_sentinel();
        let b = clipboard_sentinel();
        assert_ne!(a, b);
    }
}
