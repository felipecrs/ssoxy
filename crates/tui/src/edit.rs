//! The dashboard's writes: the one place it changes ssoxy's state (ADR 0051). Each goes through the
//! code the commands use, so a comment in the config file stays, a value the config would refuse is
//! refused before anything is written, and the result is the same as typing the command:
//! `ssoxy allow add|remove` for the allow list and [`settings::update`] for a site's keys. Every
//! change that was made is also written to the local log, as the `tui` event, so the audit shows
//! what a person changed in the dashboard.
use crate::data::Env;
use anyhow::{Result, bail};
use clap::ValueEnum;
use jsonc_parser::cst::CstObject;
use serde_json::Value;
use ssoxy_core::config::{Browser, BrowserKind};
use ssoxy_core::log::{self, Outcome, Timestamp};
use ssoxy_core::settings::{self, Config, Method};

/// A key of a site the dashboard sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Method,
    Browser,
}

impl Key {
    pub fn name(self) -> &'static str {
        match self {
            Key::Method => "method",
            Key::Browser => "browser",
        }
    }

    /// The values a press of the key walks through, after "not set" (the site follows the
    /// defaults).
    pub fn values(self) -> Vec<&'static str> {
        match self {
            Key::Method => Method::value_variants().iter().map(|m| m.id()).collect(),
            // The Chromium browsers, then Firefox, which only the `cookies` method reads.
            Key::Browser => BrowserKind::value_variants()
                .iter()
                .map(|b| b.id())
                .chain(["firefox"])
                .collect(),
        }
    }

    /// The value after `current` in the walk: the first, ..., the last, and then not set.
    pub fn next(self, current: Option<&str>) -> Option<&'static str> {
        let values = self.values();
        match current.and_then(|c| values.iter().position(|v| *v == c)) {
            None => values.first().copied(),
            Some(i) => values.get(i + 1).copied(),
        }
    }
}

/// Writes the `tui` line of a change that was made. A log that can't be written is no failure of
/// the change: it was made.
fn audit(env: &Env, command: &str, host: Option<String>, hosts: Vec<String>, began: Timestamp) {
    let line = log::Command {
        at: began,
        command,
        host,
        hosts,
        outcome: Outcome::Done,
        error: None,
        exit: 0,
        duration_ms: u64::try_from((env.now)().duration_since(began).as_millis().max(0))
            .unwrap_or(0),
    };
    let _ = log::append(&env.log(), "tui", &line);
}

/// Adds `host` (a host, a pattern, a URL, a site's name: as `allow add` takes it) to the allow
/// list. Returns the pattern, and whether the list changed: one that was already there is no change
/// and is not logged.
pub fn allow_add(env: &Env, host: &str) -> Result<(String, bool)> {
    let began = (env.now)();
    let before = Config::load(&env.config)?.allow;
    let added = ssoxy_core::allow::add(&env.paths(), &[host.to_owned()])?;
    let _ = ssoxy_core::allow::take_accepted();
    let pattern = added.into_iter().next().unwrap_or_default();
    let changed = !before.contains(&pattern);
    if changed {
        audit(env, "tui allow add", None, vec![pattern.clone()], began);
    }
    Ok((pattern, changed))
}

/// Takes `host` out of the allow list. Errors when it was not there.
pub fn allow_remove(env: &Env, host: &str) -> Result<String> {
    let began = (env.now)();
    let (removed, missing) = ssoxy_core::allow::remove(&env.paths(), &[host.to_owned()])?;
    let _ = ssoxy_core::allow::take_accepted();
    if let Some(gone) = missing.first() {
        bail!("{gone} is not in `allow`");
    }
    let pattern = removed.into_iter().next().unwrap_or_default();
    audit(env, "tui allow remove", None, vec![pattern.clone()], began);
    Ok(pattern)
}

/// What a site's `key` may be, given the rest of the site: the combinations the commands refuse
/// when they run, refused here before the file is written.
fn check(config: &Config, site: &str) -> Result<()> {
    let Some((name, s)) = config.site(site) else {
        bail!("no site named {site}");
    };
    let method = Method::of(config, s);
    if s.profile.is_some() && !method.takes("profile") {
        bail!(
            "{name} has a `profile`, which only the `cookies` method takes: remove it first, or \
             keep the method"
        );
    }
    if s.capture.is_some() && method != Method::Capture {
        bail!("{name} has `capture` options, which only the `capture` method takes");
    }
    if matches!(s.browser.map(|b| b.0), Some(Browser::Firefox)) && method != Method::Cookies {
        bail!("{name}'s browser is Firefox, which only the `cookies` method reads");
    }
    Ok(())
}

/// Where a field is: the top of the file or one site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Global,
    Site(String),
}

