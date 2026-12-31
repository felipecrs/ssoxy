//! `ssoxy setup` and `uninstall`. `setup` checks the whole chain from the browser to the sites the
//! user lets ssoxy read, and says in plain words what is missing; with `--browser` it first
//! registers the native messaging host and adds the extension. The check
//! reads what the extension's host says about itself and asks the extension nothing about a site's
//! cookies but whether it may read them: it prints no cookie, name or value.
use crate::install::{
    Changes, HostArgs, HostBrowser, Installed, Os, Registration, SetupArgs, UninstallArgs,
    extension_written, register, registered, stranded_without, tell, unregister,
};
use crate::store::Store;
use anyhow::Result;
use clap::ValueEnum;
use serde::Serialize;
use ssoxy_core::browser::default_user_data_dir;
use ssoxy_core::output;
use std::fmt::Write as _;
use url::Url;

/// How `ssoxy web` uses the extension, when it does: what the config names for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebUse {
    /// The browser the extension runs in, if the config names one: it needs the host and a
    /// connected extension, whatever the sites do.
    pub browser: Option<HostBrowser>,
    /// The browser ssoxy starts to load the pages (`web.render`), with the session read through
    /// the extension. None: the browser the extension runs in loads them.
    pub render: Option<ssoxy_core::config::BrowserKind>,
}

/// What `setup` answers (`data`).
#[derive(Serialize, schemars::JsonSchema)]
pub struct Setup {
    /// What registering the host did, with `--browser`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registered: Option<Installed>,
    /// With `--dry-run`, each file or registry value `setup` would write, and none was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub would: Vec<String>,
    /// What the check found missing, in the order to fix it, each as a sentence. Empty when the
    /// extension is connected and may read every site of the config file.
    pub missing: Vec<String>,
    /// What to do once nothing is missing, each as a sentence: the first site to allow, or the
    /// first command to try. Empty when there is nothing to suggest, and while something is missing.
    pub next: Vec<String>,
    /// The check, as a person reads it on stdout.
    pub report: String,
}

/// A native messaging host manifest `setup` wrote that a browser reads, as a screen shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostManifest {
    /// Registered for every user of the machine, not only this one.
    pub system: bool,
    pub path: std::path::PathBuf,
    /// The program the browser starts as the host, if the manifest can be read.
    pub program: Option<std::path::PathBuf>,
    /// Whether that program is there.
    pub program_exists: bool,
    /// The other browsers that read this same manifest file.
    pub shared_with: Vec<HostBrowser>,
    /// Why this browser's manifest is in Chrome's folder, when it is.
    pub note: Option<&'static str>,
    /// The browser whose `setup` wrote it, when that isn't this one, which only reads it too.
    pub by: Option<HostBrowser>,
}

/// What `setup` can see of one browser, without asking any process: for the dashboard, which shows
/// it beside what [`connected`](crate::connected) says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserStatus {
    pub browser: HostBrowser,
    /// The browser is installed here: it has a user data folder.
    pub present: bool,
    pub manifests: Vec<HostManifest>,
    /// How it has the extension, as far as can be seen from outside: `the Chrome Web Store`,
    /// `unpacked (written by setup)` or none.
    pub copy: Option<String>,
    /// The other installed browsers that would lose the host with `uninstall` of this one: they
    /// read its registration.
    pub stranded_by_uninstall: Vec<HostBrowser>,
}

/// [`BrowserStatus`] of each browser the extension runs in.
pub fn browsers() -> Vec<BrowserStatus> {
    let registrations = registered();
    HostBrowser::value_variants()
        .iter()
        .map(|&browser| BrowserStatus {
            browser,
            present: default_user_data_dir(browser.kind()).is_some_and(|d| d.is_dir()),
            manifests: browser
                .reads(&registrations, Os::current())
                .into_iter()
                .filter_map(|r| {
                    Some(HostManifest {
                        system: r.system,
                        path: r.browser.manifest_path(r.system).ok()?,
                        program_exists: r.host.as_ref().is_some_and(|p| p.exists()),
                        program: r.host.clone(),
                        shared_with: browser.sharing(r.system),
                        note: browser.reads_chromes(Os::current(), r.system),
                        by: Some(r.browser).filter(|&by| by != browser),
                    })
                })
                .collect(),
            stranded_by_uninstall: stranded_without(&registrations, browser, false),
            copy: match browser.store_copy() {
                Some(store) => Some(store.name().to_owned()),
                None if extension_written() => Some("unpacked (written by setup)".to_owned()),
                None => None,
            },
        })
        .collect()
}

/// What to tell when this process runs inside a packaged (Microsoft Store) app: what `setup` writes
/// and its check reads are not the browser's.
fn packaged_app() -> Vec<String> {
    ssoxy_core::packaged::warning("the native messaging host and the extension")
}

