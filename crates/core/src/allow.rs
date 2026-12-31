//! The one list of sites that may use the user's session: `allow` in the config file
//! (docs/adr/0040-one-allow-list.md). `run`, `mcp`, `request`, `cookies` and `web` read it, whatever
//! the method: ssoxy reads a site's cookies, or copies its session, only for a host that is in it,
//! never on the strength of the command alone. A site that isn't in it fails with
//! `site_not_allowed`. The extension keeps its own per-site permission, which the browser grants
//! from a click; the error says which of the two is missing.
use crate::cookie::{CookieSource, Found};
use crate::output::{self, Json};
use crate::settings::{self, Config, Paths};
use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use jsonc_parser::cst::CstInputValue;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// Whether `host` is the host `pattern` names: itself, `*.domain` for the domain and its
/// subdomains, or `*`.
pub fn matches(pattern: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    pattern == "*"
        || pattern == host
        || pattern
            .strip_prefix("*.")
            .is_some_and(|d| host == d || host.ends_with(&format!(".{d}")))
}

/// The longest host pattern: a DNS name is at most 253 characters, plus `*.`.
const PATTERN_MAX: usize = 255;

/// Refuses a host pattern that never matches or matches too much. An exact host is written as a
/// URL writes it (`www.example.com`, `localhost`, `127.0.0.1`, `[::1]`); `*.example.com` is a
/// domain and its subdomains, never an IP address, a public suffix (`*.com.br`) or a domain with
/// some under it (`*.kawasaki.jp`). A suffix named whole is a host like another. An error
/// shows the entry only escaped, and suggests only what passes.
pub fn check_pattern(p: &str) -> Result<()> {
    // Before any parsing: an entry no host can be as long as.
    if p.len() > PATTERN_MAX {
        bail!(
            "a host pattern of {} bytes is longer than any host (at most {PATTERN_MAX})",
            p.len()
        );
    }
    if let Some((host, port)) = p.rsplit_once(':')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && pattern(host).is_ok()
    {
        bail!("{p:?} has a port: drop it, as in `{host}`");
    }
    // As cookie domains are written: never matches a host.
    if let Some(rest) = p.strip_prefix('.') {
        let wildcard = format!("*.{rest}");
        if pattern(&wildcard).is_ok() {
            bail!("{p:?} is not a host: write `{wildcard}` for the domain and its subdomains");
        }
    }
    pattern(p)
}

/// Whether `domain` (a lowercase, punycode name) is itself a public suffix of the Public Suffix
/// List, its private section too (`github.io`, `blogspot.com`), or has public suffixes under it by
/// a wildcard rule (`kawasaki.jp`, `compute.amazonaws.com`): `*.domain` would allow sites of many
/// owners, not one. A name the list doesn't know (`corp`) counts as a suffix, as the list's
/// default rule has it.
///
/// A suffix the list names by an explicit rule under `domain` (`s3.amazonaws.com` under
/// `amazonaws.com`) is out of reach: the `psl` crate answers a name, it doesn't list its rules.
/// The extension's bundled list sees them (docs/adr/0047-no-public-suffix-in-allow.md).
fn is_suffix(domain: &str) -> bool {
    let suffix = |name: &str| psl::suffix(name.as_bytes()).map(|s| s.as_bytes().len());
    suffix(domain) == Some(domain.len()) || suffix(&format!("x.{domain}")) > Some(domain.len())
}

/// The domain a site may keep its session cookie on above `host`: its registrable domain (the
/// widest parent the extension's popup offers, ADR 0047), when `host` is a name below it and
/// `*.domain` passes [`check_pattern`]. `None` for an IP address, a public suffix and a registrable
/// domain itself, with or without a trailing dot. A domain that only an explicit suffix rule makes
/// wide (`salesforce.com`: see `is_suffix`) is returned too: the popup offers it as a host alone,
/// which the caller that words the hint looks up (docs/adr/0047-no-public-suffix-in-allow.md).
pub fn parent_domain(host: &str) -> Option<String> {
    let Ok(url::Host::Domain(host)) = url::Host::parse(host) else {
        return None;
    };
    // A trailing dot (`example.org.`) names the same host, as the popup reads it. `psl` leaves it
    // out of the domain it returns, so `example.org.` would sit below its own domain.
    let host = host.strip_suffix('.').unwrap_or(&host);
    let domain = psl::domain_str(host).filter(|d| *d != host)?;
    check_pattern(&format!("*.{domain}")).ok()?;
    Some(domain.to_owned())
}

