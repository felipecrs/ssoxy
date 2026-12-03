//! Firefox's cookie store. Firefox keeps its cookies in plain text: the persistent ones in
//! `cookies.sqlite`, the session-only ones in its session store, which it rewrites while it runs.
//! rookie reads both, the database through a copy with its write-ahead log, so there is no key to
//! ask for and no lock to wait on.
use anyhow::{Context, Result, bail};
use rookie_cookies::{ReadRequest, enums::CookieContext};
use ssoxy_core::cookie::{Cookie, Found, NoCookies, select_cookies};
use url::Url;

/// The cookies a normal tab of Firefox's default profile, or of the one `--profile` names, would
/// send to `target`. The default profile is the one Firefox itself opens, as its `profiles.ini`
/// names it for each installation: Firefox leaves the profiles of older installs behind, and their
/// stale cookies must not count.
pub(crate) fn load_for(target: &Url, host: &str, want: Option<&str>) -> Result<Found> {
    let profiles =
        rookie_cookies::browser_profiles("firefox").context("finding Firefox's profiles")?;
    let all = || {
        let names = profiles.iter().map(|p| crate::path(&p.profile));
        names.collect::<Vec<_>>().join(", ")
    };
    let chosen: Vec<_> = profiles
        .iter()
        .filter(|p| {
            want.map_or(p.is_default, |want| {
                crate::profile_matches(&p.profile, want)
            })
        })
        .collect();
    if chosen.is_empty() {
        match want {
            Some(want) => bail!("no Firefox profile matches {want:?}; available: {}", all()),
            None if profiles.is_empty() => bail!("no Firefox profile was found"),
            None => bail!(
                "Firefox has no default profile. Pick one with --profile: {}",
                all()
            ),
        }
    }
    let (mut found, mut checked, mut failed) = (Vec::new(), Vec::new(), false);
    for p in chosen {
        let label = crate::label(&p.profile);
        let request = ReadRequest::browser("firefox")
            .profile(p.profile.profile_id.as_str())
            .include_session();
        let snapshot = match rookie_cookies::read(request) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                failed = true;
                checked.push(format!("  {label}: {e}"));
                continue;
            }
        };
        let cookies: Vec<_> = snapshot
            .detailed_cookies()
            .iter()
            .filter_map(|c| first_party(&c.cookie, &c.context))
            .collect();
        let cookies = select_cookies(target, cookies);
        if cookies.is_empty() {
            checked.push(format!("  {label}: no cookies for this site"));
            checked.extend(snapshot.warnings().iter().map(|w| format!("    {w}")));
        } else {
            found.push(Found {
                profile: label,
                cookies,
            });
        }
    }
    if let Some(found) = crate::only(found, "firefox", host)? {
        return Ok(found);
    }
    let checked = checked.join("\n");
    if failed {
        bail!("could not read the Firefox cookies for {host}.\nChecked:\n{checked}");
    }
    let other = if want.is_none() && profiles.len() > 1 {
        format!(" (or pick another profile with --profile: {})", all())
    } else {
        String::new()
    };
    Err(NoCookies(format!(
        "no Firefox profile has cookies for {host}. Log in to {target} in Firefox{other}, then try \
         again.\nChecked:\n{checked}"
    ))
    .into())
}

/// The cookie as a normal Firefox tab sends it, or `None` when such a tab never would: Firefox keeps
/// the cookies of each container and of private windows apart from the normal tabs'. A partitioned
/// cookie (Total Cookie Protection, or CHIPS) keeps its partition, the site of the top-level page it
/// was set under, so that [`select_cookies`] sends it only to that site.
///
/// shortcut: a profile with `privacy.firstparty.isolate` (an about:config-only setting) tags every
/// cookie with the site it was set on, and those are all sent here; filter on `firstPartyDomain` if
/// anyone runs ssoxy with it.
fn first_party(cookie: &rookie_cookies::enums::Cookie, ctx: &CookieContext) -> Option<Cookie> {
    if ctx.user_context_id.unwrap_or(0) != 0 || ctx.private_browsing_id.unwrap_or(0) != 0 {
        return None;
    }
    let partition_key = match ctx.partition_key.as_deref() {
        None | Some("") => None,
        Some(key) => {
            // The scheme and the site, as in "(https,example.com)".
            let inner = key.strip_prefix('(')?.strip_suffix(')')?;
            let site = inner.split(',').nth(1)?;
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
        first_party(&cookie, &context)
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
        assert_eq!(
            key("(https,example.org)"),
            Some(Some(".example.org".into()))
        );
        assert_eq!(
            key("(http,localhost,8080)"),
            Some(Some(".localhost".into()))
        );
        assert_eq!(key(""), Some(None));
        // Never sent rather than sent everywhere.
        assert_eq!(key("example.org"), None);
    }
}