/// What the config file holds at `path` in `scope`, as JSON; `None` for a key that is not there.
pub fn current(config: &Config, scope: &Scope, path: &[String]) -> Option<Value> {
    let root = match scope {
        Scope::Global => serde_json::to_value(config).ok()?,
        Scope::Site(name) => serde_json::to_value(config.site(name)?.1).ok()?,
    };
    path.iter()
        .try_fold(&root, |v, key| v.get(key.as_str()))
        .filter(|v| !v.is_null())
        .cloned()
}

/// Makes `path` hold `value` in the object `obj`, or removes it for `None`, and with it the
/// objects above that are left empty.
fn apply(obj: &CstObject, path: &[String], value: &Option<Value>) {
    match path {
        [] => {}
        [key] => match value {
            Some(v) => settings::set(obj, key, v),
            None => settings::unset(obj, key),
        },
        [key, rest @ ..] => {
            let child = match value {
                Some(_) => Some(obj.object_value_or_set(key)),
                None => obj.object_value(key),
            };
            let Some(child) = child else { return };
            apply(&child, rest, value);
            if value.is_none() && child.properties().is_empty() {
                settings::unset(obj, key);
            }
        }
    }
}

/// Sets the key at `path` of `scope` to `value`, or removes it for `None` (it then follows the
/// defaults). Comments and layout of the file stay, and a value the config would refuse leaves the
/// file as it was. Returns whether the file changed: a value that is already there is no change and
/// is not logged. The log line names the key and never the value.
pub fn set_field(env: &Env, scope: &Scope, path: &[String], value: Option<Value>) -> Result<bool> {
    let began = (env.now)();
    let config = Config::load(&env.config)?;
    if let Scope::Site(name) = scope
        && config.site(name).is_none()
    {
        bail!("no site named {name}");
    }
    if current(&config, scope, path) == value {
        return Ok(false);
    }
    let paths = env.paths();
    let _lock = paths.lock()?;
    let saved = settings::update(
        &env.config,
        |top| {
            let obj = match scope {
                Scope::Global => top.clone(),
                Scope::Site(name) => {
                    let sites = top.object_value("sites");
                    let Some(site) = sites.and_then(|s| s.object_value(name)) else {
                        bail!("no site named {name} in the config file");
                    };
                    site
                }
            };
            apply(&obj, path, &value);
            Ok(())
        },
        |config| match scope {
            Scope::Site(name) => check(config, name),
            Scope::Global => config.sites.keys().try_for_each(|name| check(config, name)),
        },
    )?;
    let (command, host) = match scope {
        Scope::Global => (format!("tui set {}", path.join(".")), None),
        Scope::Site(name) => (
            format!("tui site set {}", path.join(".")),
            saved
                .site(name)
                .and_then(|(_, s)| url::Url::parse(&s.url).ok())
                .and_then(|u| u.host_str().map(str::to_owned)),
        ),
    };
    audit(env, &command, host, Vec::new(), began);
    Ok(true)
}

/// Sets `key` of the site called `site` to `value`, or removes it for `None`; see [`set_field`].
pub fn site_set(env: &Env, site: &str, key: Key, value: Option<&str>) -> Result<bool> {
    set_field(
        env,
        &Scope::Site(site.to_owned()),
        &[key.name().to_owned()],
        value.map(|v| Value::String(v.to_owned())),
    )
}