/// [`check_pattern`] without the hints for a port or a leading dot, so it never calls itself.
fn pattern(p: &str) -> Result<()> {
    let not_host = || {
        anyhow!(
            "{p:?} is not a host (`www.example.com`) or a domain and its subdomains \
             (`*.example.com`)"
        )
    };
    // `*` belongs only at the start, and every label holds something.
    let labels_ok = |d: &str| !d.contains('*') && !d.split('.').any(str::is_empty);
    if let Some(rest) = p.strip_prefix("*.") {
        let Ok(host) = url::Host::parse(rest) else {
            return Err(not_host());
        };
        let url::Host::Domain(domain) = host else {
            bail!("{p:?} puts a wildcard on an IP address: name the address itself");
        };
        if !labels_ok(&domain) {
            return Err(not_host());
        }
        // A public suffix is everyone's sites, not one; checked before the spelling, so the
        // spelling's suggestion passes.
        if is_suffix(&domain) {
            // `*.example.<domain>` when that is a site's domain; under a wildcard rule
            // (`*.kawasaki.jp`) it is a suffix too, so name a host there.
            let site = match is_suffix(&format!("example.{domain}")) {
                true => format!("www.example.{domain}"),
                false => format!("*.example.{domain}"),
            };
            bail!(
                "{p:?} is a public suffix, or has some under it: it covers sites of many \
                 owners, not one. Name the site's own domain, as in `{site}`"
            );
        }
        if domain != rest {
            bail!("{p:?} is not written as a URL writes it: write `*.{domain}`");
        }
        return Ok(());
    }
    let Ok(host) = url::Host::parse(p) else {
        return Err(not_host());
    };
    if let url::Host::Domain(domain) = &host
        && !labels_ok(domain)
    {
        return Err(not_host());
    }
    let written = host.to_string();
    if written != p {
        bail!("{p:?} is not written as a URL writes it: write `{written}`");
    }
    Ok(())
}

/// Refuses an `allow` with a pattern [`check_pattern`] refuses; `*` is every host.
pub fn check_allow(allow: &[String]) -> Result<()> {
    for p in allow.iter().filter(|p| *p != "*") {
        check_pattern(p).context("allow")?;
    }
    Ok(())
}

/// The hosts the user allowed, with the file that says so.
#[derive(Clone, Debug, Default)]
pub struct Allow {
    patterns: Vec<String>,
    file: PathBuf,
}

impl Allow {
    /// `config`'s `allow`, checked.
    pub fn of(config: &Config) -> Result<Self> {
        check_allow(&config.allow)?;
        Ok(Self {
            patterns: config
                .allow
                .iter()
                .map(|p| p.to_ascii_lowercase())
                .collect(),
            file: config.path.clone(),
        })
    }

    /// The list in the config file, which has none until `ssoxy allow add` writes one.
    pub fn load() -> Result<Self> {
        let paths = Paths::get()?;
        Self::of(&Config::load(&paths.config)?)
    }

    /// The host patterns, in lowercase.
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// How many host patterns the user allowed.
    pub fn count(&self) -> usize {
        self.patterns.len()
    }

    /// Whether the user allowed `host`.
    pub fn allows(&self, host: &str) -> bool {
        self.patterns.iter().any(|p| matches(p, host))
    }

    /// Whether a pattern other than `*` allows `host`: the user named the site, or its domain.
    pub fn names(&self, host: &str) -> bool {
        self.patterns.iter().any(|p| p != "*" && matches(p, host))
    }

    /// Whether the user listed `host` itself by name: a pattern equal to it, and not `*` or a
    /// domain's `*.` that happens to cover it.
    pub fn lists(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.patterns.contains(&host)
    }

    /// `Ok` when the user allowed `url`'s host, else [`NotAllowed`].
    pub fn check(&self, url: &Url) -> Result<()> {
        let host = url.host_str().unwrap_or_default();
        match self.allows(host) {
            true => Ok(()),
            false => Err(NotAllowed {
                host: host.to_owned(),
                file: self.file.clone(),
            }
            .into()),
        }
    }
}

/// Whether `host` can go as it is into a command the user may paste: a URL's host may hold `;`,
/// `$` or `&`, which a shell runs.
pub fn pasteable(host: &str) -> bool {
    match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
        None => (host.bytes()).all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
    }
}

/// Whether the user can be asked to allow `host`, on ssoxy's card or by `request_access`: one
/// exact name, never a pattern, and nothing a shell reads in the `ssoxy allow add` line they may
/// paste.
pub fn askable(host: &str) -> bool {
    pasteable(host) && check_pattern(host).is_ok()
}

