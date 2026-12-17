//! Brave Origin's cookies, read profile by profile through rookie's direct-path API: rookie's
//! browser list (`browser_registry.json`, 0.6.0) has no Brave Origin, so `browser_report` can't
//! be asked for it (docs/adr/0083). The profiles come from `Local State`, as the browser lists
//! them, and each one's database is read with the key Brave's cookies use: Brave Origin keeps it
//! in the same place as Brave (Windows: the `Local State` beside the profile; macOS and Linux:
//! the "Brave Safe Storage" item, which brave-core's `keychain_password_mac.mm` and
//! `freedesktop_secret_key_provider.h` patches name with no Brave Origin case).
//!
//! The messages are those of [`crate::load_for`], with `--profile` and `Found` as it has them. What
//! rookie's report says besides, such as the issue codes, is not there to show: a failed profile
//! says what rookie's error does.
//!
//! TODO: remove this module once https://github.com/teng-lin/rookie-cookies/issues/106 is fixed
//! and released, and ssoxy requires that version: the registry has to know Brave Origin (or a way
//! to add a Chromium browser's folder), so that `browser_report` reads it as it reads Brave.
use crate::{Found, NoCookies, Url, domain_hints, map_rookie, no_match, only, unsure};
use anyhow::{Result, bail};
use rookie_cookies::direct_path::{PathExtractRequest, extract_from_path};
use serde_json::Value;
use ssoxy_core::{browser::default_user_data_dir, config::BrowserKind, cookie::select_cookies};
use std::path::{Component, Path, PathBuf};

/// One profile folder of the browser.
struct Profile {
    /// The folder's name in the user data folder: `Default`, `Profile 1`.
    dir: String,
    /// The name the user gave it.
    name: String,
    path: PathBuf,
}

impl Profile {
    /// `brave-origin <path>`, as [`crate::label`] says it of a profile rookie found.
    fn label(&self) -> String {
        format!("{} {}", BrowserKind::BraveOrigin.id(), self.path.display())
    }

    /// Whether `--profile want` names this one: its folder name, the name the user gave it, or its
    /// full path.
    fn matches(&self, want: &str) -> bool {
        let path = self.path.display().to_string();
        path.eq_ignore_ascii_case(want.trim_end_matches(['/', '\\']))
            || self.dir.eq_ignore_ascii_case(want)
            || self.name.eq_ignore_ascii_case(want)
    }
}

