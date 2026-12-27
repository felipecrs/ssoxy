//! Firefox profiles that ssoxy can't read, on throwaway profile folders under a temporary home: one
//! the OS refuses is said to be refused, one that is no SQLite is no missing profile, and neither
//! lets ssoxy take another profile's session without a word. A test binary of its own: it points
//! the home at a temporary folder for the whole process, so the cases run one after the other in
//! one test. Never the real profiles.
use ssoxy_cookies::{SourceArgs, load_for};
use ssoxy_core::config::Browser;
use std::path::{Path, PathBuf};
use url::Url;

/// Points the process at a home with no Firefox in it, and returns where Firefox's profile folder
/// goes on this OS.
fn home(dir: &Path) -> PathBuf {
    // SAFETY: the only test of this binary, so nothing else reads or sets the environment.
    unsafe {
        if cfg!(windows) {
            std::env::set_var("APPDATA", dir.join(r"AppData\Roaming"));
            std::env::set_var("LOCALAPPDATA", dir.join(r"AppData\Local"));
        } else {
            std::env::set_var("HOME", dir);
        }
    }
    if cfg!(windows) {
        dir.join(r"AppData\Roaming\Mozilla\Firefox")
    } else if cfg!(target_os = "macos") {
        dir.join("Library/Application Support/Firefox")
    } else {
        dir.join(".mozilla/firefox")
    }
}

