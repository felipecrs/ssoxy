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
        refused.contains("macOS is blocking") || refused.contains("denied ssoxy permission"),
        "{refused}"
    );
    assert!(refused.contains("--method extension"), "{refused}");
    // On a Mac the refusal names the app to allow, which only the real system call can find.
    #[cfg(target_os = "macos")]
    assert!(!refused.contains("the app that runs ssoxy"), "{refused}");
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
        named.contains("macOS is blocking") || named.contains("denied ssoxy permission"),
        "{named}"
    );

    #[cfg(target_os = "linux")]
    beside_a_folder_the_os_refuses();
}

/// Chrome's folder, a profile in it and its cookie database, with the cookie for app.example.org
/// when `signed_in` (plain, which Chrome keeps only for a cookie it did not encrypt).
#[cfg(target_os = "linux")]
fn chrome_profile(chrome: &std::path::Path, signed_in: bool) {
    fs::create_dir_all(chrome.join("Default/Network")).unwrap();
    let state =
        r#"{"profile":{"info_cache":{"Default":{"name":"Person 1"}},"last_used":"Default"}}"#;
    fs::write(chrome.join("Local State"), state).unwrap();
    fs::write(chrome.join("Default/Preferences"), "{}").unwrap();
    let db = rusqlite::Connection::open(chrome.join("Default/Network/Cookies")).unwrap();
    let row = "INSERT INTO cookies (creation_utc, host_key, name, value, path, expires_utc, \
               is_secure, is_httponly, last_access_utc) \
               VALUES (1, 'app.example.org', 'sid', 'v', '/', 14000000000000000, 1, 1, 1);";
    db.execute_batch(&format!(
        "CREATE TABLE meta(key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR);
         INSERT INTO meta VALUES('version','24');
         CREATE TABLE cookies(creation_utc INTEGER NOT NULL, host_key TEXT NOT NULL,
           top_frame_site_key TEXT NOT NULL DEFAULT '', name TEXT NOT NULL, value TEXT NOT NULL,
           encrypted_value BLOB NOT NULL DEFAULT x'', path TEXT NOT NULL,
           expires_utc INTEGER NOT NULL, is_secure INTEGER NOT NULL, is_httponly INTEGER NOT NULL,
           last_access_utc INTEGER NOT NULL, has_expires INTEGER NOT NULL DEFAULT 1,
           is_persistent INTEGER NOT NULL DEFAULT 1, priority INTEGER NOT NULL DEFAULT 1,
           samesite INTEGER NOT NULL DEFAULT -1, source_scheme INTEGER NOT NULL DEFAULT 0,
           source_port INTEGER NOT NULL DEFAULT -1, last_update_utc INTEGER NOT NULL DEFAULT 0,
           source_type INTEGER NOT NULL DEFAULT 0, has_cross_site_ancestor INTEGER NOT NULL DEFAULT 0);
         {}",
        if signed_in { row } else { "" }
    ))
    .unwrap();
}

/// Chrome reads, and Chrome Beta's folder beside it is one the OS refuses: the read that worked
/// goes on with a note, a profile that was read and has no session says so (and is no refusal, for
/// the login page opens only for that), and a name that matches nothing is a wrong name.
#[cfg(target_os = "linux")]
fn beside_a_folder_the_os_refuses() {
    use ssoxy_core::cookie::NoCookies;
    let target = Url::parse("https://app.example.org/").unwrap();
    let read = |profile: Option<&str>| {
        let src = SourceArgs {
            target: target.clone(),
            browser: Browser::Chromium(BrowserKind::Chrome),
            profile: profile.map(str::to_owned),
        };
        load_for(&target, &src)
    };
    for signed_in in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        chrome_profile(&config.join("google-chrome"), signed_in);
        let beta = config.join("google-chrome-beta");
        fs::create_dir_all(&beta).unwrap();
        // SAFETY: the only test of this binary, so nothing else reads or sets the environment.
        unsafe { std::env::set_var("HOME", home.path()) };
        let _unlock = Unlock(beta.clone());
        fs::set_permissions(&beta, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&beta).is_ok() {
            return; // The superuser reads anything.
        }
        if signed_in {
            let found = read(None).unwrap();
            let [note] = found.warnings.as_slice() else {
                panic!("{:?}", found.warnings)
            };
            assert!(
                note.starts_with("Another Chrome folder could not be listed"),
                "{note}"
            );
            assert!(read(Some("Default")).unwrap().warnings.is_empty());
        } else {
            for profile in [None, Some("Default")] {
                let error = read(profile).err().expect("no session");
                assert!(error.is::<NoCookies>(), "{profile:?}: {error:#}");
                // Only the read that looks in every folder says that one could not be listed.
                let said =
                    format!("{error:#}").contains("\nAnother Chrome folder could not be listed");
                assert_eq!(said, profile.is_none(), "{profile:?}: {error:#}");
            }
        }
        let wrong = format!("{:#}", read(Some("Typo")).err().expect("no profile"));
        assert!(wrong.starts_with("no chrome profile matches"), "{wrong}");
    }
}