/// `ssoxy setup`: with `--browser`, registers the host (or lists what it would write), then checks
/// the setup against `sites`, the config file's that use the extension, by name and URL. `wanted`
/// is whether the config file uses the extension at all (or has nothing yet): when it doesn't, a
/// missing host or extension is no problem. `web` is `Some` when `ssoxy web` uses the extension,
/// for the session or for the pages, as the config says. Exits 0 when everything works, and 1 when something
/// is missing; the messages about registering go to stderr, the check to stdout.
pub fn setup(
    args: SetupArgs,
    sites: &[(String, Url)],
    wanted: bool,
    web: Option<WebUse>,
) -> Result<u8> {
    let mut data = Setup {
        registered: None,
        would: Vec::new(),
        missing: Vec::new(),
        next: Vec::new(),
        report: String::new(),
    };
    if let Some(browser) = args.browser {
        let changes = Changes {
            dry_run: args.dry_run,
        };
        let host = HostArgs {
            browser,
            system: args.system,
        };
        let mut notes = Vec::new();
        let registered = register(host, args.unpacked, changes, &mut notes);
        // What it said before it failed is still for the person.
        tell(&notes);
        let mut installed = registered?;
        installed.messages = notes;
        data.registered = Some(installed);
        if args.dry_run {
            data.would = output::take_would();
            let text = format!(
                "{}\n\nNothing was changed: --dry-run lists what setup would write.",
                data.would.join("\n")
            );
            let warnings = packaged_app();
            output::emit(
                args.json,
                true,
                &serde_json::to_value(&data)?,
                &warnings,
                &text,
            );
            return Ok(0);
        }
    }
    let registering = args.browser.is_some();
    let (text, missing, next) = report(&gather(sites, wanted, web), registering);
    // Registering is what was asked for, and it worked: what is left is for the user to do. A bare
    // `setup` is the check, which fails while something is missing.
    let code = u8::from(!registering && !missing.is_empty());
    let shown = match registering {
        true => format!("Checking the setup:\n\n{}", text.trim_end()),
        false => text.trim_end().to_owned(),
    };
    data.report = text;
    data.missing = missing;
    data.next = next;
    output::emit(
        args.json,
        code == 0,
        &serde_json::to_value(&data)?,
        &packaged_app(),
        &shown,
    );
    Ok(code)
}

/// `ssoxy uninstall`: removes the registration, or lists what it would remove.
pub fn uninstall(args: UninstallArgs) -> Result<u8> {
    let changes = Changes {
        dry_run: args.dry_run,
    };
    let host = HostArgs {
        browser: args.browser,
        system: args.system,
    };
    let mut notes = Vec::new();
    let removed = unregister(host, changes, &mut notes);
    tell(&notes);
    let mut data = removed?;
    data.messages = notes;
    data.would = output::take_would();
    let text = match args.dry_run {
        true => format!(
            "{}\n\nNothing was changed: --dry-run lists what uninstall would remove.",
            data.would.join("\n")
        ),
        false => String::new(),
    };
    let warnings = packaged_app();
    output::emit(
        args.json,
        true,
        &serde_json::to_value(&data)?,
        &warnings,
        &text,
    );
    Ok(0)
}

/// How a browser has the extension, as far as ssoxy can see from outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Copy {
    /// Added from a store.
    Store(Store),
    /// Written by `setup --unpacked` for the user to load.
    Unpacked,
    /// Neither.
    None,
}

/// What ssoxy found out about one browser.
#[derive(Clone, Debug)]
pub(crate) struct BrowserFacts {
    pub browser: HostBrowser,
    /// Whether the browser is installed here: it has a user data folder.
    pub present: bool,
    /// Its host manifests: the user's and the machine's.
    pub registrations: Vec<Registration>,
    /// The version of its extension that is connected now, if one is: `Some(None)` for one too old
    /// to say.
    pub connected: Option<Option<String>>,
    /// Whether that extension speaks ssoxy's protocol: one that doesn't is too old (or too new).
    pub speaks: bool,
    pub copy: Copy,
}

/// Whether the extension may read one of the user's sites, in the browsers it is connected in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Allowed {
    /// The site's host is not in `allow` in the config file, so ssoxy would not use the session
    /// there whatever the extension says: the extension is not asked.
    NotInAllow(String),
    /// Allowed in this browser, which sent this many cookies for it.
    Yes(HostBrowser, usize),
    /// Not allowed in any browser it is connected in.
    No(Vec<HostBrowser>),
    /// Asking failed for another reason.
    Unknown(String),
}

pub(crate) struct Facts {
    /// Whether the user's sites use the extension: a host or extension that isn't there is
    /// missing only then.
    pub wanted: bool,
    /// `Some` when `ssoxy web` uses the extension, with the browser the config file names for it:
    /// that browser needs the host and a connected extension, whatever the sites do.
    pub web: Option<WebUse>,
    pub browsers: Vec<BrowserFacts>,
    /// The sites of the config file, by name, with whether the extension may read each.
    pub sites: Vec<(String, Allowed)>,
    /// Whether the config file has sites at all, which the extension could not answer for.
    pub unchecked: Vec<String>,
    /// How many hosts `allow` in the config file names, or why the file can't be read.
    pub allow: Result<usize, String>,
    /// Whether the log has a `web` command or an MCP tool call: the user has used `ssoxy web`.
    pub web_used: bool,
}