/// The value of `key` in the config file for `site`, as the file spells it.
#[cfg(test)]
pub fn site_value(config: &Config, site: &str, key: Key) -> Option<String> {
    let (_, s) = config.site(site)?;
    match key {
        Key::Method => s.method.map(|m| m.0.id().to_owned()),
        Key::Browser => s.browser.map(|b| b.0.id().to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tests::env_in;
    use serde_json::json;

    const CONFIG: &str = r#"// my sites
{
  "$schema": "https://ssoxy.felipecrs.com/schema/v0/config.json",
  // the default
  "method": "extension",
  "allow": [
    // work
    "grafana.example.com"
  ],
  "sites": {
    // the dashboards
    "grafana": { "url": "https://grafana.example.com", "profile": "Default", "method": "cookies" },
    "wiki": { "url": "https://wiki.example.com" } // plain
  }
}
"#;

    #[test]
    fn the_walk_of_a_key_ends_in_not_set() {
        assert_eq!(Key::Method.next(None), Some("cookies"));
        assert_eq!(Key::Method.next(Some("cookies")), Some("extension"));
        assert_eq!(Key::Method.next(Some("capture")), None);
        assert_eq!(Key::Browser.next(Some("firefox")), None);
        assert_eq!(Key::Browser.next(Some("nonsense")), Some("chrome"));
    }

    #[test]
    fn allow_add_and_remove_keep_comments_and_audit_the_change() {
        let (dir, env) = env_in(CONFIG);
        assert_eq!(
            allow_add(&env, "https://Wiki.example.com/p?token=SECRET").unwrap(),
            ("wiki.example.com".to_owned(), true)
        );
        let text = std::fs::read_to_string(&env.config).unwrap();
        for kept in [
            "// my sites",
            "// the default",
            "// work",
            "// the dashboards",
            "// plain",
        ] {
            assert!(text.contains(kept), "{text}");
        }
        assert!(text.contains("\"wiki.example.com\""), "{text}");
        assert_eq!(
            allow_remove(&env, "WIKI.example.com").unwrap(),
            "wiki.example.com"
        );
        let text = std::fs::read_to_string(&env.config).unwrap();
        assert!(
            !text.contains("\"wiki.example.com\"") && text.contains("// work"),
            "{text}"
        );
        assert!(allow_remove(&env, "nowhere.example").is_err());
        let log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        let lines: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!(lines[0]["event"], "tui");
        assert_eq!(lines[0]["command"], "tui allow add");
        assert_eq!(lines[0]["hosts"], json!(["wiki.example.com"]));
        assert_eq!(lines[1]["command"], "tui allow remove");
        assert!(!log.contains("SECRET"), "{log}");
    }

    #[test]
    fn a_change_that_changes_nothing_is_not_logged() {
        let (dir, env) = env_in(CONFIG);
        let (host, changed) = allow_add(&env, "grafana.example.com").unwrap();
        assert_eq!((host.as_str(), changed), ("grafana.example.com", false));
        assert!(!site_set(&env, "grafana", Key::Method, Some("cookies")).unwrap());
        assert!(!site_set(&env, "wiki", Key::Browser, None).unwrap());
        assert_eq!(std::fs::read_to_string(&env.config).unwrap(), CONFIG);
        assert!(!dir.path().join("log.jsonl").exists());
    }

    #[test]
    fn a_site_change_is_logged_by_its_key_and_never_its_value() {
        let (dir, env) = env_in(CONFIG);
        assert!(site_set(&env, "wiki", Key::Browser, Some("brave")).unwrap());
        let log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        assert!(
            log.contains("\"command\":\"tui site set browser\""),
            "{log}"
        );
        assert!(!log.contains("brave"), "{log}");
    }

    #[test]
    fn a_host_allow_refuses_leaves_the_file_alone() {
        let (_dir, env) = env_in(CONFIG);
        for bad in ["*", "*.com", "host:8080", "UPPER_case!", ""] {
            assert!(allow_add(&env, bad).is_err(), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(&env.config).unwrap(), CONFIG);
    }

    #[test]
    fn a_site_key_is_set_with_the_comments_kept_and_unset_again() {
        let (dir, env) = env_in(CONFIG);
        site_set(&env, "wiki", Key::Method, Some("cookies")).unwrap();
        site_set(&env, "wiki", Key::Browser, Some("brave")).unwrap();
        let text = std::fs::read_to_string(&env.config).unwrap();
        assert!(
            text.contains("// the dashboards") && text.contains("// plain"),
            "{text}"
        );
        let config = Config::load(&env.config).unwrap();
        assert_eq!(
            site_value(&config, "wiki", Key::Method).as_deref(),
            Some("cookies")
        );
        assert_eq!(
            site_value(&config, "wiki", Key::Browser).as_deref(),
            Some("brave")
        );
        site_set(&env, "wiki", Key::Browser, None).unwrap();
        let config = Config::load(&env.config).unwrap();
        assert_eq!(site_value(&config, "wiki", Key::Browser), None);
        let log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 3, "{log}");
        assert!(log.contains("\"host\":\"wiki.example.com\""), "{log}");
    }

    #[test]
    fn a_combination_the_commands_refuse_is_refused_with_the_file_untouched() {
        let (_dir, env) = env_in(CONFIG);
        // `grafana` has a profile, which only `cookies` takes.
        let e = site_set(&env, "grafana", Key::Method, Some("extension")).unwrap_err();
        assert!(e.to_string().contains("profile"), "{e}");
        let e = site_set(&env, "wiki", Key::Browser, Some("firefox")).unwrap_err();
        assert!(e.to_string().contains("Firefox"), "{e}");
        assert!(site_set(&env, "missing", Key::Method, Some("cookies")).is_err());
        assert_eq!(std::fs::read_to_string(&env.config).unwrap(), CONFIG);
    }

    #[test]
    fn a_config_that_does_not_parse_is_never_overwritten() {
        let (_dir, env) = env_in("{ \"allow\": [ ");
        assert!(allow_add(&env, "a.example").is_err());
        assert!(site_set(&env, "a", Key::Method, Some("cookies")).is_err());
        assert_eq!(
            std::fs::read_to_string(&env.config).unwrap(),
            "{ \"allow\": [ "
        );
    }
}
