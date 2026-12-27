//! `ssoxy web catalog check`: what each site's test case found on the real web, how a run reads as text,
//! JSON and an issue, the file of results the docs publish, and the docs' catalog page
//! (docs/adr/0034-site-checks.md).
use crate::failure::{Code, Failure, Reason};
use crate::sites::{BUILT_IN, Kind, Site, Sites};
use crate::tools::StartedBy;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// How one site's case went, from what the page said and what ssoxy could tell of it. `works`
/// and `broken` say something about the site's definition; the rest say why nothing could be
/// learned, and who can change that.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The page loaded and the answer is as good as the case asks.
    Works,
    /// The page loaded or failed in a way the definition has to answer for: no results, fields
    /// missing, a page that never showed its data.
    Broken,
    /// The site wants the user signed in (or its cookie-consent page answered), in their browser.
    SignIn,
    /// The user hasn't allowed the site: in the ssoxy extension's popup, or, where ssoxy's own
    /// browser loads the pages, in ssoxy's `allow` list. The site's `why` says which.
    Allow,
    /// A captcha, a rate limit or an HTTP refusal: the site wouldn't show its page.
    Blocked,
    /// ssoxy couldn't reach the browser that loads the pages.
    Unreachable,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Works => "works",
            Status::Broken => "broken",
            Status::SignIn => "sign_in",
            Status::Allow => "allow",
            Status::Blocked => "blocked",
            Status::Unreachable => "unreachable",
        }
    }

    /// What the user can do, when it is theirs to do.
    fn fix(self) -> Option<&'static str> {
        match self {
            Status::SignIn => Some("sign in to the site (or answer its page) in your browser"),
            // Which part is missing differs by site: each one's `why` says it (`Run::todo`).
            Status::Allow => None,
            Status::Blocked => Some("open the site in your browser, answer what it asks, wait"),
            Status::Unreachable => Some(
                "start the browser that runs the ssoxy extension, check your connection, or try again later",
            ),
            Status::Works | Status::Broken => None,
        }
    }
}

/// One site's case, run.
#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Checked {
    pub site: String,
    pub name: String,
    pub kind: Kind,
    pub host: Option<String>,
    /// The sample query.
    pub query: String,
    pub status: Status,
    /// What `broken` or the failure was: `no_results`, `no_match`, `missing_fields`,
    /// `missing_page_fields`, or the code any ssoxy tool gives that failure (`unfinished`,
    /// `needs_user`, `http_status`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// With `needs_user`, what the user has to do: `captcha`, `sign_in`, `consent` or
    /// `subscription`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// A fixed sentence for the cause. Nothing the page or the failure said goes into the output,
    /// which people paste into issues and CI logs: a failure's own message quotes the page's
    /// address, and a sign-in page's can carry a token.
    pub why: String,
    /// The HTTP status, when the failure had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// The results the page listed, when ssoxy read one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub results: Option<usize>,
    /// How many of them have every field the case names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete: Option<usize>,
    /// The fewest the case asks for, and the fields.
    pub min: usize,
    pub fields: Vec<String>,
    /// For each field, how many results lack it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub missing: BTreeMap<String, usize>,
    /// A site of the user's own sites folder, which a built-in one may have replaced: its result
    /// is not the built-in site's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    pub took_ms: u64,
}

impl Checked {
    /// A result for `site`'s case, before anything is known: `broken`, until set.
    pub fn new(site: &Site) -> Option<Checked> {
        let case = site.test.as_ref()?;
        Some(Checked {
            site: site.id.clone(),
            name: site.name.clone(),
            kind: site.kind?,
            host: site.host(),
            query: case.query.clone(),
            status: Status::Broken,
            code: None,
            reason: None,
            why: String::new(),
            http_status: None,
            results: None,
            complete: None,
            min: case.min,
            fields: case.fields.clone(),
            missing: BTreeMap::new(),
            custom: site.source.is_some(),
            took_ms: 0,
        })
    }