/// The command that allows `host`, as ssoxy suggests it. A host a shell would read is left out.
pub fn add_command(host: &str) -> String {
    let host = if pasteable(host) { host } else { "<host>" };
    format!("ssoxy allow add {host}")
}

/// A site that isn't in `allow`: ssoxy's own list is what is missing, so its fix is `ssoxy allow
/// add`. The extension's per-site permission, which the browser asks for in the extension's
/// popup, is a different refusal: its message names the extension.
#[derive(Debug)]
pub struct NotAllowed {
    pub host: String,
    pub file: PathBuf,
}

/// What [`NotAllowed`] says between the host and the file: a command's caller that has only the
/// words to go by (`ssoxy request` run as a child) tells this refusal from the extension's by it.
pub const NOT_IN_ALLOW: &str = "is not in `allow` in";

impl std::fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { host, file } = self;
        write!(
            f,
            "site_not_allowed: {host} {NOT_IN_ALLOW} {}, so ssoxy won't use your session \
             there. If you trust it, allow it once with `{}`",
            file.display(),
            add_command(host)
        )
    }
}

impl std::error::Error for NotAllowed {}

/// How long a call waits for the user to allow a site in the extension, from when it began.
/// `ssoxy web`, `request` and `run` all wait this long (ADR 0049).
pub const ANSWER_WITHIN: Duration = Duration::from_secs(300);

/// How long an MCP tool call that isn't a task may wait for the user before it answers, from when
/// it began: a client gives up on a call by itself (the MCP TypeScript SDK after 60 s, progress or
/// not, and mcpproxy after 2 minutes), and then the agent learns nothing. A later call picks up
/// where the user left off (ADR 0091).
pub const CALL_WITHIN: Duration = Duration::from_secs(45);

/// Set by `ssoxy mcp` on the `ssoxy request` it starts: the whole seconds its own tool call
/// has left to wait, in place of [`ANSWER_WITHIN`].
pub const WAIT_ENV: &str = "SSOXY_WAIT_S";

/// `d` as a person reads it, to the nearest second: `5 minutes`, `45 seconds`.
pub fn how_long(d: Duration) -> String {
    let s = d.as_secs_f64().round() as u64;
    match s {
        60.. if s.is_multiple_of(60) => format!("{} minutes", s / 60),
        _ => format!("{s} seconds"),
    }
}

/// How often a waiting call asks the extension again. A refusal costs it one message.
pub const POLL: Duration = Duration::from_secs(2);

/// How long an MCP tool call that isn't a task may go on loading pages, from when it began: a load
/// still running then is `timed_out`, and what did load is the answer. Under mcpproxy's 2 minutes
/// (ADR 0091).
pub const READ_WITHIN: Duration = Duration::from_secs(100);

/// Reads the session for `target` from `source`. When the extension refuses the site until the
/// user allows it ([`CookieSource::refused_until_allowed`]) and `attended` (somebody can be asked:
/// see [`crate::ask::attended`], and not under `--ask never`), the call waits as `ssoxy web` does:
/// it tells the user once, on stderr, brings their browser to the front
/// ([`CookieSource::load_in_front`]), and reads again every [`POLL`], and goes on with the same call
/// the moment the extension serves the site. After [`ANSWER_WITHIN`] (less, under [`WAIT_ENV`]) it
/// ends with the refusal, `site_not_allowed`. Unattended it fails at once, as before. Nothing here
/// clicks Allow: only the user can.
pub async fn load_waiting(
    source: &Arc<dyn CookieSource>,
    target: &Url,
    attended: bool,
) -> Result<Found> {
    let within = std::env::var(WAIT_ENV).ok().and_then(|s| s.parse().ok());
    let within = within.map_or(ANSWER_WITHIN, |s| Duration::from_secs(s).min(ANSWER_WITHIN));
    load_within(source, target, attended, within).await
}