/// Whether `dir`, as `Local State` names a profile's folder, is one folder of the user data folder:
/// no root, drive, `..` or separator that would take it somewhere else.
fn is_folder_name(dir: &str) -> bool {
    let mut parts = Path::new(dir).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// The profiles `Local State` in `root` lists, which has the key to decrypt their cookies too. The
/// folders of the guest and system profiles are not among them.
fn profiles(root: &Path) -> Vec<Profile> {
    let state = std::fs::read(root.join("Local State")).unwrap_or_default();
    let state: Value = serde_json::from_slice(&state).unwrap_or_default();
    let listed = state["profile"]["info_cache"].as_object();
    let mut profiles: Vec<_> = listed
        .into_iter()
        .flatten()
        .filter(|(dir, _)| is_folder_name(dir))
        .map(|(dir, info)| Profile {
            dir: dir.clone(),
            name: info["name"].as_str().unwrap_or(dir).to_owned(),
            path: root.join(dir),
        })
        .filter(|p| p.path.join("Network").join("Cookies").is_file())
        .collect();
    profiles.sort_by(|a, b| a.dir.cmp(&b.dir));
    profiles
}

/// Brave Origin's cookies for `target` (host `host`), as [`crate::load_for`] reads another
/// Chromium browser's.
pub(crate) fn load_for(target: &Url, host: &str, want: Option<&str>) -> Result<Found> {
    let root = default_user_data_dir(BrowserKind::BraveOrigin);
    load_from(root.as_deref(), target, host, want)
}

/// [`load_for`] in the user data folder `root`, if the browser has one.
fn load_from(root: Option<&Path>, target: &Url, host: &str, want: Option<&str>) -> Result<Found> {
    let (id, name) = (
        BrowserKind::BraveOrigin.id(),
        BrowserKind::BraveOrigin.name(),
    );
    let all = root.map(profiles).unwrap_or_default();
    let chosen: Vec<_> = all
        .iter()
        .filter(|p| want.is_none_or(|want| p.matches(want)))
        .collect();
    if let Some(want) = want
        && chosen.is_empty()
    {
        let available: Vec<_> = all.iter().map(|p| p.path.to_str().unwrap_or("?")).collect();
        bail!("{}", no_match(id, want, &available, false));
    }
    let hints = domain_hints(host);
    let (mut found, mut failed, mut checked) = (Vec::new(), Vec::new(), Vec::new());
    for profile in chosen {
        match read(profile, hints.clone()) {
            Ok(cookies) => {
                let cookies = select_cookies(target, cookies.iter().map(map_rookie).collect());
                if cookies.is_empty() {
                    checked.push(format!("  {}: no cookies for this site", profile.label()));
                } else {
                    found.push(Found {
                        warnings: Vec::new(),
                        profile: profile.label(),
                        cookies,
                    });
                }
            }
            Err(e) => failed.push((profile.label(), format!("{e:#}"))),
        }
    }
    // The browser keeps its database locked while it runs, on Windows: rookie says "share-locked".
    // TODO: remove this shortcut once https://github.com/teng-lin/rookie-cookies/issues/105 is fixed
    // and released, and ssoxy requires that version: rookie has to give a database a running browser
    // holds open a code of its own, which this then matches instead of the message (as lib.rs's
    // `share_locked` has it).
    let locked = failed.iter().any(|(_, why)| why.contains("share-locked"));
    let quit = locked.then_some(name);
    let tried = |profiles: &[(String, String)]| {
        profiles
            .iter()
            .map(|(label, why)| format!("  {label}:\n    {why}"))
            .collect::<Vec<_>>()
    };
    if let Some(found) = only(found, id, host)? {
        if failed.is_empty() {
            return Ok(found);
        }
        bail!(
            "{}",
            unsure(&found.profile, id, host, quit, &tried(&failed).join("\n"))
        );
    }
    if locked {
        bail!(
            "could not read the cookies for {host}: {id} is running and keeps its cookie database \
             locked. Quit {name} completely (check for it in the system tray too), then try \
             again.\nChecked:\n{}",
            tried(&failed).join("\n")
        );
    }
    if !failed.is_empty() {
        bail!(
            "could not read the {id} cookies for {host}.\nChecked:\n{}",
            tried(&failed).join("\n")
        );
    }
    let then_quit = if cfg!(windows) {
        format!(" and quit it (ssoxy cannot read {id}'s cookies while it runs)")
    } else {
        String::new()
    };
    if checked.is_empty() {
        checked.push(format!("  no {id} profile was found"));
    }
    Err(NoCookies(format!(
        "no {id} profile has cookies for {host}. Log in to {target} in {id}{then_quit}, then try \
         again.\nChecked:\n{}",
        checked.join("\n")
    ))
    .into())
}

/// The cookies of `profile` for the domains `hints`, decrypted.
fn read(
    profile: &Profile,
    hints: Vec<String>,
) -> rookie_cookies::Result<Vec<rookie_cookies::enums::Cookie>> {
    let database = profile.path.join("Network").join("Cookies");
    #[cfg(windows)]
    let request = {
        let state = profile.path.with_file_name("Local State");
        PathExtractRequest::windows_local_state(database, state)
    };
    #[cfg(unix)]
    let request = PathExtractRequest::unix_identity(database, "brave");
    extract_from_path(request.domains(Some(hints)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A Brave Origin user data folder: `Local State` lists `listed` as `(folder, name)`, and each of
    /// `with_cookies` has a cookie database.
    fn folder(listed: &[(&str, &str)], with_cookies: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let cache: serde_json::Map<_, _> = listed
            .iter()
            .map(|(dir, name)| ((*dir).to_owned(), serde_json::json!({ "name": name })))
            .collect();
        let state = serde_json::json!({ "profile": { "info_cache": cache } });
        fs::write(root.path().join("Local State"), state.to_string()).unwrap();
        for dir in with_cookies {
            let network = root.path().join(dir).join("Network");
            fs::create_dir_all(&network).unwrap();
            fs::write(network.join("Cookies"), "").unwrap();
        }
        root
    }

    #[test]
    fn the_profiles_are_those_the_browser_lists_that_have_a_cookie_database() {
        let root = folder(
            &[
                ("Default", "Personal"),
                ("Profile 1", "Work"),
                ("Profile 2", "Gone"),
            ],
            // Guest Profile is in no list; Profile 2's folder has no database.
            &["Default", "Profile 1", "Guest Profile"],
        );
        let all = profiles(root.path());
        let names: Vec<_> = all.iter().map(|p| (&*p.dir, &*p.name)).collect();
        assert_eq!(names, [("Default", "Personal"), ("Profile 1", "Work")]);
        let work = &all[1];
        let path = work.path.to_str().unwrap().to_owned();
        for want in ["Profile 1", "profile 1", "work", &path, &format!("{path}/")] {
            assert!(work.matches(want), "{want}");
        }
        assert!(!work.matches("Default") && !work.matches("Personal"));
        assert!(work.label().starts_with("brave-origin "));
        // No `Local State`, or one that isn't JSON: no profile, not a failure.
        assert!(profiles(&root.path().join("nowhere")).is_empty());
        fs::write(root.path().join("Local State"), "{ not json").unwrap();
        assert!(profiles(root.path()).is_empty());
    }

    #[test]
    fn a_profile_folder_that_leaves_the_user_data_folder_is_not_one() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("User Data");
        let outside = base.path().join("outside");
        for dir in [root.join("Default"), outside.clone()] {
            fs::create_dir_all(dir.join("Network")).unwrap();
            fs::write(dir.join("Network").join("Cookies"), "").unwrap();
        }
        let names = [
            "Default",
            "../outside",
            "a/../../outside",
            outside.to_str().unwrap(),
            "Default/Network/..",
            "Default/..",
            "..",
            ".",
            "",
        ];
        let cache: serde_json::Map<_, _> = names
            .iter()
            .map(|dir| ((*dir).to_owned(), serde_json::json!({ "name": "x" })))
            .collect();
        let state = serde_json::json!({ "profile": { "info_cache": cache } });
        fs::write(root.join("Local State"), state.to_string()).unwrap();
        let all = profiles(&root);
        assert_eq!(all.iter().map(|p| &*p.dir).collect::<Vec<_>>(), ["Default"]);
    }

    #[test]
    fn a_browser_with_no_profile_or_the_wrong_one_says_so() {
        let target = Url::parse("https://app.example.org/").unwrap();
        let read = |root: Option<&Path>, want: Option<&str>| {
            let e = load_from(root, &target, "app.example.org", want).err();
            format!("{:#}", e.expect("no cookies"))
        };
        let none = read(None, None);
        assert!(none.starts_with("no brave-origin profile has cookies for app.example.org"));
        assert!(none.contains("no brave-origin profile was found"), "{none}");
        let root = folder(&[("Default", "Personal")], &[]);
        assert!(read(Some(root.path()), None).contains("was found"));
        let named = read(Some(root.path()), Some("Work"));
        assert!(
            named.starts_with("no brave-origin profile matches"),
            "{named}"
        );
        assert!(named.contains("ssoxy found no profile."), "{named}");
    }
}