    /// `failure`, which stopped the page from being read, as a status and a sentence.
    pub fn failed(mut self, failure: &Failure) -> Checked {
        let (status, why) = match failure.code {
            Code::NeedsUser => match failure.reason {
                Some(Reason::Captcha) => {
                    (Status::Blocked, "the site showed a captcha or bot check")
                }
                Some(Reason::Consent) => {
                    (Status::SignIn, "the site asked for cookie consent first")
                }
                Some(Reason::Subscription) => (
                    Status::SignIn,
                    "the site shows this page only to its paying subscribers",
                ),
                Some(Reason::SignIn) | None => (
                    Status::SignIn,
                    "the site sent the browser to a sign-in page",
                ),
            },
            Code::RateLimited => (Status::Blocked, "the site asked ssoxy to slow down"),
            // A refusal is the site turning ssoxy away; any other status (a moved search path is a
            // 404 or 410) is the site's page not being where the definition expects it.
            Code::HttpStatus => match failure.status {
                Some(403 | 429) => (Status::Blocked, "the site refused the request"),
                Some(401) => (Status::SignIn, "the site wants a sign-in (HTTP 401)"),
                // The site's server failing says nothing of its definition.
                Some(500..=599) => (
                    Status::Unreachable,
                    "the site's server failed (an HTTP 5xx), so no page came",
                ),
                _ => (
                    Status::Broken,
                    "the site answered with an HTTP error, not its results page",
                ),
            },
            // Its `why` is the step to take, said below from the host.
            Code::SiteNotAllowed => (Status::Allow, ""),
            Code::ExtensionNotConnected => (
                Status::Unreachable,
                "ssoxy could not reach the ssoxy extension in the browser that loads the pages",
            ),
            Code::ExtensionRequired => (
                Status::Unreachable,
                "the config has ssoxy's own browser load pages, and the site needs your own \
                 browser through the extension",
            ),
            // The page loaded and showed no text. It may be a bot check ssoxy doesn't know or a
            // page that builds itself with script, and a check can't tell which; either way it
            // gave no results, so it counts as broken, and the report form asks what the user
            // saw.
            Code::EmptyPage => (
                Status::Broken,
                "the page loaded and showed no text: its script may not have finished, or the \
                 site showed a bot check ssoxy does not know",
            ),
            Code::Unfinished => (
                Status::Broken,
                "the page did not show what the definition waits for, or came without the data \
                 its results are read from",
            ),
            Code::Unsupported => (
                Status::Broken,
                "the page holds more script than ssoxy reads looking for its results",
            ),
            // A page that never loaded (no network, a name that doesn't resolve, a refused
            // connection, a timeout) comes back from the browser as a plain error, which is this
            // code: it says nothing of the definition either.
            // The browser's tab or extension, not the site: nothing about the definition either.
            Code::TimedOut => (
                Status::Unreachable,
                "the browser did not answer in time when asked to read the page",
            ),
            Code::Other => (
                Status::Unreachable,
                "the page did not load: the network, the browser or the site's server failed",
            ),
            _ => (Status::Broken, "the page could not be read"),
        };
        self.status = status;
        self.why = match failure.code {
            Code::SiteNotAllowed => self.allow_step(failure),
            _ => why.to_owned(),
        };
        self.http_status = failure.status;
        self.code = Some(failure.code.as_str().to_owned());
        self.reason = failure.reason;
        self
    }

    /// What the user allows, and where, for a site that isn't allowed: a fixed sentence from the
    /// failure's host alone, like every `why`. Who started the browser decides where, as the list
    /// is not read when the user's own loads the pages: the extension's popup, or ssoxy's `allow`
    /// list where ssoxy's own does (`cookies` and `capture`, and `extension` with `render`).
    fn allow_step(&self, failure: &Failure) -> String {
        let host = failure.host.as_deref().or(self.host.as_deref());
        let host = host.unwrap_or("the site");
        // The refusal was for the site `host` sent the browser on to, and the extension can't
        // name it: allowing `host` itself changes nothing (ADR 0049).
        if failure.hop {
            return format!(
                "allow the site {host} sends the browser on to, in the ssoxy extension's popup"
            );
        }
        match failure.via.as_ref().map(|via| via.started_by) {
            Some(StartedBy::User) => format!("allow {host} in the ssoxy extension's popup"),
            Some(StartedBy::Ssoxy) => format!("run `{}`", ssoxy_core::allow::add_command(host)),
            None => format!(
                "allow {host} in the ssoxy extension's popup, or run `{}`",
                ssoxy_core::allow::add_command(host)
            ),
        }
    }

    /// The line a terminal shows: status, site, what happened.
    pub fn line(&self) -> String {
        let what = match (self.status, self.results, self.complete) {
            (Status::Works, Some(r), Some(c)) => {
                format!("{r} results, {c} with {}", self.fields.join(", "))
            }
            _ => self.why.clone(),
        };
        let took = self.took_ms as f64 / 1000.0;
        format!(
            "{:<11} {:<14} {what} ({took:.1} s)",
            self.status.as_str(),
            self.site
        )
    }
}

/// Where and with what a run went: what a report says of the machine.
#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Env {
    pub ssoxy: &'static str,
    /// `extension`, `cookies` or `capture`: where the session comes from.
    pub method: String,
    /// Who started the browser that loaded the pages: `user`'s, through the extension, or
    /// `ssoxy`'s own, which `render` makes `extension` use too.
    pub started_by: StartedBy,
    /// The browser that loaded the pages, when ssoxy knows which.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    pub os: &'static str,
}

impl Env {
    pub fn here(method: &str, browser: Option<String>, started_by: StartedBy) -> Env {
        Env {
            ssoxy: env!("CARGO_PKG_VERSION"),
            method: method.to_owned(),
            started_by,
            browser,
            os: std::env::consts::OS,
        }
    }
}

/// Every site checked in one run.
#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Run {
    #[serde(flatten)]
    pub env: Env,
    /// The day of the run, `yyyy-mm-dd`, in UTC.
    pub checked: String,
    pub sites: Vec<Checked>,
    /// How many sites ended in each status.
    pub counts: BTreeMap<Status, usize>,
}

/// Today in UTC, `yyyy-mm-dd`.
pub fn today() -> jiff::civil::Date {
    (jiff::tz::Offset::UTC.to_datetime(jiff::Timestamp::now())).date()
}

impl Run {
    pub fn new(env: Env, sites: Vec<Checked>) -> Run {
        let mut counts = BTreeMap::new();
        for s in &sites {
            *counts.entry(s.status).or_default() += 1;
        }
        Run {
            env,
            checked: today().to_string(),
            sites,
            counts,
        }
    }

