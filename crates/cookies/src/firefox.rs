//! Firefox's cookie store. Firefox keeps its cookies in plain text: the persistent ones in
//! `cookies.sqlite`, the session-only ones in its session store, which it rewrites while it runs.
//! rookie reads both, the database through a copy with its write-ahead log, so there is no key to
//! ask for and no lock to wait on.
use anyhow::{Context, Result, bail};
use rookie_cookies::report::SourceStatusCode;
use rookie_cookies::{ReadRequest, ReportRequest, enums::CookieContext};
use ssoxy_core::cookie::{Cookie, Found, NoCookies, select_cookies};
use std::path::{Path, PathBuf};
use url::Url;

/// The cookies a normal tab of Firefox's default profile, or of the one `--profile` names, would
/// send to `target`. The default profile is the one Firefox opens, which `profiles.ini` names per
/// installation (release, ESR, Beta, Developer Edition, Nightly) in its `[Install...]` sections.
/// rookie picks one of those, which is Firefox's own pick only when they name one profile: with
/// more, or none, ssoxy reads every profile and needs exactly one with cookies for the target, and
/// every other one readable: the session may be in one it could not read.
pub(crate) fn load_for(target: &Url, host: &str, want: Option<&str>) -> Result<Found> {
    let roots = roots();
    // rookie says nothing of why it found no profile, so the folders it looks in are tried again,
    // and `also` is one more.
    let refused = |also: Option<&Path>| {
        let paths = roots.iter().map(PathBuf::as_path).chain(also);
        let replays = paths.map(crate::replay);
        crate::denied(replays).then(|| crate::refused("Firefox", cfg!(target_os = "macos")))
    };
    let profiles = match rookie_cookies::browser_profiles("firefox") {
        Ok(profiles) => profiles,
        Err(e) => {
            if let Some(why) = refused(None) {
                bail!("could not read the Firefox cookies for {host}: {why}");
            }
            return Err(e).context("finding Firefox's profiles");
        }
    };
    let all: Vec<_> = profiles.iter().map(|p| crate::path(&p.profile)).collect();
    let defaults = install_defaults(&roots);
    let chosen: Vec<_> = profiles
        .iter()
        .filter(|p| match want {
            Some(want) => crate::profile_matches(&p.profile, want),
            None => defaults.len() != 1 || p.is_default,
        })
        .collect();
    if chosen.is_empty() {
        if let Some(want) = want {
            // A profile named by its path may be the folder the OS refuses. A bare name would be
            // looked for in the working directory.
            let named = Some(Path::new(want)).filter(|p| p.is_absolute());
            if let Some(why) = refused(named) {
                bail!("could not read the Firefox cookies for {host}: {why}");
            }
            bail!("{}", crate::no_match("Firefox", want, &all, false));
        }
        // rookie lists only the profiles with a cookie store, which Firefox writes once it has a
        // cookie to keep.
        if let [default] = defaults.as_slice() {
            // The folder of a profile the OS refuses has no store to list.
            if let Some(why) = refused(Some(default.as_path())) {
                bail!("could not read the Firefox cookies for {host}: {why}");
            }
            // The answer quotes the first line: the profile's path is for the lines under it.
            let default = default.display();
            return Err(NoCookies(format!(
                "Firefox's default profile has no cookies yet. Log in to {target} in Firefox, then \
                 try again.\nProfile: {default}"
            ))
            .into());
        }
        if let Some(why) = refused(None) {
            bail!("could not read the Firefox cookies for {host}: {why}");
        }
        let looked: Vec<_> = roots.iter().map(|r| format!("  {}", r.display())).collect();
        bail!(
            "no Firefox profile was found: start Firefox, visit a site and try again, or pick \
             another browser with --browser.\nLooked in:\n{}",
            looked.join("\n")
        );
    }
    let (mut found, mut checked) = (Vec::new(), Vec::new());
    // Whether a profile could not be read, and whether the OS refused one.
    let (mut failed, mut blocked) = (false, false);
    for p in &chosen {
        let label = crate::label(&p.profile);
        let id = p.profile.profile_id.as_str();
        let request = ReadRequest::browser("firefox")
            .profile(id)
            .include_session();
        let read = match unread(id) {
            Ok(None) => rookie_cookies::read(request).map_err(|e| e.to_string()),
            Ok(Some(why)) => Err(why),
            Err(e) => Err(e.to_string()),
        };
        let snapshot = match read {
            Ok(snapshot) => snapshot,
            Err(e) => {
                let files = std::iter::once(crate::path(&p.profile))
                    .chain(p.sources.iter().map(|s| s.path.as_str()));
                blocked |= crate::denied(files.map(|f| crate::replay(Path::new(f))));
                failed = true;
                checked.push(format!("  {label}: {e}"));
                checked.extend(never_remembers(p));
                continue;
            }
        };
        let cookies: Vec<_> = snapshot
            .detailed_cookies()
            .iter()
            .filter_map(|c| first_party(&c.cookie, &c.context, target.scheme()))
            .collect();
        let cookies = select_cookies(target, cookies);
        if cookies.is_empty() {
            checked.push(format!("  {label}: no cookies for this site"));
            checked.extend(never_remembers(p));
            checked.extend(snapshot.warnings().iter().map(|w| format!("    {w}")));
        } else {
            found.push(Found {
                warnings: Vec::new(),
                profile: label,
                cookies,
            });
        }
    }
    let checked = checked.join("\n");
    if let Some(found) = crate::only(found, "firefox", host)? {
        if !failed {
            return Ok(found);
        }
        bail!(
            "{}",
            crate::unsure(&found.profile, "Firefox", host, None, &checked)
        );
    }
    if blocked {
        let why = crate::refused("Firefox", cfg!(target_os = "macos"));
        bail!("could not read the Firefox cookies for {host}: {why}\nChecked:\n{checked}");
    }
    if failed {
        bail!("could not read the Firefox cookies for {host}.\nChecked:\n{checked}");
    }
    // The first line is quoted by the answer, so the other profiles' paths come under it.
    let (other, available) = if chosen.len() < profiles.len() {
        let list: Vec<_> = all.iter().map(|p| format!("  {p}")).collect();
        let list = format!("\nAvailable:\n{}", list.join("\n"));
        (
            " (or pick another profile with --profile, listed below)",
            list,
        )
    } else {
        ("", String::new())
    };
    Err(NoCookies(format!(
        "no Firefox profile has cookies for {host}. Log in to {target} in Firefox{other}, then try \
         again.\nChecked:\n{checked}{available}"
    ))
    .into())
}