async fn load_within(
    source: &Arc<dyn CookieSource>,
    target: &Url,
    attended: bool,
    within: Duration,
) -> Result<Found> {
    let deadline = tokio::time::Instant::now() + within;
    let mut told = false;
    loop {
        let (s, t) = (source.clone(), target.clone());
        // Only the look that may tell the user brings their browser forward, not each one.
        let front = attended && !told;
        let read = tokio::task::spawn_blocking(move || match front {
            true => s.load_in_front(&t),
            false => s.load(&t),
        })
        .await
        .context("cookie read task panicked")?;
        let Err(e) = read else { return read };
        if !attended || !source.refused_until_allowed(&e) {
            return Err(e);
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let host = target.host_str().unwrap_or("the site");
        if left.is_zero() {
            return Err(e.context(format!(
                "the user didn't allow {host} in the extension within {}",
                how_long(within)
            )));
        }
        if !std::mem::replace(&mut told, true) {
            crate::notify::tell("needs you", &allow_notice(&e, within));
        }
        tokio::time::sleep(POLL.min(left)).await;
    }
}

/// What the user is told while a call waits: the extension's own words, which name the site and the
/// click ("the ssoxy extension is not allowed to read cookies for X. Click ..."), then that ssoxy
/// goes on by itself.
fn allow_notice(refused: &anyhow::Error, within: Duration) -> String {
    let said = crate::notify::first_line(refused);
    format!(
        "{}. ssoxy goes on by itself once you have allowed it, for up to {}. \
         Only you can allow a site: ssoxy never does.",
        said.trim_end_matches('.'),
        how_long(within)
    )
}

/// The sites that may use your session: ssoxy never reads a site's cookies, or copies its
/// session, unless its host is in the list.
#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Allow hosts to use your session, in `allow` in the config file, which keeps its comments
    /// and layout. A host is `www.example.com`, or `*.example.com` for a domain and its
    /// subdomains; a URL gives its host, and a site's name in the config file gives its URL's. `*` (every host) is never added by a
    /// command: write it in the file yourself.
    Add {
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
    },
    /// Take hosts out of `allow`, written as `add` takes them (capitals are fine). A host that
    /// isn't there is an error: it exits 1, after taking out the others.
    Remove {
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
    },
    /// Print the hosts in `allow`, one per line.
    List {
        #[command(flatten)]
        json: Json,
    },
}

/// What `allow list` answers (`data`).
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Allowed {
    /// The config file the list is in.
    pub file: String,
    /// The hosts that may use your session, as the file has them: `www.example.com`,
    /// `*.example.com` or `*`.
    pub allow: Vec<String>,
}

/// The hosts `add` or `remove` took, once `allow` accepted them: what the local log says, and not
/// what was typed, which may hold a query or a password.
static ACCEPTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn accepted(hosts: Vec<String>) {
    *ACCEPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hosts;
}