/// The profiles `names`, listed in `profiles.ini` with no cookie store yet, and their folders.
fn profiles(root: &Path, names: &[&str]) -> Vec<PathBuf> {
    let mut ini = String::new();
    for (i, name) in names.iter().enumerate() {
        let default = if i == 0 { "Default=1\n" } else { "" };
        ini +=
            &format!("[Profile{i}]\nName={name}\nIsRelative=1\nPath=Profiles/{name}\n{default}\n");
    }
    ini += "[General]\nStartWithLastProfile=1\nVersion=2\n";
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("profiles.ini"), ini).unwrap();
    names
        .iter()
        .map(|name| {
            let dir = root.join("Profiles").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .collect()
}

/// A `cookies.sqlite` with one persistent cookie for app.example.org, in the columns rookie reads
/// (schema 15: expiry in seconds).
fn sign_in(profile: &Path) {
    sign_in_at(profile, "app.example.org");
}

/// The same, for the cookie of another host.
fn sign_in_at(profile: &Path, host: &str) {
    let db = rusqlite::Connection::open(profile.join("cookies.sqlite")).unwrap();
    db.execute_batch(
        format!(
            "PRAGMA user_version = 15;
         CREATE TABLE moz_cookies (host TEXT, path TEXT, isSecure INTEGER, expiry INTEGER,
           name TEXT, value TEXT, isHttpOnly INTEGER, sameSite INTEGER);
         INSERT INTO moz_cookies VALUES
           ('{host}', '/', 0, 4102444800, 'sid', 'v', 0, 0);"
        )
        .as_str(),
    )
    .unwrap();
}

/// A store that is no SQLite: ssoxy can't read it, and the OS refused nothing.
fn ruin(profile: &Path) -> PathBuf {
    let store = profile.join("cookies.sqlite");
    std::fs::write(&store, b"not a database").unwrap();
    store
}

/// What `load_for` says for app.example.org in Firefox, for `profile` if one is named.
fn read(profile: Option<&str>) -> anyhow::Result<ssoxy_core::cookie::Found> {
    let target = Url::parse("https://app.example.org/").unwrap();
    let src = SourceArgs {
        target: target.clone(),
        browser: Browser::Firefox,
        profile: profile.map(str::to_owned),
    };
    load_for(&target, &src)
}

fn failure(profile: Option<&str>) -> String {
    format!("{:#}", read(profile).err().expect("no cookies"))
}

/// Whether the message says that the OS refused: the macOS text, or the other one.
fn refusal(message: &str) -> bool {
    message.contains("blocking the app that runs ssoxy")
        || message.contains("denied ssoxy permission to read Firefox's files")
}

#[test]
fn a_firefox_profile_that_cannot_be_read_is_not_a_missing_one_nor_skipped() {
    // The only profile has a store that is no SQLite.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["bad"]);
    ruin(&folders[0]);
    let garbage = failure(None);
    assert!(
        garbage.starts_with("could not read the Firefox cookies for app.example.org."),
        "{garbage}"
    );
    assert!(
        !refusal(&garbage) && !garbage.contains("was found"),
        "{garbage}"
    );

    // Another profile is signed in and reads fine: it is not taken, since the session may be in
    // the one that can't be read.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["good", "bad"]);
    sign_in(&folders[0]);
    ruin(&folders[1]);
    let skipped = failure(None);
    let first = skipped.lines().next().unwrap();
    assert!(
        first.starts_with("could not read every Firefox profile for app.example.org"),
        "{skipped}"
    );
    // What a notification and a 401 show is the first line: no path, and what to do.
    let home_dir = unique(dir.path());
    assert!(
        !first.contains(&home_dir) && first.contains("--profile"),
        "{first}"
    );
    assert!(skipped.contains("\nHas cookies: firefox "), "{skipped}");
    assert!(skipped.contains("\nChecked:\n  firefox "), "{skipped}");
    assert!(skipped.contains("bad"), "{skipped}");

    // --profile names the one that reads: the other is not asked about.
    let found = read(Some("good")).unwrap();
    assert_eq!(found.cookies.len(), 1);
    // And naming the one that can't be read says so, without taking the other.
    let named = failure(Some("bad"));
    assert!(
        named.starts_with("could not read the Firefox cookies"),
        "{named}"
    );

    // A session store that reads, which a Firefox that ran leaves, doesn't make up for the
    // database: the cookies that outlive the browser are in that one.
    std::fs::write(folders[1].join("sessionstore.js"), r#"{"windows":[]}"#).unwrap();
    let skipped = failure(None);
    assert!(
        skipped.starts_with("could not read every Firefox profile for app.example.org"),
        "{skipped}"
    );
    let named = failure(Some("bad"));
    assert!(
        named.starts_with("could not read the Firefox cookies"),
        "{named}"
    );

    // A session store that can't be read beside a database that can: the login may be a session
    // cookie, which only that store has. The profile looks signed out, and is not skipped.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["good", "bad"]);
    sign_in(&folders[0]);
    sign_in_at(&folders[1], "other.example.net");
    let store = folders[1].join("sessionstore.js");
    std::fs::write(&store, "not json").unwrap();
    let skipped = failure(None);
    assert!(
        skipped.starts_with("could not read every Firefox profile for app.example.org")
            && skipped.contains("session store"),
        "{skipped}"
    );
    let named = failure(Some("bad"));
    assert!(
        named.starts_with("could not read the Firefox cookies"),
        "{named}"
    );
    // Firefox keeps several copies: a broken one costs nothing while another reads.
    let backups = folders[1].join("sessionstore-backups");
    std::fs::create_dir(&backups).unwrap();
    std::fs::write(backups.join("recovery.jsonlz4"), "not lz4").unwrap();
    std::fs::write(&store, r#"{"windows":[]}"#).unwrap();
    assert_eq!(read(None).unwrap().cookies.len(), 1);

    first_lines_have_no_path();

    #[cfg(unix)]
    refused();
}

/// A part of the temporary home's path that no other path has. rookie reports a path as the OS
/// resolves it, so the whole path may differ from the one the home was made at.
fn unique(home: &Path) -> String {
    home.file_name().unwrap().to_string_lossy().into_owned()
}

/// What a notification and a 401 show is the first line of an answer: no path in it, since the
/// home folder has the user's name. The paths come on the lines after.
fn first_lines_have_no_path() {
    // --profile names none of the profiles.
    let dir = tempfile::tempdir().unwrap();
    let home_dir = unique(dir.path());
    let root = home(dir.path());
    let folders = profiles(&root, &["good"]);
    sign_in(&folders[0]);
    let message = failure(Some("nope"));
    let first = message.lines().next().unwrap();
    assert!(
        first.starts_with("no Firefox profile matches the one you named")
            && !first.contains("nope")
            && !first.contains(&home_dir),
        "{message}"
    );
    assert!(
        message.contains("\nNamed: \"nope\"\nAvailable:\n  "),
        "{message}"
    );
    assert!(message.contains(&home_dir), "{message}");

    // The profile Firefox opens has no cookie store yet, and another has the cookies.
    let dir = tempfile::tempdir().unwrap();
    let home_dir = unique(dir.path());
    let root = home(dir.path());
    let folders = profiles(&root, &["old", "new"]);
    sign_in(&folders[0]);
    let ini = "[Install1111111111111111]\nDefault=Profiles/new\nLocked=1\n\n\
               [Profile0]\nName=old\nIsRelative=1\nPath=Profiles/old\nDefault=1\n\n\
               [Profile1]\nName=new\nIsRelative=1\nPath=Profiles/new\n\n\
               [General]\nStartWithLastProfile=1\nVersion=2\n";
    std::fs::write(root.join("profiles.ini"), ini).unwrap();
    let message = failure(None);
    let first = message.lines().next().unwrap();
    assert!(
        first.starts_with("Firefox's default profile has no cookies yet. Log in to")
            && !first.contains(&home_dir),
        "{message}"
    );
    assert!(message.contains("\nProfile: "), "{message}");

    // The profile Firefox opens has a store with none for the site: the others are named under
    // the first line.
    sign_in_at(&folders[1], "other.example.net");
    let message = failure(None);
    let first = message.lines().next().unwrap();
    assert!(
        first.starts_with("no Firefox profile has cookies for app.example.org")
            && first.contains("--profile")
            && !first.contains(&home_dir),
        "{message}"
    );
    assert!(message.contains("\nAvailable:\n  "), "{message}");
    assert!(message.contains(&home_dir), "{message}");

    // No profile at all.
    let dir = tempfile::tempdir().unwrap();
    let home_dir = unique(dir.path());
    home(dir.path());
    let message = failure(None);
    let first = message.lines().next().unwrap();
    assert!(!first.contains(&home_dir), "{message}");
    assert!(
        first.starts_with("no Firefox profile was found"),
        "{message}"
    );
    assert!(message.contains("\nLooked in:\n  "), "{message}");
    assert!(message.contains(&home_dir), "{message}");
}

/// Gives the file or folder its permissions back, so that the temporary folder can be removed even
/// when an assertion fails.
#[cfg(unix)]
struct Unlock(PathBuf);

#[cfg(unix)]
impl Drop for Unlock {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

/// Unix only: a Windows test can't change who may read a file without a tool of its own.
#[cfg(unix)]
fn refused() {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};
    let none = Permissions::from_mode(0o000);

    // A profile whose store the OS refuses: the lines under "Checked:" name it, and the first line
    // says what the OS did.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["bad"]);
    let store = ruin(&folders[0]);
    let _unlock = Unlock(store.clone());
    std::fs::set_permissions(&store, none.clone()).unwrap();
    if std::fs::File::open(&store).is_ok() {
        return; // The superuser reads anything.
    }
    let message = failure(None);
    let first = message.lines().next().unwrap();
    assert!(
        refusal(first) && message.contains("\nChecked:\n"),
        "{message}"
    );

    // The profile Firefox opens is a folder the OS refuses, beside one that has the cookies: not a
    // profile with no cookies yet.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["old", "bad"]);
    sign_in(&folders[0]);
    let ini = "[Install1111111111111111]\nDefault=Profiles/bad\nLocked=1\n\n\
               [Profile0]\nName=old\nIsRelative=1\nPath=Profiles/old\nDefault=1\n\n\
               [Profile1]\nName=bad\nIsRelative=1\nPath=Profiles/bad\n\n\
               [General]\nStartWithLastProfile=1\nVersion=2\n";
    std::fs::write(root.join("profiles.ini"), ini).unwrap();
    let _unlock = Unlock(folders[1].clone());
    std::fs::set_permissions(&folders[1], none.clone()).unwrap();
    let message = failure(None);
    assert!(
        refusal(&message) && !message.contains("has no cookies yet"),
        "{message}"
    );

    // --profile names the profile folder the OS refuses, by its path: that, not the name, is what to
    // fix.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["old", "bad"]);
    sign_in(&folders[0]);
    let _unlock = Unlock(folders[1].clone());
    std::fs::set_permissions(&folders[1], none.clone()).unwrap();
    let message = failure(Some(folders[1].to_str().unwrap()));
    assert!(
        refusal(&message) && !message.contains("matches"),
        "{message}"
    );

    // A bare --profile name is no path: it is not looked for in the working directory, where a
    // folder of that name the OS refuses would be taken for the profile's.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["old"]);
    sign_in(&folders[0]);
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let hidden = elsewhere.join("hidden");
    std::fs::create_dir(&hidden).unwrap();
    let _unlock = Unlock(hidden.clone());
    std::fs::set_permissions(&hidden, none.clone()).unwrap();
    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(&elsewhere).unwrap();
    let message = failure(Some("hidden"));
    std::env::set_current_dir(before).unwrap();
    assert!(
        message.starts_with("no Firefox profile matches") && !refusal(&message),
        "{message}"
    );

    // A profile folder that the OS refuses to list: no profile was found, but not for want of one.
    let dir = tempfile::tempdir().unwrap();
    let root = home(dir.path());
    let folders = profiles(&root, &["bad"]);
    ruin(&folders[0]);
    let _unlock = Unlock(root.clone());
    std::fs::set_permissions(&root, none).unwrap();
    let message = failure(None);
    assert!(
        refusal(&message) && !message.contains("was found"),
        "{message}"
    );
    // The same when a profile is named, since it may be in that folder.
    let message = failure(Some("bad"));
    assert!(
        refusal(&message) && !message.contains("matches"),
        "{message}"
    );
}
