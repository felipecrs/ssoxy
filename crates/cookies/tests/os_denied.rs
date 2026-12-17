//! A browser folder that the OS will not let ssoxy list is reported as a refusal, not as a Chrome that
//! is broken or missing (issue 325, where macOS denied the read). A test binary of its own: it
//! points HOME at a temporary folder for the whole process. Unix only: Windows sets who may read a
//! folder with ACLs, which a test can't change without a tool of its own.
#![cfg(unix)]

use ssoxy_cookies::{SourceArgs, load_for};
use ssoxy_core::config::{Browser, BrowserKind};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};
use url::Url;

/// Gives the folder its permissions back, so that the temporary folder can be removed even when an
/// assertion fails.
struct Unlock(PathBuf);

impl Drop for Unlock {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn a_chrome_folder_the_os_refuses_is_not_reported_as_missing() {
    let home = tempfile::tempdir().unwrap();
    let chrome = home.path().join(match cfg!(target_os = "macos") {
        true => "Library/Application Support/Google/Chrome",
        false => ".config/google-chrome",
    });
    fs::create_dir_all(&chrome).unwrap();
    // SAFETY: the only test of this binary, so nothing else reads or sets the environment.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::remove_var("CHROME_CONFIG_HOME");
    }
    let target = Url::parse("https://app.example.org/").unwrap();
    let read = |profile: Option<&str>| {
        let src = SourceArgs {
            target: target.clone(),
            browser: Browser::Chromium(BrowserKind::Chrome),
            profile: profile.map(str::to_owned),
        };
        format!("{:#}", load_for(&target, &src).err().expect("no cookies"))
    };

    // A folder ssoxy may list, with no profile in it: nothing was refused.
    let open = read(None);
    assert!(
        !open.contains("denied") && !open.contains("blocking"),
        "{open}"
    );

    let _unlock = Unlock(chrome.clone());
    fs::set_permissions(&chrome, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&chrome).is_ok() {
        return; // The superuser reads anything.
    }
    let refused = read(None);
    assert!(
        refused.contains("blocking the app that runs ssoxy")
            || refused.contains("denied ssoxy permission"),
        "{refused}"
    );
    assert!(refused.contains("--method extension"), "{refused}");
    assert!(!refused.contains("was found"), "{refused}");
    assert!(
        refused.contains("no chrome profile could be read"),
        "{refused}"
    );

    // A profile named with --profile may be in the folder the OS hid: that is what to fix, not the
    // name.
    let named = read(Some("Default"));
    assert!(!named.contains("matches"), "{named}");
    assert!(
        named.contains("blocking the app that runs ssoxy")
            || named.contains("denied ssoxy permission"),
        "{named}"
    );
}