/// Asks what there is to ask: the registrations on disk, each host, and the extension about each
/// site. Blocking.
fn gather(sites: &[(String, Url)], wanted: bool, web: Option<WebUse>) -> Facts {
    let up = crate::connected();
    let registrations = registered();
    let browsers = HostBrowser::value_variants()
        .iter()
        .map(|&browser| BrowserFacts {
            browser,
            present: default_user_data_dir(browser.kind()).is_some_and(|d| d.is_dir()),
            registrations: browser.reads(&registrations, Os::current()),
            connected: up
                .iter()
                .find(|c| c.browser == Some(browser))
                .map(|c| c.version.clone()),
            speaks: up
                .iter()
                .find(|c| c.browser == Some(browser))
                .is_some_and(|c| c.protocol == Some(crate::PROTOCOL)),
            copy: match browser.store_copy() {
                Some(store) => Copy::Store(store),
                None if extension_written() => Copy::Unpacked,
                None => Copy::None,
            },
        })
        .collect::<Vec<_>>();
    let connected: Vec<HostBrowser> = browsers
        .iter()
        .filter(|b| b.connected.is_some())
        .map(|b| b.browser)
        .collect();
    let mut checked = Vec::new();
    let mut unchecked = Vec::new();
    // `allow` first: the extension is asked about a site's cookies only once ssoxy may use them.
    let listed = ssoxy_core::settings::Paths::get()
        .map_err(|e| format!("{e:#}"))
        .and_then(|paths| allow_list(&paths.config));
    let allow = listed
        .as_ref()
        .map(ssoxy_core::allow::Allow::count)
        .map_err(String::clone);
    for (name, url) in sites {
        let name = name.clone();
        match &listed {
            Err(e) => checked.push((name, Allowed::Unknown(e.clone()))),
            Ok(list) if list.check(url).is_err() => {
                let host = url.host_str().unwrap_or_default().to_owned();
                checked.push((name, Allowed::NotInAllow(host)));
            }
            Ok(_) if connected.is_empty() => unchecked.push(name),
            Ok(_) => checked.push((name, allowed(url, &connected))),
        }
    }
    crate::use_browser(None);
    Facts {
        wanted,
        web,
        browsers,
        sites: checked,
        unchecked,
        allow,
        web_used: web_used(),
    }
}

/// The allow list of the config file at `path`, or why there is none, for `missing` and the report,
/// which the dashboard draws too: a file that doesn't load is said by line and column, never with
/// the value the parser quotes, which may be a command's token.
fn allow_list(path: &std::path::Path) -> Result<ssoxy_core::allow::Allow, String> {
    let config = ssoxy_core::settings::Config::load(path)
        .map_err(|e| ssoxy_core::settings::Config::unreadable(path, &e))?;
    // This error names the entry of `allow` that is no host; an address there may hold a password.
    ssoxy_core::allow::Allow::of(&config)
        .map_err(|e| ssoxy_core::log::redact_urls(&format!("{e:#}")))
}

/// Whether the local log says the user ran `ssoxy web`, or an MCP host called its tools.
fn web_used() -> bool {
    let Ok(paths) = ssoxy_core::settings::Paths::get() else {
        return false;
    };
    let filter = ssoxy_core::log::view::Filter {
        events: vec!["web".into(), "tool".into()],
        limit: 1,
        ..Default::default()
    };
    ssoxy_core::log::view::read(&ssoxy_core::log::path(&paths), &filter).entries_total > 0
}

/// Whether the extension in any of `connected` may read `url`.
fn allowed(url: &Url, connected: &[HostBrowser]) -> Allowed {
    let mut refused = Vec::new();
    for &browser in connected {
        crate::use_browser(Some(browser));
        match crate::may_read(url, crate::Tell::Popup) {
            Ok(Some(cookies)) => return Allowed::Yes(browser, cookies),
            Ok(None) => refused.push(browser),
            Err(e) => return Allowed::Unknown(format!("{e:#}")),
        }
    }
    Allowed::No(refused)
}