    /// 0 when every site works; 1 when one is broken; 3 when none is broken but some could not
    /// be checked (they need the user: see their status). Not 2, which is a mistyped command's.
    pub fn exit_code(&self) -> u8 {
        let has = |s| self.counts.contains_key(&s);
        match (
            has(Status::Broken),
            self.counts.keys().all(|s| *s == Status::Works),
        ) {
            (true, _) => 1,
            (false, true) => 0,
            (false, false) => 3,
        }
    }

    /// The summary line after the sites' own.
    pub fn summary(&self) -> String {
        let counts: Vec<_> = (self.counts.iter())
            .map(|(s, n)| format!("{n} {}", s.as_str()))
            .collect();
        format!("{} sites: {}", self.sites.len(), counts.join(", "))
    }

    /// What the user can do about each site that needs them, one line per kind of status.
    pub fn todo(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for status in [
            Status::SignIn,
            Status::Allow,
            Status::Blocked,
            Status::Unreachable,
        ] {
            // What to allow differs by site: each says it in its own line.
            if status == Status::Allow {
                for s in self.sites.iter().filter(|s| s.status == status) {
                    lines.push(format!("{}: {}, then check it again.", s.site, s.why));
                }
            }
            let ids: Vec<_> = (self.sites.iter())
                .filter(|s| s.status == status)
                .map(|s| s.site.as_str())
                .collect();
            if let (false, Some(fix)) = (ids.is_empty(), status.fix()) {
                lines.push(format!("{}: {fix}, then check it again.", ids.join(", ")));
            }
        }
        lines
    }

    /// What `--report` prints for `id` and how it exits: the report and 0 when the site is
    /// broken. Else nothing on stdout, the reason on stderr and a non-zero code (3: the site
    /// needs the user, 4: it works), so `check --report > report.md && gh issue create
    /// --body-file report.md` never files an empty issue.
    pub fn reported(&self, id: &str) -> Result<Reported> {
        let Some(c) = self.sites.iter().find(|s| s.site == id) else {
            bail!("`{id}` was not checked");
        };
        if c.status == Status::Broken {
            return Ok(Reported {
                stdout: self.report(id)?,
                stderr: String::new(),
                code: 0,
            });
        }
        Ok(Reported {
            stdout: String::new(),
            stderr: format!(
                "{id} is {}: nothing to report. {}",
                c.status.as_str(),
                c.why
            ),
            code: if c.status == Status::Works { 4 } else { 3 },
        })
    }

    /// The body of a GitHub issue for the broken site `id`, in the sections of the "Broken site"
    /// issue form (`.github/ISSUE_TEMPLATE/broken-site.yml`). It holds the site, the sample
    /// query, what came back as counts and field names, the versions: nothing the page or the
    /// user's session held, no address and no account (docs/adr/0034-site-checks.md).
    pub fn report(&self, id: &str) -> Result<String> {
        let Some(c) = self.sites.iter().find(|s| s.site == id) else {
            bail!("`{id}` was not checked");
        };
        if c.status != Status::Broken {
            bail!(
                "`{id}` is {}: a report is for a site that is broken",
                c.status.as_str()
            );
        }
        let mut came = format!("Broken: {}.", c.why);
        if let Some(code) = &c.code {
            came += &format!(" Code: `{code}`");
            if let Some(s) = c.http_status {
                came += &format!(" (HTTP {s})");
            }
            came += ".";
        }
        if let (Some(r), Some(n)) = (c.results, c.complete) {
            let fields: Vec<_> = c.fields.iter().map(|f| format!("`{f}`")).collect();
            came += &format!(
                "\n\nThe page listed {r} results, {n} with every field ({}); the case asks for \
                 at least {}.",
                fields.join(", "),
                c.min
            );
        }
        let host = c.host.as_deref().unwrap_or("?");
        let browser = self.env.browser.as_deref();
        let browser = match (self.env.started_by, browser) {
            (StartedBy::User, Some(b)) => format!("{b}, through the ssoxy extension"),
            (StartedBy::User, None) => "The browser that runs the ssoxy extension".to_owned(),
            (StartedBy::Ssoxy, Some(b)) => format!("{b}, started by ssoxy on a profile of its own"),
            (StartedBy::Ssoxy, None) => {
                "The browser ssoxy started on a profile of its own".to_owned()
            }
        };
        let sections = [
            (
                REPORT_HEADINGS[0],
                format!("`{}` ({}, {host})", c.site, c.name),
            ),
            (
                REPORT_HEADINGS[1],
                match c.query.is_empty() {
                    true => "none: the site takes no query".to_owned(),
                    false => c.query.clone(),
                },
            ),
            (REPORT_HEADINGS[2], came),
            (
                REPORT_HEADINGS[3],
                format!(
                    "{} ({} method, {})",
                    self.env.ssoxy, self.env.method, self.env.os
                ),
            ),
            (
                REPORT_HEADINGS[4],
                format!("{browser}. Add its version, from its About page."),
            ),
        ];
        let body: Vec<_> = sections
            .iter()
            .map(|(h, t)| format!("### {h}\n\n{t}"))
            .collect();
        Ok(body.join("\n\n") + "\n")
    }
}