/// The hosts the command that just ran added to or took from `allow`, taken.
pub fn take_accepted() -> Vec<String> {
    std::mem::take(
        &mut *ACCEPTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// Runs `cmd` and returns the exit code.
pub fn command(cmd: Cmd) -> Result<u8> {
    let paths = Paths::get()?;
    match cmd {
        Cmd::List { json } => {
            let config = Config::load(&paths.config)?;
            config.warn();
            check_allow(&config.allow)?;
            let mut warnings = Vec::new();
            if config.allow.is_empty() {
                warnings.push(format!(
                    "No host is allowed in {}: `ssoxy allow add <host>` adds one.",
                    paths.config.display()
                ));
            }
            if config.allow.iter().any(|p| p == "*") {
                warnings.push(
                    "`*` is in `allow`: every site may use your session, for every command and \
                     every page an agent opens."
                        .into(),
                );
            }
            let data = Allowed {
                file: paths.config.display().to_string(),
                allow: config.allow.clone(),
            };
            output::emit(
                json,
                true,
                &serde_json::to_value(&data)?,
                &warnings,
                &config.allow.join("\n"),
            );
        }
        Cmd::Add { hosts } => {
            for host in add(&paths, &hosts)? {
                println!("Allowed {host}");
            }
        }
        Cmd::Remove { hosts } => {
            let (removed, missing) = remove(&paths, &hosts)?;
            for host in &removed {
                println!("Removed {host}");
            }
            for host in &missing {
                crate::eprintln!("{host} was not in `allow`");
            }
            return Ok(u8::from(!missing.is_empty()));
        }
    }
    Ok(0)
}

/// Adds `hosts`, as `allow add` takes them (a host, a URL, a site's name), to `allow` in the config
/// file of `paths`, and returns the patterns written. The one code path of `ssoxy allow add` and
/// of the dashboard.
pub fn add(paths: &Paths, hosts: &[String]) -> Result<Vec<String>> {
    let config = Config::load(&paths.config)?;
    let hosts = hosts
        .iter()
        .map(|h| written(h, &config))
        .collect::<Result<Vec<_>>>()?;
    // What `allow` accepted, for the local log: never the argument as it was typed.
    accepted(hosts.clone());
    let _lock = paths.lock()?;
    let saved = save_in(&paths.config, &hosts, &[])?;
    for host in &hosts {
        if !saved.allow.contains(host) {
            bail!("{host} was not saved");
        }
    }
    Ok(hosts)
}

/// Takes `hosts`, as `allow remove` takes them, out of `allow`: the patterns removed, and those
/// that were not there.
pub fn remove(paths: &Paths, hosts: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let _lock = paths.lock()?;
    let before = Config::load(&paths.config)?;
    let hosts: Vec<String> = hosts.iter().map(|h| named(h, &before)).collect();
    let saved = save_in(&paths.config, &[], &hosts)?;
    let (removed, missing): (Vec<String>, Vec<String>) = hosts
        .into_iter()
        .partition(|h| before.allow.contains(h) && !saved.allow.contains(h));
    accepted(removed.clone());
    Ok((removed, missing))
}

/// The host a URL, or a site's name in `config`, stands for: its URL's.
fn resolved(arg: &str, config: &Config) -> Option<String> {
    let url = match arg.contains("://") {
        true => Url::parse(arg).ok(),
        false => (config.site(arg)).and_then(|(_, site)| Url::parse(&site.url).ok()),
    };
    url.as_ref().and_then(Url::host_str).map(str::to_owned)
}

/// The pattern `arg` names in `allow`, as `add` wrote it: a URL's host, a site's name's, or the
/// pattern itself, in lowercase.
fn named(arg: &str, config: &Config) -> String {
    resolved(arg, config).unwrap_or_else(|| arg.to_ascii_lowercase())
}

/// The pattern to add for `arg`: it must pass [`check_pattern`], and is never `*`, which the user
/// writes into the file themselves.
fn written(arg: &str, config: &Config) -> Result<String> {
    // A host that can't be added is a wrong argument: exit code 2 (ADR 0038).
    if arg.contains("://") {
        Url::parse(arg).map_err(|e| output::usage(format!("{arg:?} is not a URL: {e}")))?;
    }
    let host = resolved(arg, config).unwrap_or_else(|| arg.to_owned());
    if host == "*" {
        crate::bail_usage!(
            "`*` allows every host, so no command adds it: if you mean it, write              `\"allow\": [\"*\"]` in {} yourself",
            Paths::get()?.config.display()
        );
    }
    check_pattern(&host).map_err(|e| output::usage(format!("{arg:?}: {e}")))?;
    Ok(host)
}

/// Adds `add` to `allow` in the config file and removes `remove`, each only where it changes the
/// list. Hold [`Paths::lock`] around it.
pub fn save(add: &[String], remove: &[String]) -> Result<Config> {
    save_in(&Paths::get()?.config, add, remove)
}

/// [`save`] in the config file at `config`.
pub fn save_in(config: &Path, add: &[String], remove: &[String]) -> Result<Config> {
    settings::update(
        config,
        |top| {
            let allow = top.array_value_or_set("allow");
            let holds = |e: &jsonc_parser::cst::CstNode, host: &str| {
                e.to_serde_value()
                    .and_then(|v| v.as_str().map(|v| v == host))
                    == Some(true)
            };
            for host in remove {
                for e in allow.elements() {
                    if holds(&e, host) {
                        e.remove();
                    }
                }
            }
            for host in add {
                if !allow.elements().iter().any(|e| holds(e, host)) {
                    allow.append(CstInputValue::String(host.clone()));
                }
            }
            Ok(())
        },
        |config| check_allow(&config.allow),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_names_a_host_a_domain_or_every_host() {
        assert!(matches("a.example", "A.example"));
        assert!(!matches("a.example", "b.a.example"));
        assert!(matches("*.example.com", "example.com"));
        assert!(matches("*.example.com", "b.a.example.com"));
        assert!(!matches("*.example.com", "badexample.com"));
        assert!(matches("*", "anything.test"));
    }

    #[test]
    fn only_an_allowed_host_passes_and_the_error_names_the_fix() {
        let allow = Allow {
            patterns: vec!["a.example".into(), "*.b.example".into()],
            file: PathBuf::from("config.jsonc"),
        };
        assert!(
            allow
                .check(&Url::parse("https://a.example/x").unwrap())
                .is_ok()
        );
        assert!(
            allow
                .check(&Url::parse("https://c.b.example/").unwrap())
                .is_ok()
        );
        let e = allow.check(&Url::parse("https://c.example/").unwrap());
        let e = e.unwrap_err().to_string();
        assert!(e.starts_with("site_not_allowed: c.example"), "{e}");
        assert!(e.contains("`ssoxy allow add c.example`"), "{e}");
        // Nothing is allowed until the file says so.
        assert!(!Allow::default().allows("a.example"));
    }

    #[test]
    fn a_wildcard_over_public_suffixes_is_never_allowed_and_the_error_gives_a_site_instead() {
        for ok in [
            "*.example.com",
            "*.example.com.br",
            "*.shop.example.com.br",
            "shop.example.com.br",
            "example.com.br",
            "*.example.co.uk",
            // A private-section suffix names many owners; one of them is a site.
            "*.alice.github.io",
            "alice.github.io",
            "*.xn--caf-dma.com.br",
            // An exception of the list is a site.
            "*.city.kawasaki.jp",
            "localhost",
            "wiki",
            "127.0.0.1",
            "[::1]",
            // A host named whole matches only itself, so a suffix that is a site (`carrd.co`
            // serves pages) is as good as any host. Only a wildcard widens.
            "com",
            "com.br",
            "co.uk",
            "github.io",
            "carrd.co",
            "s3.amazonaws.com",
            "xn--55qx5d.cn",
        ] {
            check_pattern(ok).unwrap_or_else(|e| panic!("{ok}: {e:#}"));
        }
        for (bad, example) in [
            ("*.com", "*.example.com"),
            ("*.com.br", "*.example.com.br"),
            ("*.co.uk", "*.example.co.uk"),
            ("*.org.uk", "*.example.org.uk"),
            ("*.github.io", "*.example.github.io"),
            ("*.blogspot.com", "*.example.blogspot.com"),
            ("*.herokuapp.com", "*.example.herokuapp.com"),
            ("*.carrd.co", "*.example.carrd.co"),
            // IDN suffixes arrive as punycode (`公司.cn`, `укр`).
            ("*.xn--55qx5d.cn", "*.example.xn--55qx5d.cn"),
            ("*.xn--j1amh", "*.example.xn--j1amh"),
            // A name the list doesn't know is still a whole top level.
            ("*.corp", "*.example.corp"),
            ("*.localhost", "*.example.localhost"),
        ] {
            let e = format!("{:#}", check_pattern(bad).unwrap_err());
            assert!(e.contains("is a public suffix"), "{bad}: {e}");
            assert!(e.contains(&format!("`{example}`")), "{bad}: {e}");
            check_pattern(example).unwrap();
        }
        // A wildcard just above suffixes: the list's wildcard rules (`*.ck`, `*.kawasaki.jp`,
        // `*.compute.amazonaws.com`) make every name under it a suffix.
        for bad in [
            "*.ck",
            "*.kawasaki.jp",
            "*.kobe.jp",
            "*.compute.amazonaws.com",
            "*.com.ck",
        ] {
            let e = format!("{:#}", check_pattern(bad).unwrap_err());
            assert!(e.contains("or has some under it"), "{bad}: {e}");
            // What it suggests passes: a host where the wildcard rule makes `example.<domain>` a suffix.
            let (_, rest) = e.split_once("as in `").unwrap();
            check_pattern(rest.split('`').next().unwrap()).unwrap();
        }
        // `amazonaws.com` has only explicit rules under it (`s3.amazonaws.com`): the `psl` crate
        // can't list them, so `*.amazonaws.com` passes here. The extension's list refuses it.
        check_pattern("*.amazonaws.com").unwrap();
        for bad in ["*", "*.", ".com.br", "*.*.com.br", "", "com.br."] {
            check_pattern(bad).unwrap_err();
        }
    }

    #[test]
    fn the_parent_domain_is_the_registrable_one_above_a_host() {
        for (host, parent) in [
            ("a.example.org", Some("example.org")),
            ("a.b.example.org", Some("example.org")),
            ("example.org", None),
            ("a.b.example.co.uk", Some("example.co.uk")),
            ("example.co.uk", None),
            ("co.uk", None),
            // A trailing dot names the same host: no parent where there is none without it.
            ("example.org.", None),
            ("co.uk.", None),
            ("a.example.org.", Some("example.org")),
            ("a.b.example.co.uk.", Some("example.co.uk")),
            ("a.alice.github.io", Some("alice.github.io")),
            ("x.github.io", None),
            ("a.b.blogspot.com", Some("b.blogspot.com")),
            // An explicit suffix rule is out of the `psl` crate's sight: today it is named.
            ("login.salesforce.com", Some("salesforce.com")),
            ("localhost", None),
            ("127.0.0.1", None),
            ("[::1]", None),
            ("", None),
        ] {
            assert_eq!(parent_domain(host).as_deref(), parent, "{host}");
        }
    }

    /// A source whose extension refuses the site until its `allowed_at`-th look (1-based; `None`
    /// never), counting the looks.
    struct Refusing {
        looks: std::sync::atomic::AtomicUsize,
        allowed_at: Option<usize>,
        /// The looks that asked for the browser to come forward, by number.
        in_front: std::sync::Mutex<Vec<usize>>,
    }

    #[derive(Debug)]
    struct Refused;

    impl std::fmt::Display for Refused {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("click Allow in the ssoxy extension.")
        }
    }

    impl std::error::Error for Refused {}

    impl CookieSource for Refusing {
        fn load(&self, _: &Url) -> Result<Found> {
            let look = 1 + self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.allowed_at {
                Some(at) if look >= at => Ok(Found {
                    warnings: Vec::new(),
                    profile: "the extension".into(),
                    cookies: Vec::new(),
                }),
                _ => Err(Refused.into()),
            }
        }

        fn load_in_front(&self, target: &Url) -> Result<Found> {
            let next = 1 + self.looks.load(std::sync::atomic::Ordering::SeqCst);
            self.in_front.lock().unwrap().push(next);
            self.load(target)
        }

        fn refused_until_allowed(&self, e: &anyhow::Error) -> bool {
            e.is::<Refused>()
        }
    }

    /// What `load_waiting` did against a source that allows the site at `allowed_at`: its result,
    /// how many looks it took, and how long, on the paused clock.
    async fn waited(allowed_at: Option<usize>, attended: bool) -> (Result<Found>, usize, Duration) {
        let source = Arc::new(Refusing {
            looks: 0.into(),
            allowed_at,
            in_front: Default::default(),
        });
        let dynamic: Arc<dyn CookieSource> = source.clone();
        let target = Url::parse("https://a.test/").unwrap();
        let start = tokio::time::Instant::now();
        let read = load_waiting(&dynamic, &target, attended).await;
        let looks = source.looks.load(std::sync::atomic::Ordering::SeqCst);
        (read, looks, start.elapsed())
    }

    /// Only the look that tells the user brings the browser forward (ADR 0103), and none when
    /// nobody can be asked.
    #[tokio::test(start_paused = true)]
    async fn only_the_first_look_of_a_wait_brings_the_browser_forward() {
        for (attended, want) in [(true, vec![1]), (false, vec![])] {
            let source = Arc::new(Refusing {
                looks: 0.into(),
                allowed_at: Some(3),
                in_front: Default::default(),
            });
            let dynamic: Arc<dyn CookieSource> = source.clone();
            let target = Url::parse("https://a.test/").unwrap();
            let _ = load_waiting(&dynamic, &target, attended).await;
            assert_eq!(*source.in_front.lock().unwrap(), want, "{attended}");
        }
    }

    /// The user allows the site 7 s in: the call looks at 0, 2, 4, 6 and 8 s, and goes on at 8 s.
    #[tokio::test(start_paused = true)]
    async fn an_attended_read_goes_on_the_moment_the_user_allows_the_site() {
        let (read, looks, took) = waited(Some(5), true).await;
        assert!(read.is_ok());
        assert_eq!((looks, took), (5, Duration::from_secs(8)));
    }

    /// Nobody allows it: the same five minutes as `ssoxy web`, the last look at the limit, then the
    /// refusal, which is still `site_not_allowed`'s cause.
    #[tokio::test(start_paused = true)]
    async fn an_attended_read_ends_with_the_refusal_after_five_minutes() {
        let (read, looks, took) = waited(None, true).await;
        let e = read.err().expect("it ends refused");
        assert!(e.is::<Refused>(), "{e:#}");
        assert!(format!("{e:#}").contains("within 5 minutes"), "{e:#}");
        assert_eq!((looks, took), (151, ANSWER_WITHIN));
    }

    /// `ssoxy mcp` gives the `ssoxy request` it starts only the time its own call has left.
    #[tokio::test(start_paused = true)]
    async fn a_read_with_less_time_ends_in_it_and_says_how_long() {
        let dynamic: Arc<dyn CookieSource> = Arc::new(Refusing {
            looks: 0.into(),
            allowed_at: None,
            in_front: Default::default(),
        });
        let target = Url::parse("https://a.test/").unwrap();
        let start = tokio::time::Instant::now();
        let read = load_within(&dynamic, &target, true, CALL_WITHIN).await;
        let e = read.err().expect("it ends refused");
        assert!(format!("{e:#}").contains("within 45 seconds"), "{e:#}");
        assert_eq!(start.elapsed(), CALL_WITHIN);
    }

    /// A URL's host may hold what a shell runs: it never goes into a command the user may paste.
    #[test]
    fn the_suggested_command_holds_no_host_a_shell_would_read() {
        for host in ["app.example", "a_b-1.test", "[::1]"] {
            assert_eq!(add_command(host), format!("ssoxy allow add {host}"));
        }
        for url in [
            "https://x.test;calc/",
            "https://$(calc).test/",
            "https://a&calc.test/",
            "https://a`calc`.test/",
            "https://a'b.test/",
        ] {
            let host = Url::parse(url).unwrap().host_str().unwrap().to_owned();
            assert_eq!(add_command(&host), "ssoxy allow add <host>", "{host}");
            let file = "config.jsonc".into();
            let said = NotAllowed { host, file }.to_string();
            assert!(said.contains("`ssoxy allow add <host>`"), "{said}");
        }
    }

    #[test]
    fn a_wait_is_said_in_minutes_or_seconds() {
        for (d, said) in [
            (ANSWER_WITHIN, "5 minutes"),
            (ANSWER_WITHIN - Duration::from_millis(3), "5 minutes"),
            (CALL_WITHIN, "45 seconds"),
            (Duration::from_secs(90), "90 seconds"),
        ] {
            assert_eq!(how_long(d), said);
        }
    }

    /// With nobody to ask (an agent through pipes, `--ask never`, CI) it fails at once, as before.
    #[tokio::test(start_paused = true)]
    async fn an_unattended_read_fails_at_once() {
        let (read, looks, took) = waited(Some(5), false).await;
        assert!(read.err().is_some_and(|e| e.is::<Refused>()));
        assert_eq!((looks, took), (1, Duration::ZERO));
    }

    /// Only a refusal that waits for the user's click is waited for.
    #[tokio::test(start_paused = true)]
    async fn another_failure_is_not_waited_for() {
        struct Broken;
        impl CookieSource for Broken {
            fn load(&self, _: &Url) -> Result<Found> {
                anyhow::bail!("the browser has no cookies")
            }
        }
        let source: Arc<dyn CookieSource> = Arc::new(Broken);
        let target = Url::parse("https://a.test/").unwrap();
        let start = tokio::time::Instant::now();
        assert!(load_waiting(&source, &target, true).await.is_err());
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    /// The notice reads well with what the extension really says (`background.js`), and with the
    /// shorter words of a fake.
    #[test]
    fn the_notice_follows_the_extensions_own_words() {
        let real = "the ssoxy extension is not allowed to read cookies for a.test. Click the ssoxy \
                    extension icon and click \"Allow a.test\" under \"Requested by ssoxy\", or open \
                    https://a.test in the browser, click the icon and click \"Allow a.test\".";
        assert_eq!(
            allow_notice(&anyhow::anyhow!(real), ANSWER_WITHIN),
            format!(
                "{real} ssoxy goes on by itself once you have allowed it, for up to 5 minutes. \
                 Only you can allow a site: ssoxy never does."
            )
        );
        let short = allow_notice(&anyhow::anyhow!("click Allow a.test"), ANSWER_WITHIN);
        assert!(
            short.starts_with("click Allow a.test. ssoxy goes on"),
            "{short}"
        );
    }

    #[test]
    fn a_config_with_a_public_suffix_does_not_load_its_allow_list() {
        let config = |allow: &[&str]| {
            let mut config = Config::default();
            config.allow = allow.iter().map(|p| p.to_string()).collect();
            config
        };
        // `*` is its own, documented case (ADR 0040).
        Allow::of(&config(&["*", "*.example.com.br"])).unwrap();
        let e = Allow::of(&config(&["*.example.com.br", "*.com.br"])).unwrap_err();
        assert!(format!("{e:#}").starts_with("allow: \"*.com.br\" is a public suffix"));
        // A suffix named whole is a host like another.
        Allow::of(&config(&["com.br", "carrd.co"])).unwrap();
    }

    #[test]
    fn a_host_is_listed_only_by_its_own_name() {
        let allow = |patterns: &[&str]| {
            let mut config = Config::default();
            config.allow = patterns.iter().map(|p| p.to_string()).collect();
            Allow::of(&config).unwrap()
        };
        let a = allow(&["home.example.org", "*.example.com"]);
        assert!(a.lists("home.example.org") && a.lists("HOME.example.org"));
        // Covered by a wildcard or by `*` is allowed, and not listed.
        assert!(a.allows("api.example.com") && !a.lists("api.example.com"));
        assert!(allow(&["*"]).allows("a.example.org") && !allow(&["*"]).lists("a.example.org"));
    }
}