/// Why a store of the profile `id` could not be read: `cookies.sqlite`, or the session store, of
/// which Firefox keeps several copies, so one that reads is enough. A read succeeds when any source
/// does and says nothing of the others, so without this a profile whose login is in the store it
/// lost looks signed out.
// TODO: drop once rookie-cookies' `read` says which source it could not read and ssoxy uses that
// release: https://github.com/teng-lin/rookie-cookies/issues/111
fn unread(id: &str) -> rookie_cookies::Result<Option<String>> {
    let request = ReportRequest::browser("firefox").profile(id);
    let report = rookie_cookies::extract_report(request)?;
    let sources = || report.profiles.iter().flat_map(|p| &p.sources);
    let stores = [
        ("persistent", "cookies.sqlite"),
        ("session", "session store"),
    ];
    Ok(stores.into_iter().find_map(|(role, store)| {
        let mut of_role = sources().filter(|s| s.source.role.as_str() == role);
        let first = of_role.next()?;
        let read = |status: &SourceStatusCode| *status == SourceStatusCode::succeeded();
        if read(&first.status) || of_role.any(|s| read(&s.status)) {
            return None;
        }
        let why = first.issues.first().map_or("unknown error", |i| &i.message);
        Some(format!("its {store} could not be read: {why}"))
    }))
}

/// Where rookie-cookies 0.6 looks for Firefox's profiles on this OS, from its
/// `browser_registry.json` and the same variables.
// TODO: once ssoxy uses a rookie-cookies release after 0.6.0, add the two Linux folders it looks in
// too: `$XDG_CONFIG_HOME/mozilla/firefox` (where Firefox 147+ creates new profiles) and Flatpak's
// `.var/app/org.mozilla.firefox/config/mozilla/firefox`:
// https://github.com/teng-lin/rookie-cookies/issues/94
fn roots() -> Vec<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        let dirs = [var("APPDATA"), var("LOCALAPPDATA")];
        return dirs
            .into_iter()
            .flatten()
            .map(|d| d.join(r"Mozilla\Firefox"))
            .collect();
    }
    let subdirs: &[&str] = if cfg!(target_os = "macos") {
        &["Library/Application Support/Firefox"]
    } else {
        &[
            "snap/firefox/common/.mozilla/firefox",
            ".mozilla/firefox",
            ".var/app/org.mozilla.firefox/.mozilla/firefox",
        ]
    };
    let home = var("HOME");
    home.iter()
        .flat_map(|h| subdirs.iter().map(|s| h.join(s)))
        .collect()
}

/// The profile each Firefox installation opens, from the `[Install...]` sections of
/// `profiles.ini` under `roots`, without repeats. A section stays after its installation is removed.
fn install_defaults(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut defaults = Vec::new();
    for root in roots {
        let Ok(ini) = std::fs::read_to_string(root.join("profiles.ini")) else {
            continue;
        };
        for default in defaults_in(&ini) {
            let default = root.join(default);
            if !defaults.contains(&default) {
                defaults.push(default);
            }
        }
    }
    defaults
}