/// What `--report` prints and how it exits: see [`Run::reported`].
#[derive(Debug, PartialEq, Eq)]
pub struct Reported {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

/// The sections of a report, in the order of the issue form's fields' labels.
pub const REPORT_HEADINGS: [&str; 5] = ["Site", "Query", "What came back", "ssoxy", "Browser"];

/// The results the docs publish: for each site, how its case last went. Only `works` and `broken`
/// of a built-in site are kept: the rest, and a site of the user's own, say nothing of the
/// built-in definition, and leave the last entry as it was.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Results(pub BTreeMap<String, Last>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Last {
    pub status: Status,
    /// `yyyy-mm-dd`.
    pub checked: String,
    pub ssoxy: String,
}

impl Results {
    /// The file at `path`, or no results when there is none.
    pub fn read(path: &Path) -> Result<Results> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is not a file of check results", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Results::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// `run`'s `works` and `broken` sites over what the file had.
    pub fn record(&mut self, run: &Run) {
        for c in &run.sites {
            // A file of the user's that replaced a built-in site says nothing of the built-in one.
            if !c.custom && matches!(c.status, Status::Works | Status::Broken) {
                self.0.insert(
                    c.site.clone(),
                    Last {
                        status: c.status,
                        checked: run.checked.clone(),
                        ssoxy: run.env.ssoxy.to_owned(),
                    },
                );
            }
        }
    }

    /// Writes the file: sorted by site, two-space JSON.
    pub fn write(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)? + "\n";
        // A temporary file beside it, then a rename: a run that dies halfway leaves the old file.
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        std::fs::write(&tmp, json).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }
}

/// The file of the built-in sites' last results, from the repository's root: what the docs'
/// catalog page is made from and `ssoxy web catalog check --write-status` writes.
pub const STATUS_FILE: &str = "crates/webtools/catalog/status.json";