/// The report, what is missing and what to do next, each as a sentence the user can act on. Missing
/// nothing means the extension is connected in a browser, and may read every site of the config
/// file; `next` is only for then.
pub(crate) fn report(facts: &Facts, registering: bool) -> (String, Vec<String>, Vec<String>) {
    let mut out = String::new();
    let mut missing = Vec::new();
    // The browser `ssoxy web` uses the extension in, when the config file names one for it.
    let web_browser = facts.web.and_then(|w| w.browser);
    if let Some(web) = facts.web {
        let in_ = web.browser.map_or(
            "whichever browser has the extension connected".to_owned(),
            |b| b.kind().name().to_owned(),
        );
        // With `render`, the extension only supplies the session: ssoxy's own browser loads.
        let _ = match web.render {
            None => writeln!(
                out,
                "`ssoxy web` loads pages through the extension, in {in_}.\n"
            ),
            Some(render) => writeln!(
                out,
                "`ssoxy web` reads your session through the extension, in {in_}, and loads pages \
                 in {}, which ssoxy starts without a window.\n",
                render.name()
            ),
        };
    }
    for b in &facts.browsers {
        let registered = !b.registrations.is_empty();
        // Only another browser's `setup` registered it: it isn't one set up for ssoxy, unless
        // `ssoxy web` is to use it.
        let borrowed = registered && b.registrations.iter().all(|r| r.browser != b.browser);
        let set_up = registered && (!borrowed || web_browser == Some(b.browser));
        if !(set_up || b.present || b.connected.is_some()) {
            continue;
        }
        let (name, id) = (b.browser.kind().name(), b.browser.name());
        let _ = writeln!(out, "{name}");
        match b
            .registrations
            .iter()
            .find(|r| !r.system)
            .or(b.registrations.first())
        {
            Some(r) => {
                let whose = if r.system { " for every user" } else { "" };
                let by = match r.browser == b.browser {
                    true => String::new(),
                    false => format!(" by {}'s setup", r.browser.kind().name()),
                };
                // What is wrong with a borrowed one is missing for its writer, not for each reader.
                match &r.host {
                    Some(host) if host.exists() => {
                        let _ = writeln!(
                            out,
                            "  native messaging host: registered{by}{whose}, starts {}",
                            host.display()
                        );
                    }
                    Some(host) => {
                        let _ = writeln!(
                            out,
                            "  native messaging host: registered{by}{whose}, but {} is gone",
                            host.display()
                        );
                        if set_up {
                            missing.push(format!(
                                "{name}: the registered host {} no longer exists: run `ssoxy setup \
                                 --browser {id}` again",
                                host.display()
                            ));
                        }
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "  native messaging host: registered{by}{whose}, but its manifest can't be read"
                        );
                        if set_up {
                            missing.push(format!(
                                "{name}: the host's manifest is unreadable: run `ssoxy setup --browser {id}` again"
                            ));
                        }
                    }
                }
            }
            None => {
                let _ = writeln!(
                    out,
                    "  native messaging host: not registered: `ssoxy setup --browser {id}` does it"
                );
            }
        }
        match (&b.connected, &b.copy) {
            (Some(Some(version)), _) if !b.speaks => {
                let _ = writeln!(
                    out,
                    "  extension: connected, version {version}, which doesn't speak ssoxy's \
                     protocol {}: update it, or restart the browser if ssoxy was just updated",
                    crate::PROTOCOL
                );
                missing.push(format!(
                    "{name}: update the ssoxy extension, or restart the browser if ssoxy was \
                     just updated"
                ));
            }
            (Some(Some(version)), _) => match crate::protocol::update_to(Some(version)) {
                None => {
                    let _ = writeln!(out, "  extension: connected, version {version}");
                }
                // A note, not something missing: the connection works, and a store's review keeps
                // the update from its users for days after the release that raised the minimum.
                Some(min) => {
                    let _ = writeln!(
                        out,
                        "  extension: connected, version {version}, older than the {min} that \
                         this ssoxy needs: update it (a copy from a store updates by itself)"
                    );
                }
            },
            (Some(None), _) => {
                let _ = writeln!(
                    out,
                    "  extension: connected, but too old to say its version: update it"
                );
                missing.push(format!("{name}: update the ssoxy extension"));
            }
            (None, copy) => {
                let how = match copy {
                    Copy::Store(store) => format!(
                        "added from {}, but not connected: start {name}, and check that the \
                         extension is on at {}",
                        store.name(),
                        b.browser.extensions_page()
                    ),
                    Copy::Unpacked => format!(
                        "written for you to load unpacked, but not connected: load it at {}, \
                         or start {name}",
                        b.browser.extensions_page()
                    ),
                    // The host line of a borrowed one doesn't say how.
                    Copy::None if borrowed => {
                        format!("not added: `ssoxy setup --browser {id}` does it")
                    }
                    Copy::None => "not added".to_owned(),
                };
                let _ = writeln!(out, "  extension: {how}");
                // Only a browser set up for ssoxy is missing something; one that isn't is just there.
                if set_up {
                    missing.push(format!("{name}: the extension is {how}"));
                }
            }
        }
        out.push('\n');
    }
    let any = facts.browsers.iter().any(|b| b.connected.is_some());
    if facts.browsers.iter().all(|b| b.registrations.is_empty()) && !any {
        if facts.wanted {
            let _ = writeln!(
                out,
                "No browser has the ssoxy native messaging host: `ssoxy setup --browser chrome` \
                 registers it and adds the extension (or edge, brave, brave-origin, chromium). To read a \
                 browser's cookie store instead, pass `--method cookies --browser <name>`; \
                 Firefox works only that way.\n"
            );
        }
        let which = web_browser.map_or(
            "<chrome|edge|brave|brave-origin|chromium>",
            HostBrowser::name,
        );
        missing.push(format!(
            "register the host: `ssoxy setup --browser {which}`"
        ));
    } else if let Some(b) = web_browser.filter(|want| {
        let facts = facts.browsers.iter().find(|b| b.browser == *want);
        facts.is_some_and(|b| b.registrations.is_empty())
    }) {
        // Another browser has the host, but `ssoxy web` is set to use this one.
        missing.push(format!(
            "{}: `ssoxy web` uses the extension in {0}, which has no host: `ssoxy setup \
             --browser {}`",
            b.kind().name(),
            b.name()
        ));
    } else if !any && missing.is_empty() {
        missing.push("start a browser that has the ssoxy extension".into());
    }
    // Everything above is about the extension: with no site that uses it, none of it is missing.
    if !facts.wanted {
        if !missing.is_empty() {
            let _ = writeln!(
                out,
                "None of your sites, and not `ssoxy web`, uses the extension method, so ssoxy \
                 doesn't need the host or the extension here.\n"
            );
        }
        missing.clear();
    }
    if !facts.sites.is_empty() || !facts.unchecked.is_empty() {
        let _ = writeln!(out, "Sites in your config file");
        for name in &facts.unchecked {
            let _ = writeln!(out, "  {name}: can't tell until the extension is connected");
        }
        for (name, allowed) in &facts.sites {
            match allowed {
                Allowed::NotInAllow(host) => {
                    let _ = writeln!(out, "  {name}: not in `allow`");
                    missing.push(format!(
                        "{name}: ssoxy uses your session only for a host in `allow`: run `{}`",
                        ssoxy_core::allow::add_command(host)
                    ));
                }
                Allowed::Yes(b, n) => {
                    let _ = writeln!(
                        out,
                        "  {name}: allowed in {} ({n} cookie{})",
                        b.kind().name(),
                        if *n == 1 { "" } else { "s" }
                    );
                }
                Allowed::No(browsers) => {
                    let in_ = browsers
                        .iter()
                        .map(|b| b.kind().name())
                        .collect::<Vec<_>>()
                        .join(" or ");
                    let _ = writeln!(out, "  {name}: not allowed in {in_}");
                    missing.push(format!(
                        "{name}: open the site in {in_}, click the ssoxy icon in the toolbar \
                         (under the puzzle piece) and allow it"
                    ));
                }
                Allowed::Unknown(e) => {
                    let _ = writeln!(out, "  {name}: couldn't tell: {e}");
                    missing.push(format!("{name}: couldn't tell whether it is allowed: {e}"));
                }
            }
        }
        out.push('\n');
    }
    if let Err(e) = &facts.allow {
        missing.push(format!(
            "the config file can't be read: {e}: fix it, then run `ssoxy setup` again"
        ));
    }
    let mut next = Vec::new();
    if missing.is_empty() {
        let _ = writeln!(out, "Everything works.");
        let first = "Walk-through: https://ssoxy.felipecrs.com/getting-started/first-run/";
        match facts.allow {
            Ok(0) => next.push(format!(
                "Allow your first site: sign in to it in your browser, click the ssoxy icon in the \
                 toolbar and allow it (the extension method), then run `ssoxy allow add <host>`. \
                 `run`, `mcp`, `request` and `cookies` refuse every host until one is in `allow`. \
                 {first}"
            )),
            Ok(_) if facts.sites.is_empty() && facts.unchecked.is_empty() => next.push(format!(
                "Try a site you allowed: `ssoxy run https://<host> -- <command>`. {first}"
            )),
            _ => {}
        }
        // Once the user has run it, the log says so and it is no next step.
        if let Some(web) = facts.web.filter(|_| !facts.web_used) {
            next.push(match web.render {
                None => "`ssoxy web fetch <url>` loads a page through the extension; the first \
                         time for a site, allow it in the extension's popup."
                    .into(),
                Some(_) => "`ssoxy web fetch <url>` loads a page with your session, read through \
                            the extension; the first time for a site, allow it in the extension's \
                            popup and run `ssoxy allow add <host>`."
                    .into(),
            });
        }
        if !next.is_empty() {
            let _ = writeln!(out, "\nNext:");
            for (i, n) in next.iter().enumerate() {
                let _ = writeln!(out, "  {}. {n}", i + 1);
            }
        }
    } else {
        let _ = writeln!(
            out,
            "{}",
            if registering {
                "Still to do:"
            } else {
                "Missing:"
            }
        );
        for (i, m) in missing.iter().enumerate() {
            let _ = writeln!(out, "  {}. {m}", i + 1);
        }
    }
    (out, missing, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_of(f: &Facts) -> (String, Vec<String>) {
        let (text, missing, _) = report(f, false);
        (text, missing)
    }

    /// What `setup` and `uninstall` print with `--json`, as the golden files say (ADR 0038).
    #[test]
    fn the_json_of_setup_and_uninstall_is_the_contract() {
        let json = ssoxy_core::output::Json { json: true };
        let golden = |name: &str, ok: bool, data: serde_json::Value| {
            let out = ssoxy_core::output::render(json, ok, &data, &[], "");
            ssoxy_core::testkit::golden(name, &out);
        };
        let report = "Chrome\n  native messaging host: registered\n";
        // A bare `setup` that finds something missing is `ok: false` with its data, exit code 1.
        let bare = Setup {
            registered: None,
            would: Vec::new(),
            missing: vec!["Allow the site in the extension's popup.".into()],
            next: Vec::new(),
            report: report.into(),
        };
        golden("setup", false, serde_json::to_value(bare).unwrap());
        // `setup --browser` registers, and exits 0 whatever is left for the user.
        let installed = Installed {
            browser: "chrome".into(),
            system: false,
            manifest: "/home/user/.config/google-chrome/NativeMessagingHosts/dev.ssoxy.json".into(),
            program: "/home/user/.local/bin/ssoxy".into(),
            extension_dir: Some("/home/user/.local/share/ssoxy/extension".into()),
            messages: vec!["Load the extension: chrome://extensions, Load unpacked.".into()],
        };
        let registering = Setup {
            registered: Some(installed),
            would: Vec::new(),
            missing: Vec::new(),
            next: vec!["Try a site you allowed: `ssoxy run https://<host> -- <command>`.".into()],
            report: report.into(),
        };
        golden(
            "setup_browser",
            true,
            serde_json::to_value(registering).unwrap(),
        );
        let removed = crate::install::Uninstalled {
            browser: "chrome".into(),
            system: false,
            messages: vec!["Remove the extension in chrome://extensions.".into()],
            would: Vec::new(),
        };
        golden("uninstall", true, serde_json::to_value(removed).unwrap());
    }

    use crate::{CHROME_WEB_STORE_ID, EXTENSION_ID};

    fn registration(browser: HostBrowser, host: Option<&str>) -> Registration {
        Registration {
            browser,
            system: false,
            host: host.map(Into::into),
            origins: vec![format!("chrome-extension://{EXTENSION_ID}/")],
        }
    }

    fn browser(b: HostBrowser) -> BrowserFacts {
        BrowserFacts {
            browser: b,
            present: true,
            registrations: Vec::new(),
            connected: None,
            speaks: true,
            copy: Copy::None,
        }
    }

    fn facts(browsers: Vec<BrowserFacts>, sites: Vec<(String, Allowed)>) -> Facts {
        Facts {
            wanted: true,
            web: None,
            browsers,
            sites,
            unchecked: Vec::new(),
            allow: Ok(1),
            web_used: false,
        }
    }

    #[test]
    fn a_fresh_machine_is_told_to_register_a_browser() {
        let (text, missing) = report_of(&facts(vec![browser(HostBrowser::Chrome)], vec![]));
        assert!(
            text.contains("not registered: `ssoxy setup --browser chrome` does it"),
            "{text}"
        );
        assert!(
            text.contains("No browser has the ssoxy native messaging host"),
            "{text}"
        );
        assert_eq!(missing.len(), 1);
        assert!(text.contains("Missing:\n  1. register the host"), "{text}");
    }

    /// Windows: Brave Origin reads the registry key Brave's `setup` wrote (ADR 0083), so it has the
    /// host, and is missing nothing for that.
    #[test]
    fn a_browser_reading_another_s_registry_key_has_its_host() {
        let exe = std::env::current_exe().unwrap();
        let all = [registration(HostBrowser::Brave, exe.to_str())];
        let reading = |b: HostBrowser| {
            let mut facts = browser(b);
            facts.registrations = b.reads(&all, Os::Windows);
            facts
        };
        let mut origin = reading(HostBrowser::BraveOrigin);
        origin.connected = Some(Some(crate::MIN_EXTENSION.into()));
        let mut f = facts(vec![reading(HostBrowser::Brave), origin.clone()], vec![]);
        f.web = Some(WebUse {
            browser: Some(HostBrowser::BraveOrigin),
            render: None,
        });
        let (text, missing) = report_of(&f);
        assert!(
            text.contains("Brave Origin\n  native messaging host: registered by Brave's setup, "),
            "{text}"
        );
        // Brave itself is set up and not connected: that is all there is to do.
        assert!(
            missing.len() == 1 && missing[0].starts_with("Brave: the extension is"),
            "{missing:?}"
        );
        // A browser that only reads another's key was not set up: nothing is missing for it.
        f.web = None;
        f.browsers = vec![reading(HostBrowser::Chromium)];
        f.browsers[0].connected = None;
        let (text, missing) = report_of(&f);
        assert!(
            text.contains("extension: not added: `ssoxy setup --browser chromium` does it"),
            "{text}"
        );
        assert!(
            !missing.iter().any(|m| m.starts_with("Chromium")),
            "{missing:?}"
        );
        // Unless `ssoxy web` is to use it.
        f.web = Some(WebUse {
            browser: Some(HostBrowser::Chromium),
            render: None,
        });
        let (_, missing) = report_of(&f);
        assert!(
            missing[0].starts_with("Chromium: the extension is not added"),
            "{missing:?}"
        );
        // Chrome reads only its own key, and Edge reads all of them.
        assert!(HostBrowser::Chrome.reads(&all, Os::Windows).is_empty());
        assert_eq!(HostBrowser::Edge.reads(&all, Os::Windows).len(), 1);
        // On macOS and Linux a shared folder is the same file: nothing is borrowed.
        assert!(HostBrowser::BraveOrigin.reads(&all, Os::Linux).is_empty());
    }

    #[test]
    fn everything_connected_and_allowed_works() {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.connected = Some(Some(crate::MIN_EXTENSION.into()));
        let sites = vec![("grafana".to_owned(), Allowed::Yes(HostBrowser::Chrome, 3))];
        let (text, missing) = report_of(&facts(vec![chrome, browser(HostBrowser::Edge)], sites));
        assert!(missing.is_empty(), "{missing:?}");
        assert!(
            text.contains(&format!(
                "extension: connected, version {}\n",
                crate::MIN_EXTENSION
            )),
            "{text}"
        );
        assert!(
            text.contains("grafana: allowed in Chrome (3 cookies)"),
            "{text}"
        );
        assert!(text.ends_with("Everything works.\n"), "{text}");
        // A browser that isn't set up is listed, and is not what is missing.
        assert!(
            text.contains("Edge\n  native messaging host: not registered"),
            "{text}"
        );
    }

    /// A Chrome that has the host and a connected extension, which `ready` facts are built on.
    fn connected_chrome() -> BrowserFacts {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.connected = Some(Some(crate::MIN_EXTENSION.into()));
        chrome
    }

    /// A store's review keeps the update from its users for days after the release that raised
    /// the minimum, so an old extension is a note beside the line that names it: what is missing,
    /// the exit code (which follows it) and what to do next stay as they were (ADR 0079).
    #[test]
    fn an_extension_older_than_ssoxy_needs_is_a_note_and_nothing_is_missing() {
        let min = crate::MIN_EXTENSION;
        let with = |version: &str| {
            let mut chrome = connected_chrome();
            chrome.connected = Some(Some(version.into()));
            report(&facts(vec![chrome], vec![]), false)
        };
        let (current, missing, next) = with(min);
        let (old, old_missing, old_next) = with("0.0.2");
        let note = format!(
            "  extension: connected, version 0.0.2, older than the {min} that this ssoxy needs: \
             update it (a copy from a store updates by itself)\n"
        );
        assert!(old.contains(&note), "{old}");
        assert_eq!(
            old.replace(&note, &format!("  extension: connected, version {min}\n")),
            current
        );
        assert!(old.contains("Everything works."), "{old}");
        assert!(!old.contains("Missing:"), "{old}");
        assert_eq!((old_missing, old_next), (missing, next));
        // A development build of the extension has no note at all.
        let (dev, ..) = with("0.0.1");
        assert!(
            dev.contains("extension: connected, version 0.0.1\n"),
            "{dev}"
        );
    }

    #[test]
    fn a_working_setup_with_nothing_allowed_says_what_to_do_first() {
        let mut f = facts(vec![connected_chrome()], vec![]);
        f.allow = Ok(0);
        let (text, missing, next) = report(&f, false);
        assert!(missing.is_empty(), "{missing:?}");
        assert!(
            text.contains("Everything works.\n\nNext:\n  1. Allow your first site"),
            "{text}"
        );
        assert_eq!(next.len(), 1, "{next:?}");
        assert!(next[0].contains("`ssoxy allow add <host>`"), "{next:?}");
        // With a host allowed and no site in the file yet, the next step is to try one.
        f.allow = Ok(2);
        let (_, _, next) = report(&f, false);
        assert!(next[0].starts_with("Try a site you allowed"), "{next:?}");
        // With `ssoxy web` on the extension, its command is a step too.
        f.web = Some(WebUse::default());
        let (_, _, next) = report(&f, false);
        assert!(
            next.last().unwrap().starts_with("`ssoxy web fetch <url>`"),
            "{next:?}"
        );
        // With `render`, ssoxy's own browser loads the pages, and the extension only has the
        // session: the report and the step don't say the extension loads them.
        f.web = Some(WebUse {
            browser: Some(HostBrowser::Chrome),
            render: Some(ssoxy_core::config::BrowserKind::Brave),
        });
        let (text, _, next) = report(&f, false);
        assert!(
            text.starts_with(
                "`ssoxy web` reads your session through the extension, in Chrome, and loads pages \
                 in Brave, which ssoxy starts without a window."
            ),
            "{text}"
        );
        assert!(
            !text.contains("loads pages through the extension"),
            "{text}"
        );
        let step = next.last().unwrap();
        assert!(
            step.starts_with("`ssoxy web fetch <url>` loads a page with your session"),
            "{next:?}"
        );
        assert!(
            !step.contains("loads a page through the extension"),
            "{next:?}"
        );
        // Not once the log says it ran: a healthy setup of a user of `web` has nothing next.
        f.web_used = true;
        f.sites = vec![("grafana".to_owned(), Allowed::Yes(HostBrowser::Chrome, 3))];
        let (text, missing, next) = report(&f, false);
        assert!(
            missing.is_empty() && next.is_empty(),
            "{missing:?} {next:?}"
        );
        assert!(!text.contains("Next:"), "{text}");
    }

    /// `missing` and the report show this, in a terminal and in the dashboard. The parser quotes
    /// the value it refused, which may be a token, and an entry of `allow` may hold a password.
    #[test]
    fn why_the_allow_list_cannot_be_read_holds_no_secret() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("setup.jsonc");
        for (config, says) in [
            (
                r#"{"sites": {"a": {"url": "https://a.test", "command": "tool --token hunter2"}}}"#,
                "on line 1 column",
            ),
            (r#"{"allow": ["https://me:hunter2@a.test"]}"#, "allow: "),
        ] {
            std::fs::write(&file, config).unwrap();
            let why = allow_list(&file).unwrap_err();
            assert!(why.contains(says) && !why.contains("hunter2"), "{why}");
        }
    }

    #[test]
    fn nothing_is_next_while_something_is_missing_or_a_site_is_already_checked() {
        let mut f = facts(vec![browser(HostBrowser::Chrome)], vec![]);
        f.allow = Ok(0);
        let (text, missing, next) = report(&f, false);
        assert!(
            !missing.is_empty() && next.is_empty(),
            "{missing:?} {next:?}"
        );
        assert!(!text.contains("Next:"), "{text}");
        // A site of the config file that is allowed and read is the first run, done.
        let sites = vec![("grafana".to_owned(), Allowed::Yes(HostBrowser::Chrome, 3))];
        let (_, missing, next) = report(&facts(vec![connected_chrome()], sites), false);
        assert!(
            missing.is_empty() && next.is_empty(),
            "{missing:?} {next:?}"
        );
    }

    #[test]
    fn a_config_file_that_cannot_be_read_is_missing_even_when_the_extension_works() {
        let mut f = facts(vec![connected_chrome()], vec![]);
        f.allow = Err("expected `,` at line 3".into());
        let (text, missing, next) = report(&f, false);
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(
            missing[0].starts_with("the config file can't be read: expected"),
            "{missing:?}"
        );
        assert!(next.is_empty() && text.contains("Missing:"), "{text}");
    }

    #[test]
    fn an_extension_that_does_not_speak_the_protocol_is_missing_an_update() {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.connected = Some(Some("0.4.0".into()));
        chrome.speaks = false;
        let (text, missing) = report_of(&facts(vec![chrome], vec![]));
        assert!(
            text.contains("connected, version 0.4.0, which doesn't speak ssoxy's protocol"),
            "{text}"
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(
            missing[0].contains("update the ssoxy extension"),
            "{missing:?}"
        );
    }

    #[test]
    fn a_registered_browser_that_is_not_connected_says_what_to_do() {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.copy = Copy::Store(Store::ChromeWebStore);
        let (text, missing) = report_of(&facts(vec![chrome.clone()], vec![]));
        assert!(
            text.contains("added from the Chrome Web Store, but not connected: start Chrome"),
            "{text}"
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        chrome.copy = Copy::Unpacked;
        let (text, _) = report_of(&facts(vec![chrome.clone()], vec![]));
        assert!(text.contains("written for you to load unpacked"), "{text}");
        let gone = registration(HostBrowser::Chrome, Some("/no/such/ssoxy"));
        chrome.registrations = vec![gone];
        let (text, missing) = report_of(&facts(vec![chrome], vec![]));
        assert!(text.contains("but /no/such/ssoxy is gone"), "{text}");
        assert!(
            missing[0].contains("run `ssoxy setup --browser chrome` again"),
            "{missing:?}"
        );
    }

    #[test]
    fn a_site_the_extension_may_not_read_says_how_to_allow_it() {
        let exe = std::env::current_exe().unwrap();
        let mut brave = browser(HostBrowser::Brave);
        brave.registrations = vec![registration(HostBrowser::Brave, exe.to_str())];
        brave.connected = Some(Some(crate::MIN_EXTENSION.into()));
        let sites = vec![
            (
                "atlassian".to_owned(),
                Allowed::No(vec![HostBrowser::Brave]),
            ),
            ("odd".to_owned(), Allowed::Unknown("boom".into())),
        ];
        let (text, missing) = report_of(&facts(vec![brave], sites));
        assert!(text.contains("atlassian: not allowed in Brave"), "{text}");
        assert!(
            missing[0].contains("open the site in Brave, click the ssoxy icon"),
            "{missing:?}"
        );
        assert!(missing[1].starts_with("odd: couldn't tell"), "{missing:?}");
    }

    #[test]
    fn a_site_outside_allow_is_missing_whatever_the_extension_says() {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.connected = Some(Some(crate::MIN_EXTENSION.into()));
        let sites = vec![("app".to_owned(), Allowed::NotInAllow("app.example".into()))];
        let (text, missing) = report_of(&facts(vec![chrome], sites));
        assert!(text.contains("app: not in `allow`"), "{text}");
        assert!(
            missing
                .iter()
                .any(|m| m.contains("ssoxy allow add app.example")),
            "{missing:?}"
        );
        assert!(!text.contains("Everything works"), "{text}");
    }

    /// A config whose sites read the cookie store or capture on screen never asks the extension:
    /// no host and no extension is a fine setup, and `setup` can say everything works.
    #[test]
    fn no_site_uses_the_extension_so_a_missing_host_is_no_problem() {
        let mut f = facts(vec![browser(HostBrowser::Chrome)], vec![]);
        f.wanted = false;
        let (text, missing) = report_of(&f);
        assert!(missing.is_empty(), "{missing:?}");
        assert!(
            text.contains("None of your sites, and not `ssoxy web`, uses the extension method"),
            "{text}"
        );
        assert!(
            !text.contains("No browser has the ssoxy native messaging host"),
            "{text}"
        );
        assert!(text.contains("Everything works.\n"), "{text}");
        // The same machine is missing a host for a config that does use the extension.
        let (_, missing) = report_of(&facts(vec![browser(HostBrowser::Chrome)], vec![]));
        assert_eq!(missing.len(), 1);
    }

    /// `ssoxy web` on the extension makes the host and the extension wanted even when every site
    /// reads the cookie store, and in the browser the config names for it: a host that another
    /// browser has is no help.
    #[test]
    fn web_on_the_extension_wants_the_host_in_the_browser_it_names() {
        let exe = std::env::current_exe().unwrap();
        let mut chrome = browser(HostBrowser::Chrome);
        chrome.registrations = vec![registration(HostBrowser::Chrome, exe.to_str())];
        chrome.connected = Some(Some(crate::MIN_EXTENSION.into()));
        let brave = browser(HostBrowser::Brave);
        let mut f = facts(vec![chrome.clone(), brave.clone()], vec![]);
        // No site uses the extension, and no `web` either: nothing is missing.
        f.wanted = false;
        let (text, missing) = report_of(&f);
        assert!(missing.is_empty(), "{missing:?}");
        assert!(!text.contains("`ssoxy web` loads pages"), "{text}");
        // `web` on the extension in Brave, which has no host.
        f.wanted = true;
        f.web = Some(WebUse {
            browser: Some(HostBrowser::Brave),
            render: None,
        });
        let (text, missing) = report_of(&f);
        assert!(
            text.starts_with("`ssoxy web` loads pages through the extension, in Brave."),
            "{text}"
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(
            missing[0].contains("`ssoxy web` uses the extension in Brave, which has no host")
                && missing[0].contains("`ssoxy setup --browser brave`"),
            "{missing:?}"
        );
        // With the host in Brave, and its extension connected, everything works.
        let mut ready = brave;
        ready.registrations = vec![registration(HostBrowser::Brave, exe.to_str())];
        ready.connected = Some(Some(crate::MIN_EXTENSION.into()));
        f.browsers = vec![chrome, ready];
        let (text, missing) = report_of(&f);
        assert!(missing.is_empty(), "{missing:?}");
        assert!(text.contains("Everything works.\n"), "{text}");
        // No browser has a host: the command to run names the browser `web` uses.
        f.browsers = vec![browser(HostBrowser::Chrome), browser(HostBrowser::Brave)];
        let (_, missing) = report_of(&f);
        assert_eq!(
            missing,
            ["register the host: `ssoxy setup --browser brave`"]
        );
        // `web` names no browser: whichever has the extension connected will do.
        f.web = Some(WebUse::default());
        let (text, _) = report_of(&f);
        assert!(
            text.contains("in whichever browser has the extension connected"),
            "{text}"
        );
    }

    #[test]
    fn sites_wait_for_a_connected_extension() {
        let mut f = facts(vec![browser(HostBrowser::Chrome)], vec![]);
        f.unchecked = vec!["grafana".into()];
        let (text, _) = report_of(&f);
        assert!(
            text.contains("grafana: can't tell until the extension is connected"),
            "{text}"
        );
        assert!(CHROME_WEB_STORE_ID.len() == 32);
    }
}