/// The `Default=` of each `[Install...]` section in `ini`, without repeats. A byte order mark at
/// the start, as rookie also allows, would otherwise hide the first section.
fn defaults_in(ini: &str) -> Vec<&str> {
    let (mut install, mut defaults) = (false, Vec::new());
    for line in ini.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            install = line.starts_with("[Install");
        } else if install
            && let Some(default) = line.strip_prefix("Default=")
            && !defaults.contains(&default)
        {
            defaults.push(default);
        }
    }
    defaults
}

/// A note when the profile is set to "Never remember history", which is private browsing from
/// start to end: Firefox then writes no cookies to disk.
fn never_remembers(p: &rookie_cookies::report::ProfileDescriptor) -> Option<String> {
    let prefs = Path::new(crate::path(&p.profile)).join("prefs.js");
    let prefs = std::fs::read_to_string(prefs).unwrap_or_default();
    let on = prefs.contains(r#"user_pref("browser.privatebrowsing.autostart", true);"#);
    on.then(|| {
        "    Firefox is set to never remember history, so it keeps cookies only in memory, where \
         ssoxy can't read them"
            .to_owned()
    })
}

/// The cookie as a normal Firefox tab of a `scheme` page sends it, or `None` when such a tab never
/// would: Firefox keeps the cookies of each container and of private windows apart from the
/// normal tabs'. A partitioned cookie (Total Cookie Protection, or CHIPS) keeps its partition, the
/// site of the top-level page it was set under, so that [`select_cookies`] sends it only to that
/// site.
///
/// shortcut: a profile with `privacy.firstparty.isolate` (an about:config-only setting) tags every
/// cookie with the site it was set on, and those are all sent here; filter on `firstPartyDomain` if
/// anyone runs ssoxy with it.
fn first_party(
    cookie: &rookie_cookies::enums::Cookie,
    ctx: &CookieContext,
    scheme: &str,
) -> Option<Cookie> {
    if ctx.user_context_id.unwrap_or(0) != 0 || ctx.private_browsing_id.unwrap_or(0) != 0 {
        return None;
    }
    let partition_key = match ctx.partition_key.as_deref() {
        None | Some("") => None,
        Some(key) => {
            // "(<scheme>,<site>[,<port>][,f])", where `f` marks a frame with a cross-site frame
            // above it (A in B in A), which a top-level page of the site never sees.
            let inner = key.strip_prefix('(')?.strip_suffix(')')?;
            let mut fields = inner.split(',');
            let (key_scheme, site) = (fields.next()?, fields.next()?);
            if key_scheme != scheme || fields.any(|f| f == "f") {
                return None;
            }
            Some(format!(".{site}"))
        }
    };
    Some(Cookie {
        partition_key,
        ..crate::map_rookie(cookie)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(ctx: impl FnOnce(&mut CookieContext)) -> Option<Cookie> {
        let cookie = rookie_cookies::enums::Cookie {
            domain: "app.example.org".into(),
            path: "/".into(),
            secure: true,
            expires: None,
            name: "keep".into(),
            value: "v".into(),
            http_only: true,
            same_site: 0,
        };
        let mut context = CookieContext::default();
        ctx(&mut context);
        first_party(&cookie, &context, "https")
    }

    #[test]
    fn counts_the_profile_of_each_installation_once() {
        let ini = "\u{feff}[Install11]\nDefault=Profiles/a\nLocked=1\n\n[Install22]\n\
                   Default=Profiles/a\n\n[Profile0]\nPath=Profiles/b\nDefault=1\n\n\
                   [Install33]\r\nDefault=Profiles/c\r\n";
        assert_eq!(defaults_in(ini), ["Profiles/a", "Profiles/c"]);
    }

    #[test]
    fn a_normal_tab_sends_neither_containers_nor_private_windows() {
        assert!(keep(|_| {}).is_some_and(|c| c.partition_key.is_none()));
        assert!(keep(|c| c.user_context_id = Some(0)).is_some());
        assert!(keep(|c| c.user_context_id = Some(2)).is_none());
        assert!(keep(|c| c.private_browsing_id = Some(1)).is_none());
    }

    #[test]
    fn a_partitioned_cookie_keeps_its_site() {
        let key = |k: &str| keep(|c| c.partition_key = Some(k.into())).map(|c| c.partition_key);
        let site = Some(Some(".example.org".to_owned()));
        assert_eq!(key("(https,example.org)"), site);
        assert_eq!(key("(https,example.org,8443)"), site);
        assert_eq!(key(""), Some(None));
        // Never sent rather than sent everywhere.
        assert_eq!(key("example.org"), None);
    }

    #[test]
    fn a_top_level_page_never_sees_another_schemes_partition_or_a_cross_site_frames() {
        let key = |k: &str| keep(|c| c.partition_key = Some(k.into()));
        assert!(key("(http,example.org)").is_none());
        assert!(key("(https,example.org,f)").is_none());
        assert!(key("(https,example.org,8443,f)").is_none());
    }
}