/// The docs' catalog page: every built-in site, from its file, with its last results.
pub fn catalog(results: &Results) -> Result<String> {
    let mut files: Vec<(&str, Sites)> = Vec::new();
    for (file, text) in BUILT_IN {
        files.push((file, Sites::parse(text).with_context(|| file.to_string())?));
    }
    let mut page = String::from(
        "---\ntitle: Site catalog\ndescription: \"The sites ssoxy web ships with, what each is for, \
         and whether it still works.\"\nsidebar:\n  order: 7\n---\n\n\
         <!-- Generated from crates/webtools/catalog by `SSOXY_WRITE_CATALOG=1 cargo test -p \
         ssoxy-webtools catalog`: edit the site files, and crates/webtools/catalog/status.json \
         with `ssoxy web catalog check --write-status`, not this page. -->\n\n\
         These are the sites `ssoxy web` knows without any file of yours. Each has a test case \
         in its file, which [`ssoxy web catalog check`](/web/check/) runs against the real site \
         through your own browser. A site marked broken is one whose last check found its page \
         changed: [file it](https://github.com/felipecrs/ssoxy/issues/new?template=broken-site.yml), \
         or fix its file and send a pull request. [Add a site](/web/sites/) of your own \
         the same way.\n",
    );
    let kinds = [
        (
            Kind::Search,
            "Search engines",
            "`search`, `ssoxy web search`",
        ),
        (
            Kind::Shop,
            "Stores",
            "`search_products`, `ssoxy web products`",
        ),
        (
            Kind::Stay,
            "Places to stay",
            "`search_stays`, `ssoxy web stays`",
        ),
        (
            Kind::Flight,
            "Flights",
            "`search_flights`, `ssoxy web flights`",
        ),
        (
            Kind::Promo,
            "Points promotions",
            "`search_promos`, `ssoxy web promos`",
        ),
        (
            Kind::Cashback,
            "Cashback",
            "`search_cashback`, `ssoxy web cashback`",
        ),
        (
            Kind::Site,
            "Other sites",
            "`search_website`, `ssoxy web website`",
        ),
    ];
    for (kind, heading, tools) in kinds {
        let rows: Vec<_> = files
            .iter()
            .flat_map(|(file, sites)| sites.of(kind).map(move |s| (*file, s)))
            .collect();
        if rows.is_empty() {
            continue;
        }
        page += &format!(
            "\n## {heading}\n\nTools: {tools}.\n\n\
             | Site | Host | By default | Needs sign-in | Status | Last checked |\n\
             |------|------|------------|---------------|--------|--------------|\n"
        );
        for (file, s) in rows {
            let (status, checked) = match results.0.get(&s.id) {
                Some(l) => (l.status.as_str(), l.checked.as_str()),
                None => ("not checked yet", "-"),
            };
            let yes = |b| if b { "yes" } else { "no" };
            page += &format!(
                "| [{}](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/{file}.jsonc) (`{}`) | {} | {} | {} | {status} | {checked} |\n",
                s.name,
                s.id,
                s.host().unwrap_or_default(),
                yes(s.default),
                yes(s.sign_in),
            );
        }
    }
    let rows: Vec<_> = files
        .iter()
        .flat_map(|(file, sites)| sites.iter().map(move |s| (*file, s)))
        .filter(|(_, s)| s.kind.is_none() && !s.actions.is_empty())
        .collect();
    if !rows.is_empty() {
        page += "\n## Actions only\n\nSites with [actions](/web/actions/) and nothing to \
                 search, so `ssoxy web catalog check` does not run them.\n\n\
                 | Site | Actions |\n|------|---------|\n";
        for (file, s) in rows {
            let actions: Vec<_> = s.actions.keys().map(|a| format!("`{a}`")).collect();
            page += &format!(
                "| [{}](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/{file}.jsonc) (`{}`) | {} |\n",
                s.name,
                s.id,
                actions.join(", "),
            );
        }
    }
    let tools: Vec<_> = files
        .iter()
        .flat_map(|(file, sites)| sites.iter().map(move |s| (*file, s)))
        .filter(|(_, s)| !s.tools.is_empty())
        .collect();
    if !tools.is_empty() {
        page += "\n## API tools\n\nServices with no MCP server an agent can use, whose web app \
                 has an API of its own. Each is [unofficial](/web/api-tools/): it can stop working \
                 whenever the service changes, and `ssoxy web catalog check` does not run it. \
                 `ssoxy mcp` serves the tools of a service once you have allowed its hosts.\n\n\
                 | Service | Tools | You set | Official route |\n\
                 |---------|-------|---------|----------------|\n";
        for (file, s) in tools {
            let names: Vec<_> = s.tools.keys().map(|t| format!("`{}_{t}`", s.id)).collect();
            let settings: Vec<_> = s.settings.keys().map(|n| format!("`{n}`")).collect();
            let official = match &s.official {
                Some(o) => format!("[{}]({})", o.note, o.url),
                None => "none known".to_owned(),
            };
            page += &format!(
                "| [{}](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/{file}.jsonc) (`{}`) | {} | {} | {official} |\n",
                s.name,
                s.id,
                names.join(", "),
                if settings.is_empty() {
                    "nothing".to_owned()
                } else {
                    settings.join(", ")
                },
            );
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(id: &str, status: Status) -> Checked {
        Checked {
            site: id.into(),
            name: id.to_uppercase(),
            kind: Kind::Shop,
            host: Some(format!("www.{id}.test")),
            query: "air fryer".into(),
            status,
            code: None,
            reason: None,
            why: "the page loaded and listed no results; at least 3 expected".into(),
            http_status: None,
            results: Some(0),
            complete: Some(0),
            min: 3,
            fields: vec!["title".into(), "url".into(), "price".into()],
            missing: BTreeMap::new(),
            custom: false,
            took_ms: 1234,
        }
    }

    fn run(sites: Vec<Checked>) -> Run {
        Run::new(
            Env::here("extension", Some("brave".into()), StartedBy::User),
            sites,
        )
    }

    /// What `web catalog check --json` prints, as the golden file says (ADR 0038): `ok` is the exit code
    /// 0, and `data` is the run.
    #[test]
    fn the_json_of_a_run_is_the_contract() {
        let mut broken = checked("kabum", Status::Broken);
        broken.code = Some("no_results".into());
        let mut needs = checked("shopee", Status::SignIn);
        needs.code = Some("needs_user".into());
        needs.reason = Some(Reason::SignIn);
        needs.why = "the site sent the browser to a sign-in page".into();
        let mut run = run(vec![checked("bing", Status::Works), broken, needs]);
        run.env.ssoxy = "0.0.0";
        run.env.os = "linux";
        run.checked = "2026-12-09".into();
        let json = ssoxy_core::output::Json { json: true };
        let data = serde_json::to_value(&run).unwrap();
        let ok = run.exit_code() == 0;
        let out = ssoxy_core::output::render(json, ok, &data, &[], "");
        ssoxy_core::testkit::golden("web_catalog_check", &out);
        assert!(!ok);
    }

    #[test]
    fn the_exit_code_says_who_has_to_act() {
        let code = |s: &[Status]| {
            let sites = s
                .iter()
                .enumerate()
                .map(|(i, s)| checked(&format!("s{i}"), *s));
            run(sites.collect()).exit_code()
        };
        assert_eq!(code(&[Status::Works, Status::Works]), 0);
        assert_eq!(code(&[]), 0);
        // Broken is the maintainers' to fix, and outranks what needs the user.
        assert_eq!(code(&[Status::Works, Status::Broken, Status::SignIn]), 1);
        assert_eq!(code(&[Status::Works, Status::Allow]), 3);
        assert_eq!(code(&[Status::Blocked]), 3);
    }

    #[test]
    fn a_report_names_the_site_and_nothing_of_the_session() {
        let mut c = checked("kabum", Status::Broken);
        c.code = Some("no_results".into());
        let report = run(vec![c]).report("kabum").unwrap();
        for (heading, shown) in REPORT_HEADINGS.iter().zip(report.split("### ").skip(1)) {
            assert!(shown.starts_with(heading), "{heading}: {shown}");
        }
        assert!(
            report.contains("`kabum` (KABUM, www.kabum.test)"),
            "{report}"
        );
        assert!(report.contains("air fryer"), "{report}");
        assert!(report.contains("0 results, 0 with every field"), "{report}");
        assert!(report.contains(&format!("{} (extension method", env!("CARGO_PKG_VERSION"))));
        assert!(
            report.contains("brave, through the ssoxy extension. Add its version"),
            "{report}"
        );
        // Under the other methods ssoxy's own browser loads the pages.
        let own = Run::new(
            Env::here("cookies", Some("chrome".into()), StartedBy::Ssoxy),
            vec![checked("kabum", Status::Broken)],
        );
        let report = own.report("kabum").unwrap();
        assert!(
            report.contains("chrome, started by ssoxy on a profile of its own. Add its version"),
            "{report}"
        );
        assert!(report.contains("(cookies method"), "{report}");
        // `extension` with `render` reads the session through the extension, and ssoxy's own
        // browser loads the pages: the report says whose it was, as the method stays `extension`.
        let render = Run::new(
            Env::here("extension", Some("brave".into()), StartedBy::Ssoxy),
            vec![checked("kabum", Status::Broken)],
        );
        let report = render.report("kabum").unwrap();
        assert!(
            report.contains("brave, started by ssoxy on a profile of its own. Add its version"),
            "{report}"
        );
        assert!(!report.contains("through the ssoxy extension"), "{report}");
        assert!(report.contains("(extension method"), "{report}");
        // A site that works, or needs the user, has nothing to report; one never checked, neither.
        let r = run(vec![
            checked("a", Status::Works),
            checked("b", Status::SignIn),
        ]);
        assert!(r.report("a").unwrap_err().to_string().contains("is works"));
        assert!(
            r.report("b")
                .unwrap_err()
                .to_string()
                .contains("is sign_in")
        );
        assert!(
            r.report("c")
                .unwrap_err()
                .to_string()
                .contains("was not checked")
        );
    }

    #[test]
    fn the_results_file_is_kept_sorted_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status.json");
        // No file yet: no results, as for the first run.
        assert_eq!(Results::read(&path).unwrap(), Results::default());
        let mut results = Results::default();
        results.record(&run(vec![
            checked("b", Status::Works),
            checked("a", Status::Broken),
        ]));
        results.write(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.find("\"a\"").unwrap() < text.find("\"b\"").unwrap(),
            "{text}"
        );
        assert!(
            text.ends_with(
                "}
"
            ),
            "{text}"
        );
        assert_eq!(Results::read(&path).unwrap(), results);
        std::fs::write(&path, "{\"a\": 1}").unwrap();
        assert!(
            Results::read(&path)
                .unwrap_err()
                .to_string()
                .contains("not a file of check results")
        );
    }

    #[test]
    fn the_json_of_a_run_keeps_its_shape() {
        let mut c = checked("kabum", Status::Broken);
        c.code = Some("no_results".into());
        let json = serde_json::to_value(run(vec![c, checked("bing", Status::Works)])).unwrap();
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(
            keys(&json),
            [
                "browser",
                "checked",
                "counts",
                "method",
                "os",
                "sites",
                "ssoxy",
                "started_by"
            ]
        );
        assert_eq!(
            keys(&json["sites"][0]),
            [
                "code", "complete", "fields", "host", "kind", "min", "name", "query", "results",
                "site", "status", "took_ms", "why"
            ]
        );
        assert_eq!(json["sites"][0]["status"], "broken");
        assert_eq!(json["sites"][0]["kind"], "shop");
        assert_eq!(
            json["counts"],
            serde_json::json!({ "works": 1, "broken": 1 })
        );
    }

    #[test]
    fn what_a_failure_quotes_never_reaches_the_output() {
        let quoted = "https://www.kabum.test/login?token=SECRET&user=ana@example.org";
        let failure = |code| {
            Failure::new(code, format!("the page ({quoted}) failed"))
                .user(format!("sign in at {quoted}"))
        };
        for code in [
            Code::NeedsUser,
            Code::Unfinished,
            Code::Other,
            Code::HttpStatus,
            Code::SiteNotAllowed,
        ] {
            let got = checked("kabum", Status::Broken).failed(&failure(code));
            let run = run(vec![got.clone()]);
            let mut out = vec![serde_json::to_string_pretty(&run).unwrap(), got.line()];
            out.extend(run.report("kabum"));
            for text in out {
                assert!(
                    !text.contains("SECRET")
                        && !text.contains("ana@")
                        && !text.contains("kabum.test/login"),
                    "{code:?}: {text}"
                );
            }
        }
    }

    /// A site that isn't allowed says what to allow and where, as a fixed sentence from the host:
    /// the extension's popup under the extension method, ssoxy's `allow` list under the others.
    /// Nothing the failure said reaches it, and the to-do line repeats it, short and once.
    #[test]
    fn a_site_that_is_not_allowed_says_what_to_allow_and_where() {
        let quoted = "https://one.test/login?token=SECRET";
        let site = |id: &str, loaded: Option<(&str, StartedBy)>| {
            let mut failure = Failure::new(Code::SiteNotAllowed, quoted).host(format!("{id}.test"));
            failure.user = Some(format!("sign in at {quoted}"));
            failure.via = loaded.map(|(method, started_by)| {
                Box::new(crate::tools::Loaded {
                    method: method.into(),
                    started_by,
                    browser: None,
                    ..Default::default()
                })
            });
            checked(id, Status::Broken).failed(&failure)
        };
        let extension = site("one", Some(("extension", StartedBy::User)));
        let cookies = site("two", Some(("cookies", StartedBy::Ssoxy)));
        let capture = site("three", Some(("capture", StartedBy::Ssoxy)));
        let unsaid = site("four", None);
        // `render` under the extension: the method stays, and ssoxy's own browser loads the page,
        // so the click in the extension's popup is not what lets it in.
        let render = site("six", Some(("extension", StartedBy::Ssoxy)));
        for got in [&extension, &cookies, &capture, &unsaid, &render] {
            assert_eq!(
                (got.status, got.code.as_deref()),
                (Status::Allow, Some("site_not_allowed"))
            );
            assert!(!got.why.contains("SECRET") && !got.why.contains("sign in"));
        }
        assert_eq!(
            extension.why,
            "allow one.test in the ssoxy extension's popup"
        );
        assert_eq!(cookies.why, "run `ssoxy allow add two.test`");
        assert_eq!(capture.why, "run `ssoxy allow add three.test`");
        assert_eq!(render.why, "run `ssoxy allow add six.test`");
        // With no method it names both, and with no host it falls back to the site's own.
        assert!(
            unsaid
                .why
                .contains("popup, or run `ssoxy allow add four.test`")
        );
        let mut hostless = Failure::new(Code::SiteNotAllowed, "x");
        hostless.via = Some(Box::new(crate::tools::Loaded {
            method: "cookies".into(),
            started_by: StartedBy::Ssoxy,
            browser: None,
            ..Default::default()
        }));
        let got = checked("five", Status::Broken).failed(&hostless);
        assert_eq!(got.why, "run `ssoxy allow add www.five.test`");
        // Each site's line in what is left to do is that sentence, once.
        let todo = run(vec![extension, cookies]).todo();
        assert_eq!(
            todo,
            [
                "one: allow one.test in the ssoxy extension's popup, then check it again.",
                "two: run `ssoxy allow add two.test`, then check it again.",
            ]
        );
    }

    /// A refusal for a site the start page sent the browser on to is not for the start host, which
    /// is allowed already: the sentence says to allow the site it ends on, with no host to name.
    #[test]
    fn a_refused_hop_says_to_allow_the_site_it_ends_on() {
        let failure = Failure::new(Code::SiteNotAllowed, "x")
            .host("one.test")
            .hop();
        let got = checked("one", Status::Broken).failed(&failure);
        assert_eq!(got.status, Status::Allow);
        assert_eq!(
            got.why,
            "allow the site one.test sends the browser on to, in the ssoxy extension's popup"
        );
        assert_eq!(
            run(vec![got]).todo(),
            [
                "one: allow the site one.test sends the browser on to, in the ssoxy extension's popup, then check it again."
            ]
        );
    }

    #[test]
    fn only_a_refusal_is_blocked_and_a_page_that_moved_is_broken() {
        let status = |code, status: Option<u16>| {
            let failure = Failure {
                status,
                ..Failure::new(code, "x")
            };
            checked("kabum", Status::Broken).failed(&failure)
        };
        let needs = |reason| Failure::needs_user(reason, "x");
        for (reason, expected) in [
            (Reason::Captcha, Status::Blocked),
            (Reason::SignIn, Status::SignIn),
            (Reason::Consent, Status::SignIn),
            (Reason::Subscription, Status::SignIn),
        ] {
            let got = checked("kabum", Status::Broken).failed(&needs(reason));
            assert_eq!((got.status, got.reason), (expected, Some(reason)));
        }
        for (code, http, expected) in [
            (Code::HttpStatus, Some(403), Status::Blocked),
            (Code::HttpStatus, Some(429), Status::Blocked),
            (Code::RateLimited, None, Status::Blocked),
            (Code::HttpStatus, Some(401), Status::SignIn),
            (Code::HttpStatus, Some(404), Status::Broken),
            (Code::HttpStatus, Some(410), Status::Broken),
            (Code::HttpStatus, Some(503), Status::Unreachable),
            (Code::Other, None, Status::Unreachable),
            (Code::TimedOut, None, Status::Unreachable),
            (Code::SiteNotAllowed, None, Status::Allow),
            (Code::ExtensionNotConnected, None, Status::Unreachable),
            (Code::ExtensionRequired, None, Status::Unreachable),
            (Code::EmptyPage, None, Status::Broken),
        ] {
            assert_eq!(status(code, http).status, expected, "{code:?} {http:?}");
        }
        // How a page was loaded stays with the failure: the run says its own method and browser.
        let via = crate::tools::Loaded {
            method: "extension".into(),
            browser: Some("ViaBrowser".into()),
            ..Default::default()
        };
        let failure = Failure {
            via: Some(Box::new(via)),
            ..Failure::new(Code::EmptyPage, "x")
        };
        let got = checked("kabum", Status::Broken).failed(&failure);
        let json = serde_json::to_string(&run(vec![got])).unwrap();
        assert!(
            !json.contains("ViaBrowser") && !json.contains("\"via\""),
            "{json}"
        );
        // A moved search path is the site's file to fix, and is reported as such.
        let moved = status(Code::HttpStatus, Some(404));
        let report = run(vec![moved]).report("kabum").unwrap();
        assert!(report.contains("`http_status` (HTTP 404)"), "{report}");
    }

    #[test]
    fn an_outage_is_neither_recorded_nor_reported() {
        // A page that never loads (no network, a name that doesn't resolve, a timeout) comes back
        // from the browser as a plain error, and a site's own outage as a 5xx.
        let down = |code, status| {
            let failure = Failure {
                status,
                ..Failure::new(code, "x")
            };
            checked("kabum", Status::Broken).failed(&failure)
        };
        let known = || {
            let last = Last {
                status: Status::Works,
                checked: "2026-12-01".into(),
                ssoxy: "0.9.0".into(),
            };
            Results(BTreeMap::from([("kabum".to_owned(), last)]))
        };
        for got in [
            down(Code::Other, None),
            down(Code::HttpStatus, Some(503)),
            down(Code::HttpStatus, Some(500)),
        ] {
            assert_eq!(got.status, Status::Unreachable, "{got:?}");
            let run = run(vec![got]);
            // The user acts, or waits: no file is wrong, so not exit 1.
            assert_eq!(run.exit_code(), 3);
            // The site's last `works` and its date stay in the results file.
            let mut results = known();
            results.record(&run);
            assert_eq!(results, known());
            // And no issue is printed for a site that is fine.
            let reported = run.reported("kabum").unwrap();
            assert_eq!((reported.stdout.as_str(), reported.code), ("", 3));
            assert!(run.report("kabum").is_err());
        }
    }

    #[test]
    fn the_results_file_is_replaced_whole() {
        let dir = std::env::temp_dir().join(format!("ssoxy-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("status.json");
        std::fs::write(&path, "old").unwrap();
        let results = Results::default();
        results.write(&path).unwrap();
        assert_eq!(Results::read(&path).unwrap(), results);
        // The temporary file beside it is gone once the rename is done.
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{left:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_report_that_prints_nothing_exits_non_zero() {
        let r = run(vec![
            checked("a", Status::Works),
            checked("b", Status::SignIn),
            checked("c", Status::Broken),
        ]);
        let got = |id| r.reported(id).unwrap();
        // Nothing on stdout, so nothing to file: `&&` stops before `gh`.
        let works = got("a");
        assert_eq!((works.stdout.as_str(), works.code), ("", 4));
        assert!(
            works.stderr.starts_with("a is works: nothing to report"),
            "{works:?}"
        );
        let wall = got("b");
        assert_eq!((wall.stdout.as_str(), wall.code), ("", 3));
        // Only a printed report exits 0.
        let broken = got("c");
        assert_eq!(broken.code, 0);
        assert!(
            broken.stdout.starts_with(
                "### Site

`c`"
            ),
            "{broken:?}"
        );
        assert!(r.reported("d").is_err());
    }

    #[test]
    fn a_site_of_the_users_own_never_becomes_a_built_ins_result() {
        let mut mine = checked("bing", Status::Works);
        mine.custom = true;
        let mut results = Results::default();
        results.record(&run(vec![mine, checked("kabum", Status::Works)]));
        assert_eq!(results.0.keys().collect::<Vec<_>>(), ["kabum"]);
    }

    #[test]
    fn the_issue_form_has_the_sections_of_a_report() {
        let form = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.github/ISSUE_TEMPLATE/broken-site.yml"),
        )
        .unwrap();
        let labels: Vec<_> = form
            .lines()
            .filter_map(|l| l.trim().strip_prefix("label: "))
            .collect();
        // The form's own fields come in the report's order; any after them are the filer's.
        assert_eq!(
            labels[..REPORT_HEADINGS.len()],
            REPORT_HEADINGS,
            "{labels:?}"
        );
    }

    #[test]
    fn only_works_and_broken_reach_the_results_file() {
        let mut results = Results::default();
        results.record(&run(vec![
            checked("a", Status::Works),
            checked("b", Status::Broken),
        ]));
        let mut later = run(vec![
            checked("a", Status::Blocked),
            checked("c", Status::SignIn),
        ]);
        later.checked = "2099-01-01".into();
        results.record(&later);
        // `a` stays as it was: a captcha says nothing of its definition. `c` never was.
        let keys: Vec<_> = results.0.keys().collect();
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(results.0["a"].status, Status::Works);
        assert_ne!(results.0["a"].checked, "2099-01-01");
        let json = serde_json::to_string(&results).unwrap();
        assert_eq!(serde_json::from_str::<Results>(&json).unwrap(), results);
    }

    /// The docs tell a contributor to run `check --write-status` on the file the catalog page
    /// reads, and that folder is the one the sites are in.
    #[test]
    fn the_docs_name_the_results_file_the_catalog_page_reads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(root.join(STATUS_FILE).parent().unwrap().is_dir());
        for doc in [
            "site/src/content/docs/web/check.md",
            "CONTRIBUTING.md",
            "docs/adr/0034-site-checks.md",
        ] {
            let text = std::fs::read_to_string(root.join(doc)).unwrap();
            assert!(text.contains(STATUS_FILE), "{doc} names {STATUS_FILE}");
            assert!(
                !text.contains("webtools/sites/"),
                "{doc} names the old folder"
            );
        }
        let check =
            std::fs::read_to_string(root.join("site/src/content/docs/web/check.md")).unwrap();
        assert!(check.contains(&format!("--write-status {STATUS_FILE}")));
    }

    /// The docs' catalog is every built-in site, with the results file's last results.
    /// `SSOXY_WRITE_CATALOG=1` writes the page.
    #[test]
    fn the_catalog_page_is_up_to_date() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let results = Results::read(&root.join("../..").join(STATUS_FILE)).unwrap();
        let known: Vec<String> = Sites::built_in()
            .unwrap()
            .iter()
            .map(|s| s.id.clone())
            .collect();
        for id in results.0.keys() {
            assert!(
                known.contains(id),
                "{STATUS_FILE} has `{id}`, which is no built-in site"
            );
        }
        let page = catalog(&results).unwrap();
        let file = root.join("../../site/src/content/docs/web/catalog.md");
        if std::env::var_os("SSOXY_WRITE_CATALOG").is_some() {
            std::fs::write(&file, &page).unwrap();
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed.replace("\r\n", "\n") == page,
            "site/src/content/docs/web/catalog.md is out of date: run \
             `SSOXY_WRITE_CATALOG=1 cargo test -p ssoxy-webtools catalog`"
        );
    }
}
