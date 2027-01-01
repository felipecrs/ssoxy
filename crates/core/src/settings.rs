//! The config file, `config.jsonc`: sites under names that `run`, `mcp`, `request`, `cookies` and
//! shims take in place of a URL, and defaults for every run. It is the user's file, often a link into a
//! dotfiles repository, so ssoxy never writes it on a read, writes only the members a command
//! changes (comments, order and layout stay), and writes through a link to the file it points to.
//! See docs/adr/0015-config-file.md.
use crate::config::{Browser, BrowserKind};
use crate::limits::Limit;
use crate::{ask::Ask, notify::Notify};
use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use clap::parser::ValueSource;
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstLeafNode, CstNode, CstObject, CstRootNode};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The schema editors check the file against. It is published by the docs site with a major version
/// in the path (`v0`), so a file keeps validating against the keys of its own generation when a
/// later one changes them, and a release's URL in the file doesn't go stale.
pub const SCHEMA_URL: &str = "https://ssoxy.felipecrs.com/schema/v0/config.json";

const FILE: &str = "config.jsonc";

/// JSON with comments and trailing commas, as VS Code's `settings.json`: what an editor that
/// treats the file as JSONC accepts, and nothing looser.
const JSONC: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

/// Which key of the file a value of `ssoxy web` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFrom {
    /// `web`'s own key.
    Web,
    /// The top-level key of the same name.
    Top,
    /// Neither: the default.
    Default,
}

/// ssoxy's config file. `sites` holds what a `run`, `mcp` or shim needs under a name to use in
/// place of the URL. The other keys are defaults for every site and every run; a site's own value,
/// an environment variable and a command-line flag override them, in that order.
///
/// A key this version doesn't know is skipped with a warning, not refused: machines that share the
/// file may run different versions. The schema still refuses it, so editors flag a typo.
#[derive(Deserialize, Serialize, Default, Debug)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(deny_unknown_fields, title = "ssoxy config file", extend("$id" = SCHEMA_URL))
)]
pub struct Config {
    /// The JSON Schema that editors check this file against.
    #[serde(rename = "$schema", default, skip_serializing)]
    pub schema: Option<String>,
    /// Where ssoxy gets your session from, for the sites without a `method` of their own and for
    /// `ssoxy web` unless `web` names another: `extension` when not set. In `ssoxy web`,
    /// `extension` also loads the pages in your own browser, which keeps the session, unless
    /// `web.render` names a browser for ssoxy to start; `cookies` and `capture` always copy the
    /// session into a browser of ssoxy's own, which `web.render` can name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Choice<Method>>,
    /// The browser your session is in, for every site that doesn't name its own: the one `cookies`
    /// reads and `capture` drives, and the one whose extension `extension` asks when it runs in
    /// more than one. Also the one for `ssoxy web` unless `web` names another. It says where the
    /// session is, not which browser loads the pages: see `web.render`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Choice<Browser>>,
    /// The `method`, `browser` and `render` of `ssoxy web`, apart from the sites: `{"method":
    /// "extension", "browser": "brave"}` reads your session through the extension in Brave while
    /// `run`, `mcp` and the shims keep the top-level values. A key left out takes the top-level
    /// one, where there is one. `--method`, `--browser` and `--render` on a `web` command override
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<Web>,
    /// Native dialogs: ask before ssoxy takes the keyboard and mouse, and guide you through
    /// signing in. `auto` turns them off when `CI` is set or no dialog can show. `SSOXY_ASK`
    /// overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Choice<Ask>>,
    /// The overlay card that shows what ssoxy waits for. `auto` turns it off when `CI` is set or
    /// there is no desktop. `SSOXY_NOTIFY` overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Choice<Notify>>,
    /// Print only errors and what needs you. Shims are quiet unless this or `SSOXY_QUIET` says
    /// otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// Whether a running `ssoxy mcp` takes up a change to this file, or a new
    /// ssoxy on disk, without its MCP host restarting it (ADR 0084). Default: `true`. `false`
    /// leaves them as they started until the host restarts them. Read when the server starts, so
    /// `true` only takes effect at the next start; `false` stops the swaps at once. `SSOXY_RELOAD=0`
    /// turns it off for one host's entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload: Option<bool>,
    /// The hosts whose pages may use your session: the one answer to "may this site use my
    /// session", read by `run`, `mcp`, `request`, `cookies` and `web` for every method. A host is
    /// written as a URL writes it, `www.example.com` or `*.example.com` for a domain and its
    /// subdomains; `*` allows every host, and no command adds it: write it yourself. `ssoxy
    /// allow add` and **Always allow** in `ssoxy web` write the list. A catalog entry's `session`
    /// hosts never give it your session. A host that isn't allowed fails with `site_not_allowed`,
    /// except in `ssoxy web`, where its page loads in a private browser context with no cookies,
    /// or, with the `extension` method, in your running browser if you allowed its site in the
    /// extension, and else, when it needs no session, in ssoxy's quiet fetch with none. Read when a
    /// command starts.
    /// A host is a name (`wiki`, `xn--caf-dma.com.br` for `café.com.br`), an IPv4 address or
    /// `[::1]`, with no port; `ssoxy` refuses an entry with a port or another spelling (capitals,
    /// `0x7f.0.0.1`), and says the right form, and also one with an empty label (a trailing dot) or
    /// a wildcard on an IP address, a public suffix (`*.com`, `*.com.br`) or a domain with some under it (`*.kawasaki.jp`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Narrows what your session does on a host: `read-only` (`GET` and `HEAD` only), the `paths`
    /// that get it, and the `post` paths a read-only host still takes. A key is a host as `allow`
    /// writes it, or `*`, and the most specific one counts. It only narrows: the host must be in
    /// `allow` as before. No command writes it. Read when a command starts.
    #[serde(default, skip_serializing, deserialize_with = "crate::limits::hosts")]
    pub limits: BTreeMap<String, Limit>,
    /// What `ssoxy hook` does for the agent plugin (ADR 0046).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<Hook>,
    /// What ssoxy keeps in its local log, `log.jsonl` in its data folder (ADR 0042, ADR 0044).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<LogSettings>,
    /// The language ssoxy's own browser asks sites for in `ssoxy web`, such as `pt-BR` or
    /// `en-US,en`. Default: the browser's own, from the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// What 1,000 points or miles of each program are worth in reais, as Brazil quotes them, by
    /// the program's name as the cashback site writes it: `{"Livelo": 35, "Smiles": 18}`.
    /// `ssoxy web` counts a points offer at this value when it prices results with `cashback`; a
    /// program not listed here counts for nothing.
    #[serde(
        default,
        rename = "points-value",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub points_value: BTreeMap<String, f64>,
    /// Sites by name. The name stands in for the URL: `ssoxy mcp atlassian`,
    /// `ssoxy run grafana -- grafanactl ...`. A site with `"shim": true` is also a command of
    /// that name.
    #[serde(default, skip_serializing)]
    #[cfg_attr(
        feature = "schema",
        schemars(extend("propertyNames" = {"pattern": "^(?!ssoxy)[A-Za-z0-9_][A-Za-z0-9._-]*$"}))
    )]
    pub sites: BTreeMap<String, Site>,
    /// The file this was read from, for messages.
    #[serde(skip)]
    pub path: PathBuf,
    /// Whether the file was there to read.
    #[serde(skip)]
    pub found: bool,
    /// What it holds, to say where a value is.
    #[serde(skip)]
    text: String,
    /// The keys skipped reading it, each with where it is, for [`Config::warn`].
    #[serde(skip)]
    warnings: Vec<String>,
}

/// `ssoxy web`'s own `method`, `browser`, `render` and `quiet` (ADR 0050, ADR 0068), the
/// `extensions` of its own browser (ADR 0078) and the `settings` of API tools (ADR 0076).
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct Web {
    /// Where `ssoxy web` gets your session from; see the top-level `method`. Default: the
    /// top-level one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Choice<Method>>,
    /// The browser your session is in, for `ssoxy web`; see the top-level `browser`. Default: the
    /// top-level one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Choice<Browser>>,
    /// The browser ssoxy starts, without a window, to load the pages of `ssoxy web`, with your
    /// session copied in: `{"method": "cookies", "browser": "chrome", "render": "brave"}` reads
    /// Chrome's cookie store and loads the pages in Brave. Under `cookies` and `capture`, not set,
    /// it is the `browser` when that is Chromium-based, and else the first of Chrome, Edge,
    /// Brave, Brave Origin, Chromium and Vivaldi that is installed. Under `extension`, not set,
    /// your own browser loads the pages and keeps the session; set, ssoxy asks the extension for
    /// the session of each site you allowed there and loads the pages in this browser. Set it
    /// where a policy of your organization stops ssoxy from starting the browser your session is
    /// in (`chrome://policy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<Choice<BrowserKind>>,
    /// Whether a page whose content is in the first response is fetched with a plain HTTP request
    /// that has Chrome's TLS and HTTP/2 fingerprint. Default: `true`. Under the `cookies` and
    /// `capture` methods it comes before ssoxy's own browser is started, which still loads a page
    /// that came back without its content because it needs its scripts, and a page the request
    /// couldn't reach (a proxy that only the browser gets through, or a TLS inspection whose root
    /// is only in the browser: turn it off there; a root in the system's certificate store is
    /// trusted). Under `extension` with no `render` it asks, with no session, where an address
    /// leads before a tab of your browser opens it, so that no file lands in your downloads, and
    /// it loads, with no session, a page of a site you haven't allowed in the extension; a page
    /// that needs your session or its scripts waits for you to allow the site. A captcha, a
    /// sign-in or a consent page is never loaded again another way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// Folders of unpacked browser extensions that ssoxy loads into its own browser, the one it
    /// starts without a window (see `render`): `["~/ssoxy/ublock-origin-lite"]`. Each is a full
    /// path, or one under `~/`, to a folder with a `manifest.json`. An extension reads what the
    /// browser holds: every page it loads, and the session ssoxy copies into it for the hosts in
    /// `allow`. List only extensions you trust. ssoxy loads nothing you did not list and
    /// downloads nothing. A folder that is missing or that the browser refuses is left out, and
    /// the answer says so in `warnings`. Your own browser, under `extension` with no `render`,
    /// keeps the extensions it has and gets none from here; `screenshot` starts a browser of
    /// ssoxy's own there, which does. Only Chromium-based browsers load them. Chrome 139 and
    /// later does not load extensions that still use Manifest V2; other browsers may differ.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// The values the API tools of a catalog entry need (ADR 0076), by the entry's id and the
    /// setting's name: `{"google-home": {"key": "AIza..."}}`. The entry says what each one is and
    /// where to find it. `ssoxy mcp` reads them at each call, so a tool that fails for want of
    /// one works as soon as the file has it. The dashboard never shows them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
}

/// One entry of `web.extensions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionFolder {
    /// As the file writes it, for messages: a `~/` stays.
    pub written: String,
    /// Where it is, a `~/` as the home directory. `None` for a `~/` on a machine with no home
    /// directory.
    pub path: Option<PathBuf>,
}

/// The local log's settings: `ssoxy log` shows it.
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct LogSettings {
    /// Whether ssoxy writes to its local log. Default: `true`. `false` stops every line but an
    /// action's, which the daily limit of an action counts; lines already written stay until you
    /// delete them or `keep-days` ages them out. `ssoxy log` and the dashboard's "In use now" have
    /// nothing new to show while it is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// How many days a line is kept at least, from 1 to 3650. A line goes within three times that:
    /// the log is set aside whole once its first line is older, when no file is set aside yet, and
    /// the file set aside is deleted once its last line is. Without it the log keeps its newest 4
    /// to 8 MiB, however old.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 3650)))]
    pub keep_days: Option<u32>,
}

/// What the agent plugin's hook steers to ssoxy: the host's own page fetch and web search.
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct Hook {
    /// Whether the hook stops the host's own page fetch for a host in `allow` or in the catalog,
    /// and tells the agent to use `ssoxy web fetch`. Default: `true`. `false` leaves every fetch to
    /// the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch: Option<bool>,
    /// Whether the hook also stops the host's own web search and tells the agent to use `ssoxy web
    /// search`. Default: `false`: a search names no site, so ssoxy has no reason to take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<bool>,
}

/// A site: what `run`, `mcp`, `request`, `cookies` and a shim need for it. Each key is the flag of
/// the same name (`login-url` is `--login-url`); each subcommand uses the keys it has flags for and
/// ignores the rest, so one site serves `run` and `mcp` alike. A key only some methods take
/// (`profile`, `attach`, ...) is an error on a site whose method doesn't take it.
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct Site {
    /// The site's URL: the web app for `run`, such as https://app.example.org, or the remote MCP
    /// server's endpoint for `mcp`, such as https://mcp.example.org/mcp.
    #[serde(deserialize_with = "http_url")]
    pub url: String,
    /// How ssoxy reads your session for this site; see the top-level `method`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Choice<Method>>,
    /// The browser `cookies` reads, `capture` drives, or whose extension `extension` asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Choice<Browser>>,
    /// The `cookies` method: the browser profile to read, by directory name ("Default", "Profile 2"),
    /// profile name or full path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Names of cookies that are your login. ssoxy says so when none of the cookies it sends to the
    /// site looks like one; a name here counts as one, so it stops. Each is `--login-cookie`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub login_cookie: Vec<String>,
    /// Variables for the command, as `--env KEY=VALUE` sets them, with its placeholders: `{token}`
    /// the per-run secret, `{url}` the local proxy's origin, `{proxy}` ssoxy as the command's
    /// proxy, for a command that reaches the site at `http://ssoxy.invalid` or, as its HTTPS
    /// proxy, at the site's own https:// URL, and `{ca}` the path of the certificate of the CA that
    /// ssoxy makes for the run, for that command to trust. Keep the command's own token out of this
    /// file: the command reads it from its config or environment.
    #[serde(
        default,
        deserialize_with = "env",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    #[cfg_attr(
        feature = "schema",
        schemars(extend("propertyNames" = {"pattern": "^[^=]+$"}))
    )]
    pub env: BTreeMap<String, String>,
    /// The page to open when you need to log in (default: the URL, or for `mcp` its origin).
    #[serde(
        default,
        deserialize_with = "url",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub login_url: Option<String>,
    /// Pass on requests that carry no `Authorization`, without your session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_anonymous: bool,
    /// Add `X-Requested-With: XMLHttpRequest` to upstream requests (default: true). `false` is
    /// `--no-xhr-header`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xhr_header: Option<bool>,
    /// Sign requests with Google's session header, as the web app at this origin, such as
    /// `https://app.example.org`: the site's URL is the API host the app calls. ssoxy adds
    /// `Authorization: SAPISIDHASH ...`, which it derives from the session's `SAPISID` cookies, so
    /// the command never sees them. Each is `--sapisid-origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sapisid_origin: Option<String>,
    /// The command is a stdio MCP server: the site's URLs in what the host sends it go back to the
    /// address ssoxy gave it. Without it, the command reads ssoxy's stdin itself.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mcp: bool,
    /// Rewrite the URLs in what the command reads and writes (default: true). `false` is
    /// `--no-rewrite`: give the command ssoxy's own stdin, stdout and stderr, for messages that
    /// count their bytes, such as a language server's `Content-Length`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewrite: Option<bool>,
    /// The local port: of the proxy `run` starts (default: a free one), or of the HTTP endpoint `mcp` serves with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Native dialogs for this site; see the top-level `ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Choice<Ask>>,
    /// The overlay card for this site; see the top-level `notify`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Choice<Notify>>,
    /// Print only errors and what needs you; see the top-level `quiet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// The `capture` method's options, which no other method takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<Capture>,
    /// The command `run` and the shim run, with its leading arguments (default: the site's
    /// name). `run <site>` runs it when no `--` follows. The program is a name to find on `PATH`, a
    /// full path, or one under `~/`; another relative path would name another program in each
    /// directory the shim runs from.
    #[serde(
        default,
        deserialize_with = "command",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub command: Vec<String>,
    /// Put a command named after the site in ssoxy's shim directory, which runs the real command
    /// through ssoxy. `ssoxy shim sync` makes it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub shim: bool,
}

/// A site's `capture` options: the flags of the capture method, without its prefix
/// (`capture.url` is `--capture-url`, `capture.timeout` is `--capture-timeout`).
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct Capture {
    /// Use your running browser. See `ssoxy run --help`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attach: bool,
    /// Start the browser instead.
    #[serde(default, skip_serializing_if = "is_false")]
    pub launch: bool,
    /// The browser's profile directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data_dir: Option<PathBuf>,
    /// The page whose request is copied (default: the site's URL).
    #[serde(
        default,
        deserialize_with = "url",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub url: Option<String>,
    /// Seconds to wait for each step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
}

impl Site {
    /// The command and its leading arguments: `command`, its program's `~/` as the home
    /// directory, or the site's name.
    pub fn command(&self, name: &str) -> Vec<String> {
        let Some((program, args)) = self.command.split_first() else {
            return vec![name.to_owned()];
        };
        let program = under_home(program)
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| program.clone());
        [program].into_iter().chain(args.iter().cloned()).collect()
    }
}

/// What follows the `~/` that starts `p` (or `~\` on Windows).
fn home_relative(p: &str) -> Option<&str> {
    p.strip_prefix("~/")
        .or_else(|| p.strip_prefix("~\\").filter(|_| cfg!(windows)))
}

/// `p` in the home directory, when it starts with `~/` and the system has a home directory.
fn under_home(p: &str) -> Option<PathBuf> {
    let rest = home_relative(p)?.replace('/', std::path::MAIN_SEPARATOR_STR);
    Some(dirs::home_dir()?.join(rest))
}

fn is_false(b: &bool) -> bool {
    !b
}

fn http_url<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    d.deserialize_str(Checked(|url: &str| {
        crate::config::parse_target(url).map_err(|e| e.to_string())?;
        Ok(url.to_owned())
    }))
}

/// A URL, as the flag of the same name parses it.
fn url<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    d.deserialize_str(Checked(|url: &str| match url::Url::parse(url) {
        Ok(_) => Ok(Some(url.to_owned())),
        Err(e) => Err(format!("{url} is not a URL: {e}")),
    }))
}

/// A site's `command`, its program checked by [`program`].
fn command<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    struct Seq;
    impl<'de> serde::de::Visitor<'de> for Seq {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of strings")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Vec<String>, A::Error> {
            let mut out = Vec::new();
            if let Some(program) = seq.next_element_seed(Program)? {
                out.push(program);
            }
            while let Some(arg) = seq.next_element()? {
                out.push(arg);
            }
            Ok(out)
        }
    }
    struct Program;
    impl<'de> serde::de::DeserializeSeed<'de> for Program {
        type Value = String;

        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
            d.deserialize_str(Checked(program))
        }
    }
    d.deserialize_seq(Seq)
}

/// A site's `env`, each name one that `--env NAME=VALUE` can set: not empty, without `=`.
fn env<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Vars;
    impl<'de> serde::de::Visitor<'de> for Vars {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object of strings")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some(name) = map.next_key_seed(Name)? {
                out.insert(name, map.next_value()?);
            }
            Ok(out)
        }
    }
    struct Name;
    impl<'de> serde::de::DeserializeSeed<'de> for Name {
        type Value = String;

        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
            d.deserialize_str(Checked(|name: &str| {
                match name.is_empty() || name.contains('=') {
                    true => Err(format!(
                        "{name:?} can't name a variable: `--env NAME=VALUE` can't set it"
                    )),
                    false => Ok(name.to_owned()),
                }
            }))
        }
    }
    d.deserialize_map(Vars)
}

/// The program `p` names, checked: a bare name, which `PATH` finds, a full path, or one under `~/`,
/// which [`Site::command`] finds in the home directory, so the same file serves every machine. Any
/// other relative path is refused: it would name another program in each directory the shim runs
/// from, such as a checkout's own `bin/tool`, which would get the token.
fn program(p: &str) -> Result<String, String> {
    let path = Path::new(p);
    if home_relative(p).is_some() || path.is_absolute() || path.components().count() < 2 {
        return Ok(p.to_owned());
    }
    Err(format!(
        "the program {p} is a relative path, which would name another program in each directory \
         it runs from: give its full path, one under `~/`, or a name to find on PATH"
    ))
}

/// A string checked by `0` while the parser reads it, so that an error names the value's line and
/// column rather than those of the object around it.
struct Checked<F>(F);

impl<T, F: FnOnce(&str) -> Result<T, String>> serde::de::Visitor<'_> for Checked<F> {
    type Value = T;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<T, E> {
        (self.0)(s).map_err(E::custom)
    }
}

/// How ssoxy reads your session: `--method`. The extension by default, on every OS (ADR 0027).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum Method {
    /// Read the browser's cookie store.
    Cookies,
    /// Ask the ssoxy extension in your running browser.
    #[default]
    Extension,
    /// Copy the session on screen through the browser's DevTools (experimental).
    Capture,
}

impl Method {
    /// The method `site` names, else the config file's, else the default.
    pub fn of(config: &Config, site: &Site) -> Self {
        site.method
            .or(config.method)
            .map_or_else(Self::default, |m| m.0)
    }

    /// Whether this method takes the flag (and site key) `key`. The others are for every method.
    pub fn takes(self, key: &str) -> bool {
        match key {
            "profile" => self == Self::Cookies,
            "attach" | "launch" | "user-data-dir" | "capture-url" | "capture-timeout" => {
                self == Self::Capture
            }
            _ => true,
        }
    }

    /// The browsers this method can't use: the capture method drives a browser's DevTools, which
    /// Firefox doesn't have, and the extension runs in neither Firefox nor Vivaldi.
    pub fn refused_browsers(self) -> &'static [Browser] {
        match self {
            Self::Capture => &[Browser::Firefox],
            Self::Extension => &[
                Browser::Firefox,
                Browser::Chromium(crate::config::BrowserKind::Vivaldi),
            ],
            Self::Cookies => &[],
        }
    }

    /// The name `--method` takes for it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Cookies => "cookies",
            Self::Extension => "extension",
            Self::Capture => "capture",
        }
    }
}

/// One of a flag's values, by the name the flag takes: `"brave"` for `--browser brave`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Choice<T>(pub T);

fn names<T: ValueEnum>() -> Vec<String> {
    T::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .filter(|v| !v.is_hide_set())
        .map(|v| v.get_name().to_owned())
        .collect()
}

impl<'de, T: ValueEnum> Deserialize<'de> for Choice<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(Checked(|s: &str| {
            T::from_str(s, false).map(Choice).map_err(|_| {
                format!(
                    "unknown value `{s}`, expected one of {}",
                    names::<T>().join(", ")
                )
            })
        }))
    }
}

impl<T: ValueEnum> Serialize for Choice<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let value = self.0.to_possible_value().expect("no hidden variants");
        s.serialize_str(value.get_name())
    }
}

#[cfg(feature = "schema")]
impl<T: ValueEnum> schemars::JsonSchema for Choice<T> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        let full = std::any::type_name::<T>();
        full.rsplit("::").next().unwrap_or(full).to_owned().into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "enum": names::<T>() })
    }
}

/// Where the config file and the machine's own files are.
pub struct Paths {
    /// `SSOXY_CONFIG`; else `config.jsonc` in `SSOXY_HOME`; else in `ssoxy` under
    /// `XDG_CONFIG_HOME` or `~/.config`, on every OS, so a dotfiles repository has one path for it.
    pub config: PathBuf,
    /// Every file ssoxy writes besides the config file: the shims and the binaries they run, the
    /// lock, the sign-in state, the unpacked extension, what `ssoxy web actions` remembers and, on
    /// Windows, the browsers' host manifests. `SSOXY_HOME`, or `ssoxy` in the OS's local data
    /// directory.
    pub data: PathBuf,
}

impl Paths {
    pub fn get() -> Result<Self> {
        let config = config_file()?.context("no home directory for this user: set SSOXY_HOME")?;
        Ok(Self {
            config,
            data: Self::data_dir()?,
        })
    }

    /// [`Paths::data`], for what needs no config file.
    pub fn data_dir() -> Result<PathBuf> {
        match full_path("SSOXY_HOME")? {
            Some(home) => Ok(home),
            None => Ok(data_dir()?.join("ssoxy")),
        }
    }

    /// Hold this while changing the config file or the shims, so that two ssoxy commands at once
    /// keep both changes. Released when dropped. It sits with the machine's files, not beside a
    /// config file that may be in a dotfiles repository.
    pub fn lock(&self) -> Result<std::fs::File> {
        std::fs::create_dir_all(&self.data)
            .with_context(|| format!("creating {}", self.data.display()))?;
        let path = self.data.join("config.lock");
        std::fs::File::create(&path)
            .and_then(|f| f.lock().map(|()| f))
            .with_context(|| format!("locking {}", path.display()))
    }
}

/// The config file, [`Paths::config`]; none without `SSOXY_CONFIG`, `SSOXY_HOME` or a home
/// directory.
fn config_file() -> Result<Option<PathBuf>> {
    if let Some(file) = full_path("SSOXY_CONFIG")? {
        return Ok(Some(file));
    }
    if let Some(home) = full_path("SSOXY_HOME")? {
        return Ok(Some(home.join(FILE)));
    }
    Ok(config_dir().map(|dir| dir.join("ssoxy").join(FILE)))
}

/// The path in the variable `name`, when set. A relative one is refused: it would name another
/// file in each directory a shim runs from.
fn full_path(name: &str) -> Result<Option<PathBuf>> {
    let Some(path) = std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return Ok(None);
    };
    if !path.is_absolute() {
        bail!(
            "{name} is {}, a relative path: give a full one",
            path.display()
        );
    }
    Ok(Some(path))
}

/// `XDG_CONFIG_HOME` when it is absolute, as the XDG spec says, else `~/.config`: on Windows and
/// macOS too, as mise and starship do.
fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Some(dir);
    }
    Some(dirs::home_dir()?.join(".config"))
}

/// The OS's local data dir, except on macOS, whose `Application Support` has a space that every
/// `PATH` line in a shell profile would have to quote. There it is `~/.local/share`, as mise's.
fn data_dir() -> Result<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = dirs::home_dir().context("no home directory for this user: set SSOXY_HOME")?;
        return Ok(home.join(".local").join("share"));
    }
    dirs::data_local_dir().context("no local data directory for this user: set SSOXY_HOME")
}

impl Config {
    /// The config at `path`, or the defaults when there is no file. A link to a file that isn't
    /// there is an error: an empty config would hide that the dotfiles are missing.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::read(path, text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                resolve(path)?;
                Ok(Self {
                    path: path.to_owned(),
                    ..Self::default()
                })
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// What to say on a screen about the file at `path` that [`Config::load`] refused with
    /// `error`: where its syntax breaks, or the line of a value ssoxy does not take. Never the
    /// value: serde's own text quotes it, and it may be a setting such as an API key.
    pub fn unreadable(path: &Path, error: &anyhow::Error) -> String {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                // A link to nothing or a loop of links: say which, as `load` does. Paths only.
                if let Err(link) = resolve(path) {
                    return format!("{link:#}");
                }
                return format!(
                    "{}: ssoxy cannot read the file ({})",
                    path.display(),
                    e.kind()
                );
            }
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let options = jsonc_parser::CollectOptions::default();
        let why = match jsonc_parser::parse_to_ast(text, &options, &JSONC) {
            // The syntax errors' text is fixed: a kind, a line and a column.
            Err(e) => e.to_string(),
            Ok(_) => {
                let said = format!("{error:#}");
                let words: Vec<&str> = said
                    .rfind(" on line ")
                    .map(|i| said[i..].split_whitespace().collect())
                    .unwrap_or_default();
                let number = |w: &str| {
                    let n = w.bytes().take_while(u8::is_ascii_digit).count();
                    (n > 0).then(|| w[..n].to_owned())
                };
                match words.as_slice() {
                    ["on", "line", line, "column", column, ..] => {
                        match (number(line), number(column)) {
                            (Some(l), Some(c)) => {
                                format!("a value is not one ssoxy takes, on line {l} column {c}")
                            }
                            _ => "a value is not one ssoxy takes".to_owned(),
                        }
                    }
                    _ => "a value is not one ssoxy takes".to_owned(),
                }
            }
        };
        format!("{}: {why}", path.display())
    }

    /// What the file holds, as JSON with every key as written: a `false` that the structs leave
    /// out when they write the config back is here, and so is a key this version does not know.
    pub fn raw(&self) -> Option<Value> {
        jsonc_parser::parse_to_serde_value(&self.text, &JSONC)
            .ok()
            .flatten()
    }

    /// The config in `text`, read from `path`.
    fn read(path: &Path, text: String) -> Result<Self> {
        let mut config = Self::parse(&text).with_context(|| path.display().to_string())?;
        config.path = path.to_owned();
        config.found = true;
        // Without the byte order mark, as `parse` read it, so that `Places` counts the same.
        config.text = match text.strip_prefix('\u{feff}') {
            Some(rest) => rest.to_owned(),
            None => text,
        };
        Ok(config)
    }

    /// The config in `text`, with a warning for each key it skipped.
    fn parse(text: &str) -> Result<Self> {
        // Windows editors may start the file with a byte order mark; `update` keeps it.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let read: Option<Tracked> =
            jsonc_parser::parse_to_serde_value(text, &JSONC).map_err(|e| anyhow!("{e}"))?;
        let Tracked(mut config, unknown) = read.unwrap_or_default();
        let places = Places::new(text);
        for name in config.sites.keys() {
            let at = places.at(&["sites", name]);
            check_site_name(name).with_context(|| format!("site {name:?}{at}"))?;
        }
        for (host, limit) in &config.limits {
            let at = places.at(&["limits", host]);
            crate::limits::check_entry(host, limit)
                .with_context(|| format!("limits {host:?}{at}"))?;
        }
        for (program, value) in &config.points_value {
            if !(value.is_finite() && *value > 0.0) {
                let at = places.at(&["points-value", program]);
                bail!(
                    "`points-value` of {program:?}{at} is {value}: it is what 1,000 points are \
                     worth in reais, a number above 0, such as 35"
                );
            }
        }
        if let Some(days) = config.log.as_ref().and_then(|l| l.keep_days)
            && !(1..=3650).contains(&days)
        {
            let at = places.at(&["log", "keep-days"]);
            bail!(
                "`log.keep-days`{at} is {days}: it is how many days the log keeps a line, from 1 \
                 to 3650"
            );
        }
        config.warnings = unknown
            .iter()
            .map(|keys| {
                let why = match renamed(keys) {
                    Some(now) => format!("it is now {now}"),
                    None => "a typo, or a key from a newer ssoxy".to_owned(),
                };
                format!(
                    "unknown key `{}`{}, skipped: {why}",
                    keys.join("."),
                    places.at(keys)
                )
            })
            .collect();
        Ok(config)
    }

    /// Whether a running server takes up a change at once: `reload`, on by default.
    pub fn reload_on(&self) -> bool {
        self.reload.unwrap_or(true)
    }

    /// Whether the local log is on: `log.enabled`, on by default.
    pub fn log_enabled(&self) -> bool {
        self.log.as_ref().and_then(|l| l.enabled).unwrap_or(true)
    }

    /// `log.keep-days`, when set.
    pub fn log_keep_days(&self) -> Option<u32> {
        self.log.as_ref().and_then(|l| l.keep_days)
    }

    /// The keys reading the file skipped, each as a sentence that says where it is.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Say on stderr which keys reading the file skipped.
    pub fn warn(&self) {
        for warning in &self.warnings {
            crate::eprintln!("ssoxy: {}: {warning}", self.path.display());
        }
    }

    /// The site called `name`: on Windows and macOS, whose filesystems ignore case, in any case.
    pub fn site(&self, name: &str) -> Option<(&str, &Site)> {
        let found = self.sites.get_key_value(name).or_else(|| {
            let mut all = self.sites.iter();
            all.find(|(n, _)| crate::shim::same_name(n, name))
        });
        found.map(|(n, s)| (n.as_str(), s))
    }

    /// The method `ssoxy web` gets your session with, which also says who loads the pages
    /// (`extension`: your own browser, unless `render` is set): `web`'s `method`, else the
    /// top-level one, else the default. A `--method` flag overrides it.
    pub fn web_method(&self) -> Method {
        self.web_method_from().0
    }

    /// [`web_method`](Self::web_method) and which key of the file it comes from.
    pub fn web_method_from(&self) -> (Method, WebFrom) {
        match (self.web.as_ref().and_then(|w| w.method), self.method) {
            (Some(m), _) => (m.0, WebFrom::Web),
            (None, Some(m)) => (m.0, WebFrom::Top),
            (None, None) => (Method::default(), WebFrom::Default),
        }
    }

    /// Whether `ssoxy web` fetches a page whose content is in the response with a quiet HTTP
    /// request: `web.quiet`, default `true`. Before ssoxy's own browser starts, or, under the
    /// extension, for a site the user hasn't allowed there (ADR 0066).
    pub fn web_quiet(&self) -> bool {
        self.web.as_ref().and_then(|w| w.quiet).unwrap_or(true)
    }

    /// The browser `ssoxy web` names: `web`'s `browser`, else the top-level one. A `--browser` flag
    /// overrides it.
    pub fn web_browser(&self) -> Option<Browser> {
        self.web_browser_from().0
    }

    /// [`web_browser`](Self::web_browser) and which key of the file it comes from.
    pub fn web_browser_from(&self) -> (Option<Browser>, WebFrom) {
        match (self.web.as_ref().and_then(|w| w.browser), self.browser) {
            (Some(b), _) => (Some(b.0), WebFrom::Web),
            (None, Some(b)) => (Some(b.0), WebFrom::Top),
            (None, None) => (None, WebFrom::Default),
        }
    }

    /// The browser ssoxy starts to load the pages of `ssoxy web`: `web.render`, when the file sets
    /// it. A `--render` flag overrides it.
    pub fn web_render(&self) -> Option<BrowserKind> {
        self.web.as_ref()?.render.map(|r| r.0)
    }

    /// The folders of `web.extensions`, a `~/` as the home directory. Not checked: a folder that
    /// isn't there is for whoever loads it to say.
    pub fn web_extensions(&self) -> Vec<ExtensionFolder> {
        let listed = self.web.iter().flat_map(|w| &w.extensions);
        let folder = |written: &String| ExtensionFolder {
            written: written.clone(),
            path: match home_relative(written) {
                Some(_) => under_home(written),
                None => Some(PathBuf::from(written)),
            },
        };
        listed.map(folder).collect()
    }

    /// Whether the extension has anything to do for this config: `ssoxy web` uses it, or some site
    /// does.
    pub fn uses_extension(&self) -> bool {
        self.web_method() == Method::Extension
            || self
                .sites
                .values()
                .any(|site| Method::of(self, site) == Method::Extension)
    }

    /// The sites that read the session through the extension, by name and URL: those whose own
    /// `method`, else the top-level one, else the default, is `extension`. A site that reads the
    /// cookie store or captures on screen never asks the extension, so a check of the extension
    /// has nothing to say about it. One with a URL that isn't valid is left out.
    pub fn extension_sites(&self) -> Vec<(String, url::Url)> {
        let sites = self.sites.iter();
        sites
            .filter(|(_, site)| Method::of(self, site) == Method::Extension)
            .filter_map(|(name, site)| Some((name.clone(), url::Url::parse(&site.url).ok()?)))
            .collect()
    }

    /// The settings a run of `site` gets, the site's over the defaults, as the flags that set
    /// them (see [`flags`]).
    pub fn settings(&self, site: Option<&Site>) -> Map<String, Value> {
        let mut out = flags(members(self));
        if let Some(site) = site {
            out.extend(flags(members(site)));
        }
        // By name: rookie turns on serde_json's
        // `preserve_order`, which would keep the types' field order.
        out.sort_keys();
        out
    }
}

/// What replaced the key at `keys` in the file of an earlier version, written as a hint. A skipped
/// key is never read as before: the hint says what to write instead.
fn renamed(keys: &[String]) -> Option<String> {
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    match keys.as_slice() {
        ["webtools"] => Some(
            "`allow` (was `webtools.allow`) and `lang` (was `webtools.lang`), at the top".into(),
        ),
        ["sites", _, old] => {
            let (_, path, negated, _) = FLAG_KEYS.iter().find(|(.., was)| was == old)?;
            Some(match negated {
                true => format!("`\"{}\": false`", path.join(".")),
                false => format!("`{}`", path.join(".")),
            })
        }
        _ => None,
    }
}

/// A config and the keys serde skipped reading it, each as the names that lead to it.
#[derive(Default)]
struct Tracked(Config, Vec<Vec<String>>);

impl<'de> Deserialize<'de> for Tracked {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut unknown = Vec::new();
        let config = serde_ignored::deserialize(d, |path| {
            let mut keys = Vec::new();
            path_keys(&path, &mut keys);
            unknown.push(keys);
        })?;
        Ok(Self(config, unknown))
    }
}

fn path_keys(path: &serde_ignored::Path, out: &mut Vec<String>) {
    use serde_ignored::Path;
    match path {
        Path::Root => {}
        Path::Seq { parent, index } => {
            path_keys(parent, out);
            out.push(index.to_string());
        }
        Path::Map { parent, key } => {
            path_keys(parent, out);
            out.push(key.clone());
        }
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => path_keys(parent, out),
    }
}

/// Where the keys of `text` are: its syntax tree, parsed once. jsonc-parser's serde errors give a
/// key no place of its own.
struct Places<'a> {
    text: &'a str,
    root: Option<jsonc_parser::ast::Value<'a>>,
}

impl<'a> Places<'a> {
    fn new(text: &'a str) -> Self {
        let options = jsonc_parser::CollectOptions::default();
        let root = jsonc_parser::parse_to_ast(text, &options, &JSONC).ok();
        Self {
            text,
            root: root.and_then(|r| r.value),
        }
    }

    /// ` on line L column C`, from 1, of the key that `keys` lead to, or nothing.
    fn at(&self, keys: &[impl AsRef<str>]) -> String {
        use jsonc_parser::ast::Value as V;
        let mut value = self.root.as_ref();
        let mut start = None;
        for key in keys {
            let key = key.as_ref();
            value = match value {
                Some(V::Object(o)) => {
                    o.properties
                        .iter()
                        .find(|p| p.name.as_str() == key)
                        .map(|p| {
                            start = Some(p.range.start);
                            &p.value
                        })
                }
                Some(V::Array(a)) => key.parse().ok().and_then(|i: usize| a.elements.get(i)),
                _ => None,
            };
        }
        let (Some(start), Some(_)) = (start, value) else {
            return String::new();
        };
        let before = &self.text[..start];
        let line = before.matches('\n').count() + 1;
        let column = before[before.rfind('\n').map_or(0, |i| i + 1)..]
            .chars()
            .count()
            + 1;
        format!(" on line {line} column {column}")
    }
}

fn members(v: &impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(v) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// The flags a site's file spells another way (ADR 0039), each with the path of its key in the
/// site, whether that key is the flag's opposite (`"rewrite": false` is `--no-rewrite`), and the
/// key's name before 0.11. Config keys are positive and grouped, flags are what a command line
/// reads best: the capture method's flags sit in `capture` without their prefix.
const FLAG_KEYS: [(&str, &[&str], bool, &str); 7] = [
    ("attach", &["capture", "attach"], false, "attach"),
    ("launch", &["capture", "launch"], false, "launch"),
    (
        "user-data-dir",
        &["capture", "user-data-dir"],
        false,
        "user-data-dir",
    ),
    ("capture-url", &["capture", "url"], false, "capture-url"),
    ("capture-timeout", &["capture", "timeout"], false, "timeout"),
    ("no-xhr-header", &["xhr-header"], true, "no-xhr-header"),
    ("no-rewrite", &["rewrite"], true, "no-rewrite"),
];

/// `members` as the flags that set them.
fn flags(mut members: Map<String, Value>) -> Map<String, Value> {
    let mut capture = match members.remove("capture") {
        Some(Value::Object(capture)) => capture,
        _ => Map::new(),
    };
    for (flag, path, negated, _) in FLAG_KEYS {
        let [.., key] = path else { continue };
        let from = match path.len() {
            1 => &mut members,
            _ => &mut capture,
        };
        match (from.remove(*key), negated) {
            (Some(v), false) => {
                members.insert(flag.to_owned(), v);
            }
            (Some(Value::Bool(false)), true) => {
                members.insert(flag.to_owned(), Value::Bool(true));
            }
            _ => {}
        }
    }
    // What `capture` holds that no flag is: left to be reported as unknown, by its own name.
    members.extend(capture);
    members
}

/// [`flags`] the other way: the keys of a site's file for the flags a run was given.
fn unflag(mut site: Map<String, Value>) -> Map<String, Value> {
    let mut capture = Map::new();
    for (flag, path, negated, _) in FLAG_KEYS {
        let Some(v) = site.remove(flag) else { continue };
        let [.., key] = path else { continue };
        match (negated, path.len()) {
            (true, _) => site.insert((*key).to_owned(), Value::Bool(false)),
            (false, 1) => site.insert((*key).to_owned(), v),
            (false, _) => capture.insert((*key).to_owned(), v),
        };
    }
    if !capture.is_empty() {
        site.insert("capture".to_owned(), Value::Object(capture));
    }
    site
}

/// Where the flag `flag` is in a site: the names to follow from the site's object, for a message
/// that says where a value is.
fn key_path(flag: &str) -> Vec<&str> {
    match FLAG_KEYS.iter().find(|(f, ..)| *f == flag) {
        Some((_, path, ..)) => path.to_vec(),
        None => vec![flag],
    }
}

/// [`key_path`] as the key a site's file writes: `capture.attach`.
fn key_name(flag: &str) -> String {
    key_path(flag).join(".")
}

/// The longest id.
pub const ID_MAX: usize = 64;

/// The one rule for the ids that name things: a site in the config file, which is also the name of
/// its shim, and an entry of the web catalog, whose id goes into every tool description that lists
/// it (ADR 0039). Lowercase ASCII letters, digits, `-` and `_`, starting with a letter or a digit,
/// at most [`ID_MAX`] characters, and not starting with `ssoxy` (a binary started under its own
/// name is no shim). A hyphen is allowed so a command's name (`docker-compose`) fits; the ids ssoxy
/// ships use `_`, as every other name it writes does.
pub fn check_id(id: &str) -> Result<()> {
    let ok = id.len() <= ID_MAX
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'));
    if !ok || id.starts_with("ssoxy") {
        bail!(
            "an id is lowercase letters, digits, `-` and `_`, starting with a letter or a digit, \
             at most {ID_MAX} characters, and not starting with ssoxy: {id:?} is not"
        );
    }
    Ok(())
}

/// [`check_id`] for the name of a site in the config file, which is also its shim's: not
/// `config`, which `ssoxy mcp` reads as its own subcommand where it takes a site.
pub fn check_site_name(name: &str) -> Result<()> {
    if name == "config" {
        bail!("a site can't be named config: `ssoxy mcp config` is a command, not a site");
    }
    check_id(name)
}

/// The subcommands that take a site's name where they take the URL.
const BY_SITE: [&str; 4] = ["run", "mcp", "request", "cookies"];

/// Flags that exclude each other: the one typed wins over the other in the file.
const EITHER: [[&str; 2]; 2] = [["attach", "launch"], ["mcp", "no-rewrite"]];

/// The arguments for the binary `own` to parse: the process's own, the `run` a shim stands for when
/// started under a shim's name, and in either, a site's settings where a site's name stands in for
/// the URL. `cli` is the binary's parser, for which flags each subcommand takes. Exits with an
/// error when the config file or a shim is broken: 70, with the message on stderr and, when the
/// command line asks for `--json`, the failure's envelope on stdout (ADR 0038). Call it first in
/// `main`, before any thread starts.
pub fn argv(own: &str, cli: fn() -> clap::Command) -> Vec<OsString> {
    let started = crate::shim::argv(own);
    // Whether `--json` was typed: a shim that can't start has no such arguments, they are its tool's.
    let json = started
        .as_ref()
        .is_ok_and(|(args, _)| crate::output::json_asked(args));
    let args = started.and_then(|(args, config)| {
        // Only these and shims read the file: a broken one leaves `--help` and `shim` working.
        let sub = args.get(1).and_then(|a| a.to_str());
        if !sub.is_some_and(|s| BY_SITE.contains(&s)) {
            return Ok(args);
        }
        let config = match (config, config_file()?) {
            (Some(config), _) => config,
            (None, Some(file)) => Config::load(&file)?,
            // No home directory: a URL still works.
            (None, None) => Config::default(),
        };
        let expanded = expand(own, &cli(), args, &config);
        // The relay of ADR 0084 started this process with what it had already said.
        if expanded.as_ref().map_or(true, |args| !quiet(args)) && !crate::reload::said_warnings() {
            config.warn();
        }
        expanded
    });
    args.unwrap_or_else(|e: anyhow::Error| {
        let error =
            serde_json::json!({"code": crate::code::Code::Other, "message": format!("{e:#}")});
        crate::output::emit_error(crate::output::Json { json }, &error, &[]);
        crate::eprintln!("ssoxy: {e:#}");
        std::process::exit(70);
    })
}

/// Whether the run `args` prints only errors: `--quiet` before any `--`, or a `SSOXY_QUIET` that
/// isn't false, as `--quiet`'s parser reads it.
fn quiet(args: &[OsString]) -> bool {
    let quiet = std::env::var("SSOXY_QUIET").map(|v| v.to_ascii_lowercase());
    let off = ["", "n", "no", "f", "false", "off", "0"];
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--quiet")
        || quiet.is_ok_and(|v| !off.contains(&v.as_str()))
}

/// The value of the environment variable `var` if it is set, an empty one included: a flag whose
/// variable is set is not given the file's setting, and the flag's parser reads the variable (and
/// refuses an empty one). [`expand`] and the dashboard ask the same way.
pub fn env_value(var: impl AsRef<std::ffi::OsStr>) -> Option<String> {
    std::env::var_os(var).map(|v| v.to_string_lossy().into_owned())
}

/// Whether `config` would be accepted by the commands that read it: the site called `only`, or
/// every site and `ssoxy web`'s own `method`, `browser` and `render` for `None`, each with every subcommand
/// that takes a site's name (the same [`expand`] they run). For a program that changes the file
/// and must refuse what the commands would refuse when they run. `cli` is the binary's parser.
pub fn check(own: &str, cli: &clap::Command, config: &Config, only: Option<&str>) -> Result<()> {
    for name in config
        .sites
        .keys()
        .filter(|n| only.is_none_or(|o| o == n.as_str()))
    {
        for sub in BY_SITE {
            let args = vec![own.into(), sub.into(), name.into()];
            expand(own, cli, args, config)?;
        }
    }
    let Some(web) = config.web.as_ref().filter(|_| only.is_none()) else {
        return Ok(());
    };
    // As for a site, the top-level browser is for the methods that need one.
    let method = config.web_method();
    let browser = match (web.browser, method) {
        (Some(b), _) => Some(b.0),
        (None, Method::Extension) => None,
        (None, _) => config.browser.map(|b| b.0),
    };
    if let Some(b) = browser.filter(|b| method.refused_browsers().contains(b)) {
        bail!(
            "{}: `web` reads pages with the {} method, which doesn't take the browser {}",
            config.path.display(),
            method.id(),
            b.id()
        );
    }
    Ok(())
}

/// `args` with the settings of `config` that the subcommand has flags for: a site's when its name
/// stands where the URL goes, else the defaults. A setting goes before the user's arguments and only
/// when they don't give the flag, or set its environment variable. A site's `command` follows when
/// no `--` does.
pub fn expand(
    own: &str,
    cli: &clap::Command,
    args: Vec<OsString>,
    config: &Config,
) -> Result<Vec<OsString>> {
    let Some(sub) = args.get(1).and_then(|a| a.to_str()) else {
        return Ok(args);
    };
    let Some(cmd) = cli.find_subcommand(sub).filter(|_| BY_SITE.contains(&sub)) else {
        return Ok(args);
    };
    let mut user = args[2..].to_vec();
    let end = user.iter().position(|a| a == "--").unwrap_or(user.len());
    let Some(at) = positional(cmd, &user[..end]) else {
        return Ok(args);
    };
    let first = user[at].to_string_lossy().into_owned();
    // `mcp config SITE`: the subcommand reads the site's name itself.
    if cmd.find_subcommand(&first).is_some() {
        return Ok(args);
    }
    let site = if first.contains("://") {
        None
    } else {
        let Some(site) = config.site(&first) else {
            let url = format!("give the URL, such as https://{first}");
            match config.path.as_os_str().is_empty() {
                true => bail!(
                    "no site named {first}: with no home directory, set SSOXY_CONFIG for the config \
                     file, or {url}"
                ),
                false => bail!(
                    "no site named {first} in {}: add it under \"sites\", or {url}",
                    config.path.display()
                ),
            }
        };
        Some(site)
    };
    let settings = config.settings(site.map(|(_, s)| s));
    let typed: Vec<&str> = user[..end].iter().filter_map(|a| a.to_str()).collect();
    let given: Vec<&str> = typed
        .iter()
        .filter_map(|a| a.strip_prefix("--"))
        .map(|a| a.split('=').next().unwrap_or(a))
        .collect();
    // The variables a typed `--env` sets, which the site's must not shadow: `run` checks every
    // `--env` for `{token}` and `{proxy}`, so a site's value that a typed one replaces would count.
    let typed_env: Vec<&str> = typed
        .iter()
        .zip(typed.iter().skip(1).map(Some).chain([None]))
        .filter_map(|(a, next)| match a.strip_prefix("--env") {
            Some("") => next.copied(),
            Some(rest) => rest.strip_prefix('='),
            None => None,
        })
        .filter_map(|kv| kv.split_once('=').map(|(k, _)| k))
        .collect();
    // Windows' variables ignore case.
    let shadowed = |key: &str| match cfg!(windows) {
        true => typed_env.iter().any(|k| k.eq_ignore_ascii_case(key)),
        false => typed_env.contains(&key),
    };
    let own_keys = site.map(|(_, s)| flags(members(s))).unwrap_or_default();
    // The method the run uses: typed, else the file's, else the default. The file's `method` is
    // checked below like any other value.
    let typed_method = typed
        .iter()
        .zip(typed.iter().skip(1).map(Some).chain([None]))
        .find_map(|(a, next)| match a.strip_prefix("--method") {
            Some("") => next.copied(),
            Some(rest) => rest.strip_prefix('='),
            None => None,
        });
    let method = typed_method
        .or(settings.get("method").and_then(Value::as_str))
        .and_then(|m| Method::from_str(m, true).ok())
        .unwrap_or_default();
    let places = Places::new(&config.text);
    let file = config.path.display();
    let mut out = args[..2].to_vec();
    for (flag, value) in &settings {
        let Some(arg) = cmd.get_arguments().find(|a| a.get_long() == Some(flag)) else {
            continue; // `url`, `command`, `shim`, and flags this subcommand lacks
        };
        let env = arg.get_env().is_some_and(|v| env_value(v).is_some());
        let excluded = EITHER.iter().any(|pair| {
            pair.contains(&flag.as_str()) && pair.iter().any(|f| f != flag && given.contains(f))
        });
        if env || excluded || (flag != "env" && given.contains(&flag.as_str())) {
            continue;
        }
        if !method.takes(flag) {
            let m = method.id();
            match site {
                // The top of the file sets it for the sites whose method takes it.
                Some((name, _)) if own_keys.contains_key(flag) => {
                    let key = key_name(flag);
                    let at = places.at(&[&["sites", name], key_path(flag).as_slice()].concat());
                    let hint = match typed_method.or(settings.get("method").and_then(Value::as_str))
                    {
                        // Sites written when `cookies` was the default on macOS and Linux.
                        None if Method::Cookies.takes(flag) => format!(
                            ". The default method is now extension (ADR 0027): set \"method\": \
                             \"cookies\" on the site to keep reading the cookie store, or remove \
                             \"{key}\" to use the extension"
                        ),
                        _ => String::new(),
                    };
                    bail!(
                        "{file}: the site {name} has \"{key}\"{at}, which the {m} method doesn't \
                         take{hint}"
                    )
                }
                _ => continue,
            }
        }
        // Checked here, or clap would name a flag the user never typed and not the file. The
        // capture method drives a browser's DevTools, which Firefox doesn't have, and the
        // extension runs in neither Firefox nor Vivaldi.
        let not = match flag.as_str() {
            "browser" => method.refused_browsers(),
            _ => &[],
        };
        let choices: Vec<_> = arg
            .get_possible_values()
            .into_iter()
            .filter(|c| !not.iter().any(|b| c.get_name() == b.id()))
            .collect();
        if let Value::String(s) = value
            && !choices.is_empty()
            && !choices.iter().any(|c| c.matches(s, false))
        {
            // The extension needs no browser, so the top's is only for the sites it suits.
            if method == Method::Extension && !own_keys.contains_key(flag) {
                continue;
            }
            let names: Vec<&str> = choices
                .iter()
                .filter(|c| !c.is_hide_set())
                .map(|c| c.get_name())
                .collect();
            let names = names.join(", ");
            let takes = match not.is_empty() {
                false => format!(
                    "`{own} {sub} --method {} --{flag}` takes {names}",
                    method.id()
                ),
                true => format!("`{own} {sub} --{flag}` takes {names}"),
            };
            let top = places.at(&[flag]);
            bail!(match site {
                Some((name, _)) if own_keys.contains_key(flag) => {
                    let at = places.at(&["sites", name, flag]);
                    format!("{file}: the site {name} has \"{flag}\": \"{s}\"{at}, but {takes}")
                }
                Some((name, _)) => format!(
                    "{file}: the site {name} gets \"{flag}\": \"{s}\"{top} from the top of the file, \
                     but {takes}: give the site its own \"{flag}\""
                ),
                None => format!(
                    "{file}: \"{flag}\": \"{s}\"{top} at the top of the file doesn't suit {own} \
                     {sub}: {takes}"
                ),
            });
        }
        let flag = format!("--{flag}");
        match value {
            Value::Bool(true) => out.push(flag.into()),
            Value::String(s) => out.extend([flag.into(), s.into()]),
            Value::Number(n) => out.extend([flag.into(), n.to_string().into()]),
            Value::Array(all) => {
                for v in all.iter().filter_map(Value::as_str) {
                    out.extend([flag.clone().into(), v.into()]);
                }
            }
            Value::Object(env) => {
                for (k, v) in env.iter().filter(|(k, _)| !shadowed(k)) {
                    let v = v.as_str().unwrap_or_default();
                    out.extend([flag.clone().into(), format!("{k}={v}").into()]);
                }
            }
            Value::Bool(false) | Value::Null => {}
        }
    }
    // The site's shim, if its command starts it, runs the real program: this is its run.
    let guard = crate::shim::GUARD;
    if let Some((name, s)) = site
        && s.shim
        && takes_command(cmd)
        && !shadowed(guard)
    {
        out.extend(["--env".into(), format!("{guard}={name}").into()]);
    }
    let command = site.filter(|_| end == user.len() && takes_command(cmd));
    if let Some((_, site)) = site {
        user[at] = site.url.clone().into();
    }
    out.extend(user);
    if let Some((name, site)) = command {
        out.push("--".into());
        out.extend(site.command(name).into_iter().map(Into::into));
    }
    Ok(out)
}

/// For ssoxy's tests, given its parser: every flag of `run` and `mcp` is a key of a site, so the
/// file can hold it (ADR 0015).
#[cfg(feature = "schema")]
pub fn check_cli(cli: &clap::Command) {
    let schema = schemars::schema_for!(Site);
    let keys = schema.get("properties").and_then(Value::as_object).unwrap();
    let capture = schemars::schema_for!(Capture);
    let capture = capture.get("properties").and_then(Value::as_object);
    let capture = capture.unwrap();
    fn each(cmd: &clap::Command, f: &mut impl FnMut(&clap::Command, &clap::Arg)) {
        for arg in cmd.get_arguments() {
            f(cmd, arg);
        }
        for sub in cmd.get_subcommands() {
            each(sub, f);
        }
    }
    each(cli, &mut |cmd, arg| {
        // `request` takes curl's flags, short ones included (ADR 0037).
        assert!(
            arg.get_short().is_none() || cmd.get_name() == "request",
            "`{} --{}` has a short flag",
            cmd.get_name(),
            arg.get_id()
        );
    });
    for cmd in cli.get_subcommands() {
        let name = cmd.get_name();
        if !["run", "mcp"].contains(&name) {
            continue;
        }
        for long in cmd.get_arguments().filter(|a| !a.is_hide_set()) {
            let Some(long) = long.get_long() else {
                continue;
            };
            // Only without SITE, so there is no site to hold it: `web.render` does.
            if (name, long) == ("mcp", "render") {
                continue;
            }
            let held = match key_path(long).as_slice() {
                [key] => keys.contains_key(*key),
                ["capture", key] => capture.contains_key(*key),
                _ => false,
            };
            assert!(held, "`{name} --{long}` has no key in a site");
        }
    }
}

/// Where the first positional argument of `cmd` is in `args`, which end before any `--`. A flag's
/// value, in the next argument, is not one: `-H 'A: b'` and `--header 'A: b'` are not the URL.
fn positional(cmd: &clap::Command, args: &[OsString]) -> Option<usize> {
    let takes = |is: &dyn Fn(&clap::Arg) -> bool| {
        cmd.get_arguments()
            .any(|x| is(x) && x.get_action().takes_values())
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].to_str()?;
        if let Some(long) = a.strip_prefix("--") {
            if !long.contains('=') && takes(&|x| x.get_long() == Some(long)) {
                i += 1;
            }
        } else if let Some(shorts) = a.strip_prefix('-').filter(|s| !s.is_empty()) {
            // `-iX POST`: the value is the rest of the cluster, or the next argument when a flag
            // that takes one ends it.
            let mut chars = shorts.chars();
            while let Some(c) = chars.next() {
                if takes(&|x| x.get_short() == Some(c)) {
                    i += usize::from(chars.as_str().is_empty());
                    break;
                }
            }
        } else {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether `cmd` takes a command after `--`, as `run` does.
fn takes_command(cmd: &clap::Command) -> bool {
    cmd.get_arguments().any(|a| a.is_last_set())
}

/// The site the `run` arguments in `m` stand for, as `run`'s parser `cmd` read them: each flag
/// given on the command line is the key of the same name.
pub fn site_from(cmd: &clap::Command, m: &clap::ArgMatches) -> Result<Site> {
    let mut site = Map::new();
    for arg in cmd.get_arguments() {
        let id = arg.get_id().as_str();
        if m.value_source(id) != Some(ValueSource::CommandLine) {
            continue;
        }
        let raw = m.get_raw(id).into_iter().flatten();
        let raw: Vec<String> = raw
            .map(|v| v.to_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| anyhow!("--{id} is not UTF-8"))?;
        let one = || Value::String(raw.first().cloned().unwrap_or_default());
        let (key, value) = match id {
            "target" => ("url", one()),
            "command" => {
                let mut command = raw.clone();
                if let Some(program) = command.first_mut() {
                    *program = saved_program(program)?;
                }
                ("command", command.into_iter().collect())
            }
            "env" => {
                let pairs = raw.iter().filter_map(|kv| kv.split_once('='));
                let env = pairs.map(|(k, v)| (k.to_owned(), Value::String(v.to_owned())));
                ("env", Value::Object(env.collect()))
            }
            _ => (
                id,
                match arg.get_action() {
                    clap::ArgAction::SetTrue => Value::Bool(true),
                    clap::ArgAction::Append => raw.iter().cloned().collect(),
                    _ => match (m.try_get_one::<u16>(id), m.try_get_one::<u64>(id)) {
                        (Ok(Some(n)), _) => (*n).into(),
                        (_, Ok(Some(n))) => (*n).into(),
                        _ => one(),
                    },
                },
            ),
        };
        // The flag's name: clap's id is the field's, `login_url` for `--login-url`.
        site.insert(key.replace('_', "-"), value);
    }
    let mut unknown = Vec::new();
    let site = serde_ignored::deserialize(Value::Object(unflag(site)), |path| {
        unknown.push(format!("--{path}"));
    });
    let site = site.map_err(|e| anyhow!("{e}"))?;
    if !unknown.is_empty() {
        unknown.sort(); // the same in every binary (see `Config::settings`)
        bail!("a site has no key for {}: leave it out", unknown.join(", "));
    }
    Ok(site)
}

/// The program `p`, typed in a `run`, as a site saves it. A path like `bin/tool` would name another
/// program in each directory the shim runs from: it is saved in full, or under `~/` when in the
/// home directory, so that the file serves every machine.
fn saved_program(p: &str) -> Result<String> {
    if home_relative(p).is_some() || Path::new(p).components().count() < 2 {
        return Ok(p.to_owned());
    }
    let full = std::path::absolute(p).context("finding the command's full path")?;
    let rest = dirs::home_dir().and_then(|h| Some(full.strip_prefix(h).ok()?.to_owned()));
    // Plain names only: `~/../x` is not in the home directory, so such a path stays in full.
    let parts = rest.as_ref().and_then(|rest| {
        let parts = rest.components().map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        });
        parts.collect::<Option<Vec<_>>>()
    });
    match parts {
        Some(parts) => Ok(format!("~/{}", parts.join("/"))),
        None => full
            .into_os_string()
            .into_string()
            .map_err(|p| anyhow!("{} is not UTF-8", Path::new(&p).display())),
    }
}

/// Change the config file at `path` with `change`, which edits its syntax tree, and write it when
/// `check` accepts what it now holds. Only what `change` touches differs: comments, order, layout
/// and line endings stay, and a change that changes nothing writes nothing. A new file, or one with
/// only comments, starts with `$schema`. Returns what the file now holds. Hold [`Paths::lock`]
/// around it.
pub fn update(
    path: &Path,
    change: impl FnOnce(&CstObject) -> Result<()>,
    check: impl FnOnce(&Config) -> Result<()>,
) -> Result<Config> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            resolve(path)?;
            None
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    // The file as it is: its own errors and unknown keys, and where they are, before the change's.
    if let Some(old) = &old {
        Config::read(path, old.clone())?.warn();
    }
    let (bom, text) = match &old {
        Some(old) => match old.strip_prefix('\u{feff}') {
            Some(text) => ("\u{feff}", text),
            None => ("", old.as_str()),
        },
        None => ("", ""),
    };
    let root = CstRootNode::parse(text, &JSONC)
        .map_err(|e| anyhow!("{}: {e}; fix it first", path.display()))?;
    let start = root.to_string();
    if root.value().is_none() {
        let schema = CstInputValue::String(SCHEMA_URL.to_owned());
        root.set_value(CstInputValue::Object(vec![("$schema".to_owned(), schema)]));
    }
    let Some(top) = root.object_value() else {
        bail!("{} holds no JSON object; fix it first", path.display());
    };
    let schema_only = root.to_string();
    change(&top)?;
    let mut new = root.to_string();
    if new == schema_only {
        new = start; // nothing changed: no `$schema` alone in a file that had nothing
    }
    if old.is_none() && !new.is_empty() && !new.ends_with('\n') {
        new.push('\n');
    }
    let new = format!("{bom}{new}");
    let config = Config::read(path, new.clone())
        .with_context(|| format!("the change would break {}", path.display()))?;
    check(&config)?;
    if old.as_deref().unwrap_or_default() != new {
        write(path, &new)?;
    }
    Ok(config)
}

/// Make the member `key` of `obj` hold `value`, touching only what differs: within an object,
/// members are matched by name, so each keeps its comments when others change.
pub fn set(obj: &CstObject, key: &str, value: &Value) {
    let Some(prop) = obj.get(key) else {
        obj.append(key, input(value));
        return;
    };
    if prop.to_serde_value().as_ref() == Some(value) {
        return;
    }
    match (prop.object_value(), value) {
        (Some(child), Value::Object(want)) => {
            let names = child
                .properties()
                .into_iter()
                .filter_map(|p| p.decoded_name());
            let gone: Vec<String> = names.filter(|n| !want.contains_key(n)).collect();
            for name in gone {
                unset(&child, &name);
            }
            for (k, v) in ordered(want) {
                set(&child, k, v);
            }
        }
        _ => prop.set_value(input(value)),
    }
}

/// Remove the member `key` of `obj`, with the lines right above it that hold only a comment. A
/// blank line stays, and so does a comment that ends the line of what comes before.
pub fn unset(obj: &CstObject, key: &str) {
    let Some(prop) = obj.get(key) else {
        return;
    };
    let mut before = prop.previous_siblings().collect::<Vec<_>>().into_iter();
    // The member's own line: its indentation, which goes with it.
    for node in before.by_ref() {
        match node {
            CstNode::Leaf(CstLeafNode::Whitespace(_)) => {}
            CstNode::Leaf(CstLeafNode::Newline(_)) => break,
            _ => return prop.remove(),
        }
    }
    // Then each line above, read backwards, with the newline before it: one goes only when that
    // newline shows it held nothing but a comment.
    let (mut doomed, mut line, mut comment) = (Vec::new(), Vec::new(), false);
    for node in before {
        match &node {
            CstNode::Leaf(CstLeafNode::Newline(_)) if comment => {
                line.push(node);
                doomed.append(&mut line);
                comment = false;
                continue;
            }
            CstNode::Leaf(CstLeafNode::Comment(_)) => comment = true,
            CstNode::Leaf(CstLeafNode::Whitespace(_)) => {}
            _ => break,
        }
        line.push(node);
    }
    for node in doomed {
        node.remove();
    }
    prop.remove();
}

fn input(v: &Value) -> CstInputValue {
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(input).collect()),
        Value::Object(o) => {
            CstInputValue::Object(ordered(o).map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

/// The members of `o` in the order an edit adds them, the same in every binary: `url` first, as a
/// person writes a site, then by name (see `Config::settings`).
fn ordered(o: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    let (url, mut rest): (Vec<_>, Vec<_>) = o.iter().partition(|(k, _)| *k == "url");
    rest.sort_by_key(|(k, _)| *k);
    url.into_iter().chain(rest)
}

/// Write `text` to `path`, or to the file it links to: a config file is often a link into a
/// dotfiles repository, which must stay a link. Written to a new file beside that one, with its
/// mode from the start, flushed to disk, and renamed over it, so a shim reading it at the same time
/// finds the old file or the new, never half of one, and a crash leaves one or the other.
fn write(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let file = resolve(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(link) = &file.foreign {
            bail!(
                "{} is a link that another user owns: ssoxy doesn't write through it",
                link.display()
            );
        }
        // Under sudo, a file root wrote over would no longer be the user's.
        if let Ok(meta) = std::fs::metadata(&file.path)
            && meta.uid() != euid()
        {
            bail!(
                "{} belongs to another user: ssoxy doesn't write it",
                file.path.display()
            );
        }
    }
    let file = file.path;
    let dir = file.parent().context("no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = file.file_name().context("no file name")?.to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    // A new file only: never one planted at that name, or a link there.
    open.write(true).create_new(true);
    #[cfg(unix)]
    let mode = std::fs::metadata(&file).ok().map(|m| m.permissions());
    #[cfg(unix)]
    if let Some(mode) = &mode {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        open.mode(mode.mode() & 0o7777);
    }
    let mut tmp_file = open
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    let written = (|| {
        // The mode `open` gave passed through the umask; the old file's is the one to keep.
        #[cfg(unix)]
        if let Some(mode) = mode {
            tmp_file.set_permissions(mode)?;
        }
        tmp_file.write_all(text.as_bytes())?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        std::fs::rename(&tmp, &file)
    })();
    written
        .inspect_err(|_| _ = std::fs::remove_file(&tmp))
        .with_context(|| format!("writing {}", file.display()))
}

#[cfg(unix)]
fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// A path with every link along it followed.
struct Resolved {
    /// The file the path names, which may not exist, with no link left in it.
    path: PathBuf,
    /// On Unix, the first link followed that neither the user ssoxy runs as nor root owns: whoever
    /// owns a link chooses which file a write lands in, say under sudo.
    #[cfg_attr(not(unix), allow(dead_code))]
    foreign: Option<PathBuf>,
}

/// `path` with every link along it followed, the directories' as well as the file's: dotfiles link
/// `~/.config/ssoxy` as often as the file. A link to nothing is an error, so that a missing
/// repository is not taken for no file, and no directory is made through it.
fn resolve(path: &Path) -> Result<Resolved> {
    use std::path::Component;
    // A full path as what starts it (a prefix, a root) and the names after it, last first.
    fn split(path: &Path) -> (PathBuf, Vec<OsString>) {
        let (root, names): (Vec<_>, Vec<_>) = path
            .components()
            .partition(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
        let names = names.iter().rev().map(|c| c.as_os_str().to_owned());
        (root.iter().collect(), names.collect())
    }
    let full = std::path::absolute(path).with_context(|| format!("finding {}", path.display()))?;
    let (mut done, mut rest) = split(&full);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut foreign = None;
    let mut hops = 0;
    while let Some(name) = rest.pop() {
        match name.to_str() {
            Some("..") => _ = done.pop(),
            Some(".") => {}
            _ => {
                let next = done.join(&name);
                let Ok(meta) = std::fs::symlink_metadata(&next) else {
                    // Missing, with no link in the way: the rest is what a write makes.
                    done = next;
                    done.extend(rest.iter().rev());
                    break;
                };
                if !meta.is_symlink() {
                    done = next;
                    continue;
                }
                hops += 1;
                if hops > 40 {
                    bail!("{} is a loop of links", path.display());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if foreign.is_none() && ![0, euid()].contains(&meta.uid()) {
                        foreign = Some(next.clone());
                    }
                }
                // shortcut: no owner check on Windows, where making a link takes Developer Mode or
                // an administrator; add one (GetSecurityInfo) if a config path outside the user's
                // profile is ever supported.
                let to = std::fs::read_link(&next)
                    .with_context(|| format!("reading the link {}", next.display()))?;
                if let Err(e) = std::fs::metadata(&next)
                    && e.kind() == std::io::ErrorKind::NotFound
                {
                    bail!(
                        "{} links to {}, which doesn't exist",
                        next.display(),
                        to.display()
                    );
                }
                // From its start again: the target may be relative, and hold links of its own.
                let (root, names) = split(&done.join(&to));
                done = root;
                rest.extend(names);
            }
        }
    }
    Ok(Resolved {
        path: done,
        foreign,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BrowserKind;

    const EDITED: &str = "// My ssoxy config, linked from dotfiles.\n{\n    \"$schema\": \"x\",\n    // Brave at home.\n    \"browser\": \"brave\",\n    \"sites\": {\n        // TeamCity at work.\n        \"teamcity\": {\n            \"url\": \"https://tc.example.org\", // the cloud one\n            \"env\": {\"TEAMCITY_URL\": \"{url}\"},\n        },\n    },\n}\n";

    fn edit(text: &str, change: impl FnOnce(&CstObject)) -> String {
        let root = CstRootNode::parse(text, &JSONC).unwrap();
        change(&root.object_value().unwrap());
        root.to_string()
    }

    #[test]
    fn an_edit_changes_only_its_member_and_keeps_comments_and_layout() {
        let out = edit(EDITED, |top| {
            let site = top.object_value("sites").unwrap();
            set(
                &site,
                "teamcity",
                &serde_json::json!({
                    "url": "https://tc.example.org",
                    "env": {"TEAMCITY_URL": "{url}", "TEAMCITY_TOKEN": "{token}"},
                    "shim": true,
                }),
            );
        });
        let want = "// My ssoxy config, linked from dotfiles.\n{\n    \"$schema\": \"x\",\n    // Brave at home.\n    \"browser\": \"brave\",\n    \"sites\": {\n        // TeamCity at work.\n        \"teamcity\": {\n            \"url\": \"https://tc.example.org\", // the cloud one\n            \"env\": {\n                \"TEAMCITY_URL\": \"{url}\",\n                \"TEAMCITY_TOKEN\": \"{token}\"\n            },\n            \"shim\": true,\n        },\n    },\n}\n";
        assert_eq!(out, want);
        // Setting what is there already changes nothing.
        let site = Config::parse(&out).unwrap();
        assert!(site.sites["teamcity"].shim);
        let again = edit(&out, |top| {
            let sites = top.object_value("sites").unwrap();
            set(
                &sites,
                "teamcity",
                &serde_json::to_value(&site.sites["teamcity"]).unwrap(),
            );
        });
        assert_eq!(again, out);
        // Removing a member takes the comment lines above it along, and nothing else.
        let out = edit(EDITED, |top| unset(top, "browser"));
        let want = EDITED.replace("    // Brave at home.\n    \"browser\": \"brave\",\n", "");
        assert_eq!(out, want);
        let text = "{\n  \"a\": 1, // about a\n\n  // about the rest\n\n  // about b\n  // more\n  \"b\": 2\n}";
        let out = edit(text, |top| unset(top, "b"));
        assert_eq!(out, "{\n  \"a\": 1 // about a\n\n  // about the rest\n\n}");
    }

    #[test]
    fn comments_go_with_their_own_line_only() {
        // A comment that ends the line above stays, on an object's opening line too.
        let text = "{\n  \"browser\": \"chrome\", // work laptop\n  \"shim\": true\n}";
        let out = edit(text, |top| unset(top, "shim"));
        assert_eq!(out, "{\n  \"browser\": \"chrome\" // work laptop\n}");
        let text = "{ // note\n  \"shim\": true,\n  \"a\": 1\n}";
        let out = edit(text, |top| unset(top, "shim"));
        assert_eq!(out, "{ // note\n  \"a\": 1\n}");
        // A member `set` drops takes its comment lines along, as `unset` does.
        let text = "{\"s\": {\n    // about a\n    \"a\": 1,\n    \"b\": 2\n  }}";
        let out = edit(text, |top| set(top, "s", &serde_json::json!({"b": 2})));
        assert_eq!(out, "{\"s\": {\n    \"b\": 2\n  }}");
    }

    #[test]
    fn an_empty_file_or_one_with_a_bom_takes_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let site = serde_json::json!({"url": "https://a.test"});
        let add = |top: &CstObject| {
            set(&top.object_value_or_set("sites"), "a", &site);
            Ok(())
        };
        // Nothing to change: no file appears.
        update(&path, |_| Ok(()), |_| Ok(())).unwrap();
        assert!(!path.exists());
        for (before, starts) in [
            ("", "{\n  \"$schema\""),
            ("// mine\n", "// mine\n{\n  \"$schema\""),
            ("\u{feff}{\r\n}\r\n", "\u{feff}{\r\n  \"sites\""),
        ] {
            std::fs::write(&path, before).unwrap();
            let config = update(&path, add, |_| Ok(())).unwrap();
            assert_eq!(config.sites["a"].url, "https://a.test");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.starts_with(starts), "{before:?} became {text:?}");
            assert_eq!(
                Config::load(&path).unwrap().sites["a"].url,
                "https://a.test"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_write_keeps_the_file_s_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let add = |top: &CstObject| {
            set(top, "browser", &Value::String("brave".into()));
            Ok(())
        };
        update(&path, add, |_| Ok(())).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_command_s_program_is_a_name_a_full_path_or_under_home() {
        let parse = |program: &str| {
            let text = format!(
                "{{\"sites\": {{\"a\": {{\"url\": \"https://a.test\", \"command\": [{}, \"x\"]}}}}}}",
                serde_json::to_string(program).unwrap()
            );
            Config::parse(&text).map(|c| c.sites["a"].command.clone())
        };
        assert_eq!(parse("tool").unwrap(), ["tool", "x"]);
        let full = if cfg!(windows) {
            r"C:\tools\tool.exe"
        } else {
            "/usr/bin/tool"
        };
        assert_eq!(parse(full).unwrap(), [full, "x"]);
        // `~/` stays in the site, as `shim add` writes it back, and the command finds it at home.
        let home = dirs::home_dir().unwrap().join("bin").join("tool");
        assert_eq!(parse("~/bin/tool").unwrap(), ["~/bin/tool", "x"]);
        let site: Site = serde_json::from_value(serde_json::json!(
            {"url": "https://a.test", "command": ["~/bin/tool", "x"]}
        ))
        .unwrap();
        assert_eq!(site.command("a"), [home.to_str().unwrap(), "x"]);
        if cfg!(windows) {
            assert_eq!(parse(r"~\bin\tool").unwrap(), [r"~\bin\tool", "x"]);
        }
        for relative in ["bin/tool", "./tool", "../tool"] {
            let e = format!("{:#}", parse(relative).unwrap_err());
            assert!(
                e.contains("is a relative path") && e.contains("column 55"),
                "{e}"
            );
        }
        // `shim add` saves a program in the home directory under `~/`, for every machine.
        assert_eq!(saved_program(home.to_str().unwrap()).unwrap(), "~/bin/tool");
        assert_eq!(saved_program("~/bin/tool").unwrap(), "~/bin/tool");
        assert_eq!(saved_program("tool").unwrap(), "tool");
        // A path that leaves the home directory is not saved under `~/`.
        let out = dirs::home_dir()
            .unwrap()
            .join("..")
            .join("other")
            .join("tool");
        let saved = saved_program(out.to_str().unwrap()).unwrap();
        assert!(!saved.starts_with('~'), "{saved}");
    }

    #[test]
    fn crlf_and_tabs_stay_in_what_an_edit_adds() {
        let text =
            "{\r\n\t\"sites\": {\r\n\t\t\"a\": {\"url\": \"https://a.test\"}\r\n\t}\r\n}\r\n";
        let out = edit(text, |top| {
            let sites = top.object_value("sites").unwrap();
            set(
                &sites,
                "b",
                &serde_json::json!({"url": "https://b.test", "shim": true}),
            );
        });
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "LF only where CRLF was: {out:?}"
        );
        assert!(out.contains("\r\n\t\t\"b\": {\r\n\t\t\t\"url\""), "{out:?}");
    }

    #[test]
    fn a_new_file_names_the_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ssoxy").join(FILE);
        let site = serde_json::json!({"url": "https://a.test", "shim": true});
        update(
            &path,
            |top| {
                set(&top.object_value_or_set("sites"), "a", &site);
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\n  \"$schema\": \"{SCHEMA_URL}\",\n  \"sites\": {{\n    \"a\": {{\n      \
                 \"url\": \"https://a.test\",\n      \"shim\": true\n    }}\n  }}\n}}\n"
            )
        );
        assert!(Config::load(&path).unwrap().sites["a"].shim);
    }

    #[test]
    fn a_write_goes_through_a_link_and_a_refused_change_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        std::fs::create_dir(&dotfiles).unwrap();
        let real = dotfiles.join(FILE);
        std::fs::write(&real, EDITED).unwrap();
        let link = dir.path().join(FILE);
        #[cfg(unix)]
        std::os::unix::fs::symlink("dotfiles/config.jsonc", &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_file(r"dotfiles\config.jsonc", &link) {
            eprintln!("no file links here (Developer Mode is off): {e}");
            return;
        }
        let shim = |top: &CstObject| {
            let site = top
                .object_value("sites")
                .unwrap()
                .object_value("teamcity")
                .unwrap();
            set(&site, "shim", &Value::Bool(true));
            Ok(())
        };
        let refused = update(&link, shim, |_| bail!("no"));
        assert!(refused.is_err());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), EDITED);
        update(&link, shim, |_| Ok(())).unwrap();
        assert!(
            std::fs::symlink_metadata(&link).unwrap().is_symlink(),
            "still a link"
        );
        let text = std::fs::read_to_string(&real).unwrap();
        assert!(text.contains("\"shim\": true") && text.contains("// TeamCity at work."));
        let files: Vec<_> = std::fs::read_dir(&dotfiles).unwrap().collect();
        assert_eq!(files.len(), 1, "no temporary file left behind");
    }

    #[test]
    fn typos_and_wrong_values_say_where() {
        // An unknown key is skipped with a warning that says where: the file may be shared with a
        // newer ssoxy.
        let text = "{\n  \"sites\": {\n    \"a\": {\"url\": \"https://a.test\", \"browsr\": \"brave\"}\n  },\n  \"new\": [1]\n}";
        let config = Config::parse(text).unwrap();
        assert_eq!(config.sites["a"].url, "https://a.test");
        assert_eq!(
            config.warnings,
            [
                "unknown key `sites.a.browsr` on line 3 column 36, skipped: a typo, or a key from a \
                 newer ssoxy",
                "unknown key `new` on line 5 column 3, skipped: a typo, or a key from a newer ssoxy",
            ]
        );
        // A wrong value is pointed at where it is, not at the object around it.
        let e = Config::parse("{\n  \"browser\": \"brve\"\n}")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("unknown value `brve`, expected one of chrome,")
                && e.contains("line 2 column 14"),
            "{e}"
        );
        let e = Config::parse("{\"sites\": {\"a\": {\"url\": \"a.test\"}}}").unwrap_err();
        assert!(e.to_string().contains("such as https://a.test"), "{e}");
        assert!(e.to_string().contains("column 25"), "{e}");
        let text = "{\"sites\": {\"a\": {\"url\": \"https://a.test\", \"login-url\": \"nope\"}}}";
        let e = Config::parse(text).unwrap_err().to_string();
        assert!(
            e.contains("nope is not a URL") && e.contains("column 56"),
            "{e}"
        );
        // A value of the wrong type.
        let text = "{\"sites\": {\"a\": {\"url\": \"https://a.test\",
  \"port\": \"x\"}}}";
        let e = Config::parse(text).unwrap_err().to_string();
        assert!(e.contains("line 2"), "{e}");
        // A name `--env` can't set, at its object: jsonc-parser places a key's error there.
        let text = "{\"sites\": {\"a\": {\"url\": \"https://a.test\",\n  \"env\": {\"\": \"x\"}}}}";
        let e = Config::parse(text).unwrap_err().to_string();
        assert!(
            e.contains("\"\" can't name a variable") && e.contains("line 2 column 10"),
            "{e}"
        );
        // A site's name that is no command's, which a shim would need.
        for name in ["ssoxy-a", "-a", ".a"] {
            let text = format!("{{\n\"sites\": {{\"{name}\": {{\"url\": \"https://a.test\"}}}}}}");
            let e = format!("{:#}", Config::parse(&text).unwrap_err());
            assert!(
                e.starts_with(&format!("site \"{name}\" on line 2 column 11: ")),
                "{e}"
            );
        }
        // `ssoxy mcp config` is a command where `mcp` takes a site, so no site can have its name.
        let text = "{\n\"sites\": {\"config\": {\"url\": \"https://a.test\"}}}";
        let e = format!("{:#}", Config::parse(text).unwrap_err());
        assert!(
            e.contains("a site can't be named config") && e.contains("line 2"),
            "{e}"
        );
        assert!(
            Config::parse("").unwrap().sites.is_empty(),
            "an empty file is no config"
        );
        assert!(Config::parse("{'a': 1}").is_err(), "JSONC, not JSON5");
    }

    #[test]
    fn errors_in_the_file_as_it_is_name_it_and_not_the_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, "{\n  \"browser\": \"brve\"\n}").unwrap();
        let e = update(&path, |_| Ok(()), |_| Ok(())).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.starts_with(&format!("{}: ", path.display())) && e.contains("line 2 column 14"),
            "{e}"
        );
        assert!(!e.contains("change"), "{e}");
    }

    #[test]
    fn a_link_to_nothing_is_an_error_and_makes_no_directory() {
        let dir = tempfile::tempdir().unwrap();
        // `~/.config/ssoxy` linked into a dotfiles checkout that isn't there.
        let gone = dir.path().join("dotfiles").join("ssoxy");
        let link = dir.path().join("ssoxy");
        if let Err(e) = dir_link(&gone, &link) {
            eprintln!("no directory links here (Developer Mode is off): {e}");
            return;
        }
        let path = link.join(FILE);
        // The link's own path, which macOS may spell through /private.
        let dangling = |e: anyhow::Error| {
            let e = e.to_string();
            let want = format!("ssoxy links to {}, which doesn't exist", gone.display());
            assert!(e.ends_with(&want), "{e}");
        };
        let why = Config::load(&path).unwrap_err();
        // What a screen says of it, too.
        dangling(anyhow::Error::msg(Config::unreadable(&path, &why)));
        dangling(why);
        let add = |top: &CstObject| {
            set(top, "browser", &Value::String("brave".into()));
            Ok(())
        };
        dangling(update(&path, add, |_| Ok(())).unwrap_err());
        dangling(write(&path, "{}").unwrap_err());
        assert!(
            !dir.path().join("dotfiles").exists(),
            "made through the link"
        );

        // Once the checkout is there, a write goes into it, through the directory's link.
        std::fs::create_dir_all(&gone).unwrap();
        update(&path, add, |_| Ok(())).unwrap();
        assert!(gone.join(FILE).is_file());
        assert!(Config::load(&path).unwrap().found);
        // No file at all is no config.
        let none = Config::load(&dir.path().join("none").join(FILE)).unwrap();
        assert!(!none.found && none.sites.is_empty());
    }

    /// A link at `link` to the directory `to`, which may not exist.
    fn dir_link(to: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, link);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(to, link);
    }

    /// The schema editors use is the one these types make. `SSOXY_WRITE_SCHEMA=1` writes it.
    #[cfg(feature = "schema")]
    #[test]
    fn the_schema_file_is_up_to_date() {
        use schemars::transform::{RecursiveTransform, Transform};
        // Doc comments wrap at 100 columns; editors show a description as one paragraph. And
        // `writeOnly`, from `skip_serializing`, would tell editors something untrue: ssoxy only reads
        // `$schema` and `sites` through serde (edits go through the CST).
        fn tidy(schema: &mut schemars::Schema) {
            if let Some(obj) = schema.as_object_mut() {
                obj.remove("writeOnly");
                if let Some(serde_json::Value::String(text)) = obj.get_mut("description") {
                    *text = text
                        .replace("\n\n", "\u{0}")
                        .replace('\n', " ")
                        .replace('\u{0}', "\n\n");
                }
            }
        }
        let mut schema = schemars::generate::SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<Config>();
        RecursiveTransform(tidy).transform(&mut schema);
        // By name: a workspace build turns on serde_json's `preserve_order` (see
        // `Config::settings`), which would give the fields' order instead.
        let mut schema = serde_json::to_value(&schema).unwrap();
        schema.sort_all_objects();
        let json = serde_json::to_string_pretty(&schema).unwrap() + "\n";
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/config.schema.json");
        if std::env::var_os("SSOXY_WRITE_SCHEMA").is_some() {
            std::fs::write(&file, &json).unwrap();
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed.replace("\r\n", "\n") == json,
            "schema/config.schema.json is out of date: run `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema`"
        );
    }

    #[test]
    fn check_refuses_what_the_commands_refuse_when_they_run() {
        let read = |text: &str| Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let refused = |text: &str| {
            check("ssoxy", &cli(), &read(text), None)
                .unwrap_err()
                .to_string()
        };
        let accepted = |text: &str| check("ssoxy", &cli(), &read(text), None).unwrap();
        // The extension runs in neither Vivaldi nor Firefox: a site's own, or the top's.
        assert!(
            refused(r#"{"sites":{"a":{"url":"https://a.test","browser":"vivaldi"}}}"#)
                .contains("vivaldi")
        );
        assert!(
            refused(r#"{"sites":{"a":{"url":"https://a.test","method":"extension","browser":"firefox"}}}"#)
                .contains("firefox")
        );
        // The top's browser is for the sites it suits: the extension needs none.
        accepted(r#"{"browser":"firefox","sites":{"a":{"url":"https://a.test"}}}"#);
        // Capture drives DevTools, which Firefox lacks, even when the site gets it from the top.
        assert!(
            refused(
                r#"{"browser":"firefox","sites":{"a":{"url":"https://a.test","method":"capture"}}}"#
            )
            .contains("gets \"browser\": \"firefox\"")
        );
        // A key only another method takes.
        assert!(
            refused(r#"{"sites":{"a":{"url":"https://a.test","profile":"Default"}}}"#)
                .contains("profile")
        );
        accepted(
            r#"{"sites":{"a":{"url":"https://a.test","method":"cookies","browser":"firefox","profile":"x"}}}"#,
        );
        // `ssoxy web`: its own method and browser, with the top's browser where it needs one.
        assert!(refused(r#"{"web":{"method":"extension","browser":"firefox"}}"#).contains("`web`"));
        assert!(refused(r#"{"browser":"firefox","web":{"method":"capture"}}"#).contains("capture"));
        accepted(r#"{"browser":"firefox","web":{"method":"extension"}}"#);
        accepted(r#"{"browser":"firefox","web":{"method":"cookies"}}"#);
        // `web.render` is the browser ssoxy starts, with every method: the session's is another
        // matter, and Firefox can't be driven, so it is never the one that loads the pages.
        accepted(r#"{"web":{"method":"extension","render":"brave"}}"#);
        accepted(r#"{"web":{"render":"brave"}}"#);
        accepted(r#"{"method":"cookies","web":{"render":"brave"}}"#);
        accepted(r#"{"web":{"method":"capture","browser":"chrome","render":"brave"}}"#);
        accepted(r#"{"browser":"firefox","web":{"method":"cookies","render":"brave"}}"#);
        accepted(r#"{}"#);
    }

    #[test]
    fn an_empty_environment_variable_counts_as_set_like_the_flags_do() {
        // SAFETY: a variable of this test alone.
        unsafe { std::env::set_var("SSOXY_TEST_EMPTY_VAR", "") };
        assert_eq!(env_value("SSOXY_TEST_EMPTY_VAR").as_deref(), Some(""));
        assert_eq!(env_value("SSOXY_TEST_UNSET_VAR"), None);
    }

    #[test]
    fn choices_are_the_names_the_flags_take() {
        for b in Browser::value_variants() {
            let json = serde_json::to_value(Choice(*b)).unwrap();
            assert_eq!(json, b.id());
            assert_eq!(
                serde_json::from_value::<Choice<Browser>>(json).unwrap().0,
                *b
            );
        }
    }

    /// A parser with `run` and `mcp` as ssoxy's.
    fn cli() -> clap::Command {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            command: Sub,
        }
        #[derive(clap::Subcommand)]
        #[allow(clippy::large_enum_variant)] // one value, in a test
        enum Sub {
            Run {
                #[command(flatten)]
                run: crate::config::RunArgs,
                #[arg(long, value_enum)]
                method: Option<Method>,
                #[arg(long, value_enum)]
                browser: Option<Browser>,
                #[arg(long)]
                profile: Option<String>,
                #[arg(long)]
                attach: bool,
            },
            Mcp(crate::bridge::McpArgs),
            Shim,
        }
        <Cli as clap::CommandFactory>::command()
    }

    fn strings(s: &[&str]) -> Vec<OsString> {
        s.iter().map(Into::into).collect()
    }

    #[test]
    fn a_site_s_name_stands_for_its_url_and_settings() {
        let config = Config::parse(
            r#"{
              "browser": "brave", "notify": "never",
              "sites": {
                "tc": {"url": "https://tc.test", "method": "cookies", "browser": "edge",
                       "env": {"T": "{token}", "U": "{url}"}, "login-url": "https://tc.test/login",
                       "port": 8080, "command": ["teamcity", "--x"]},
                "mcp": {"url": "https://mcp.test/mcp", "env": {"T": "{token}"}}
              }
            }"#,
        )
        .unwrap();
        let run = |args: &[&str]| expand("ssoxy", &cli(), strings(args), &config);
        // SSOXY_NOTIFY may be set where the tests run; it wins over the file.
        let notify: &[&str] = match std::env::var_os("SSOXY_NOTIFY") {
            Some(_) => &[],
            None => &["--notify", "never"],
        };
        let want = |rest: &[&str]| {
            // By name, a site's own value in its default's place.
            let mut w = strings(&["ssoxy", "run", "--browser", "edge"]);
            w.extend(strings(&["--env", "T={token}", "--env", "U={url}"]));
            w.extend(strings(&["--login-url", "https://tc.test/login"]));
            w.extend(strings(&["--method", "cookies"]));
            w.extend(strings(notify));
            w.extend(strings(&["--port", "8080"]));
            w.extend(strings(rest));
            w
        };
        assert_eq!(
            run(&["ssoxy", "run", "tc"]).unwrap(),
            want(&["https://tc.test", "--", "teamcity", "--x"])
        );
        // The user's flags win, a variable they set replaces the site's (which `run` would still
        // count as giving the command the token), and their command replaces the site's.
        let user = ["--browser", "chrome", "tc", "--env", "T=x", "--", "other"];
        let got = run(&[&["ssoxy", "run"][..], &user].concat()).unwrap();
        let mut w = want(&[
            "--browser",
            "chrome",
            "https://tc.test",
            "--env",
            "T=x",
            "--",
            "other",
        ]);
        w.drain(2..6);
        assert_eq!(got, w);
        let got = run(&["ssoxy", "run", "tc", "--env=U=y"]).unwrap();
        assert!(got.contains(&"T={token}".into()) && !got.contains(&"U={url}".into()));
        // On Windows, whose variables ignore case, in any case.
        let got = run(&["ssoxy", "run", "tc", "--env", "t=x"]).unwrap();
        assert_eq!(got.contains(&"T={token}".into()), !cfg!(windows), "{got:?}");

        // `mcp` has no `--env` or `--browser` and takes the rest; a URL gets the defaults.
        let got = run(&["ssoxy", "mcp", "mcp"]).unwrap();
        let mut w = strings(&["ssoxy", "mcp"]);
        w.extend(strings(notify));
        w.extend(strings(&["https://mcp.test/mcp"]));
        assert_eq!(got, w);
        let got = run(&[
            "ssoxy",
            "run",
            "https://x.test",
            "--method",
            "cookies",
            "--",
            "c",
        ]);
        let mut w = strings(&["ssoxy", "run", "--browser", "brave"]);
        w.extend(strings(notify));
        w.extend(strings(&[
            "https://x.test",
            "--method",
            "cookies",
            "--",
            "c",
        ]));
        let got = got.unwrap();
        assert_eq!(got, w);

        // Other subcommands are left alone.
        let shim = strings(&["ssoxy", "shim", "tc"]);
        assert_eq!(
            expand("ssoxy", &cli(), shim.clone(), &config).unwrap(),
            shim
        );
        let missing = run(&["ssoxy", "run", "nope"]).unwrap_err().to_string();
        assert!(missing.contains("no site named nope"), "{missing}");
    }

    #[test]
    fn a_run_of_a_shim_s_site_runs_the_real_program_and_not_the_shim() {
        let config = Config::parse(
            r#"{"sites": {"tc": {"url": "https://tc.test", "shim": true},
                          "jira": {"url": "https://jira.test"}}}"#,
        )
        .unwrap();
        let run = |args: &[&str]| expand("ssoxy", &cli(), strings(args), &config).unwrap();
        let guard = OsString::from("SSOXY_SHIM=tc");
        // Its command is the shim's name: met again under SSOXY_SHIM, the shim runs the real one.
        let got = run(&["ssoxy", "run", "tc"]);
        let at = got.iter().position(|a| *a == guard).expect("SSOXY_SHIM=tc");
        assert_eq!(got[at - 1], "--env");
        assert!(
            got.ends_with(&strings(&["https://tc.test", "--", "tc"])),
            "{got:?}"
        );
        // Not twice for the shim's own run, nor for another site, nor for `mcp`.
        let own = run(&["ssoxy", "run", "tc", "--env", "SSOXY_SHIM=tc", "--", "tc"]);
        assert_eq!(own.iter().filter(|a| **a == guard).count(), 1, "{own:?}");
        assert!(!run(&["ssoxy", "run", "jira"]).contains(&"--env".into()));
        assert!(!run(&["ssoxy", "mcp", "tc"]).contains(&guard));
    }

    #[test]
    fn a_value_the_subcommand_refuses_names_the_file_and_a_typed_flag_wins() {
        use clap::{Arg, ArgAction};
        let run = clap::Command::new("run")
            .arg(Arg::new("target"))
            .arg(
                Arg::new("browser")
                    .long("browser")
                    .value_parser(["chrome", "edge"]),
            )
            .arg(Arg::new("attach").long("attach").action(ArgAction::SetTrue))
            .arg(Arg::new("launch").long("launch").action(ArgAction::SetTrue))
            .arg(Arg::new("command").last(true).num_args(1..));
        let cli = clap::Command::new("ssoxy").subcommand(run);
        let text = "{\"browser\": \"firefox\",\n \"sites\": {\"a\": {\"url\": \"https://a.test\", \"capture\": {\"attach\": true},\n  \"browser\": \"chrome\"},\n \"b\": {\"url\": \"https://b.test\"}}, \"method\": \"capture\"}";
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let expand = |args: &[&str]| expand("ssoxy", &cli, strings(args), &config);
        let e = expand(&["ssoxy", "run", "b"]).unwrap_err().to_string();
        assert_eq!(
            e,
            "config.jsonc: the site b gets \"browser\": \"firefox\" on line 1 column 2 from the top \
             of the file, but `ssoxy run --method capture --browser` takes chrome, edge: give the \
             site its own \"browser\""
        );
        let e = expand(&["ssoxy", "run", "https://c.test"])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("\"firefox\" on line 1 column 2 at the top"),
            "{e}"
        );
        let chrome = Config::read(
            Path::new("config.jsonc"),
            text.replace("\"chrome\"", "\"brave\""),
        )
        .unwrap();
        let e = super::expand("ssoxy", &cli, strings(&["ssoxy", "run", "a"]), &chrome);
        assert!(
            e.unwrap_err()
                .to_string()
                .contains("\"brave\" on line 3 column 3, but"),
            "the site's own"
        );
        let got = expand(&["ssoxy", "run", "a", "--browser", "edge"]).unwrap();
        assert_eq!(
            got,
            strings(&[
                "ssoxy",
                "run",
                "--attach",
                "https://a.test",
                "--browser",
                "edge",
                "--",
                "a"
            ])
        );
        let got = expand(&["ssoxy", "run", "--launch", "a", "--browser", "edge"]).unwrap();
        assert_eq!(
            got,
            strings(&[
                "ssoxy",
                "run",
                "--launch",
                "https://a.test",
                "--browser",
                "edge",
                "--",
                "a"
            ])
        );
    }

    #[test]
    fn a_key_the_method_doesn_t_take_is_an_error_on_the_site_and_skipped_from_the_top() {
        let text = "{\"browser\": \"firefox\",\n \"sites\": {\"cap\": {\"url\": \"https://a.test\", \"method\": \"capture\"},\n \"ext\": {\"url\": \"https://b.test\", \"method\": \"extension\"},\n \"own\": {\"url\": \"https://c.test\", \"method\": \"extension\", \"profile\": \"P\"}}}";
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let expand = |args: &[&str]| expand("ssoxy", &cli(), strings(args), &config);
        // Capture can't drive the Firefox the top gives: the error says where it comes from.
        let e = expand(&["ssoxy", "run", "cap"]).unwrap_err().to_string();
        assert!(
            e.starts_with(
                "config.jsonc: the site cap gets \"browser\": \"firefox\" on line 1 column 2 from \
                 the top of the file, but `ssoxy run --method capture --browser` takes chrome,"
            ),
            "{e}"
        );
        // The extension doesn't run in the Firefox the top gives: that is for the other sites.
        let got = expand(&["ssoxy", "run", "ext"]).unwrap();
        assert!(!got.iter().any(|a| a == "--browser"), "{got:?}");
        // Typed, the method decides whether the top's applies.
        let got = expand(&["ssoxy", "run", "ext", "--method", "cookies"]).unwrap();
        assert!(
            got.windows(2).any(|w| w == ["--browser", "firefox"]),
            "{got:?}"
        );
        // A site's own key its method doesn't take is a mistake in the file.
        let e = expand(&["ssoxy", "run", "own"]).unwrap_err().to_string();
        assert!(
            e.starts_with("config.jsonc: the site own has \"profile\" on line 4")
                && e.ends_with("which the extension method doesn't take"),
            "{e}"
        );
        // With no method anywhere, the error says the default changed and how to keep cookies.
        let text = r#"{"sites": {"old": {"url": "https://d.test", "profile": "Default"}}}"#;
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let e = super::expand("ssoxy", &cli(), strings(&["ssoxy", "run", "old"]), &config)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("which the extension method doesn't take. The default method is now")
                && e.contains("set \"method\": \"cookies\" on the site")
                && e.ends_with("or remove \"profile\" to use the extension"),
            "{e}"
        );
        // A capture-only key gets no cookies advice: cookies doesn't take it either.
        let text = r#"{"sites": {"cap": {"url": "https://e.test", "capture": {"attach": true}}}}"#;
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let e = super::expand("ssoxy", &cli(), strings(&["ssoxy", "run", "cap"]), &config)
            .unwrap_err()
            .to_string();
        assert!(
            e.ends_with("which the extension method doesn't take"),
            "{e}"
        );
    }

    #[test]
    fn the_extension_takes_a_browser_it_runs_in_from_the_site_or_the_top() {
        let text = "{\"browser\": \"brave\",
 \"sites\": {\"top\": {\"url\": \"https://a.test\"},
 \"own\": {\"url\": \"https://b.test\", \"browser\": \"edge\"},
 \"ff\": {\"url\": \"https://c.test\", \"browser\": \"firefox\"}}}";
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let expand = |args: &[&str]| expand("ssoxy", &cli(), strings(args), &config);
        let browser = |site: &str| {
            let got = expand(&["ssoxy", "run", site]).unwrap();
            let at = got.iter().position(|a| a == "--browser").unwrap();
            got[at + 1].clone()
        };
        assert_eq!(browser("top"), "brave");
        assert_eq!(browser("own"), "edge");
        let e = expand(&["ssoxy", "run", "ff"]).unwrap_err().to_string();
        assert!(
            e.starts_with("config.jsonc: the site ff has \"browser\": \"firefox\" on line 4")
                && e.ends_with(
                    "`ssoxy run --method extension --browser` takes chrome, edge, brave, brave-origin, chromium"
                ),
            "{e}"
        );
    }

    /// `request` takes short flags that have values, before or after the URL, and `mcp config` reads
    /// its own site's name.
    #[test]
    fn a_site_s_name_stands_for_the_url_of_request_and_mcp_but_not_after_mcp_config() {
        use clap::{Arg, ArgAction, Command};
        let cli = Command::new("ssoxy")
            .subcommand(
                Command::new("request")
                    .arg(Arg::new("url"))
                    .arg(Arg::new("header").short('H').long("header"))
                    .arg(Arg::new("include").short('i').action(ArgAction::SetTrue)),
            )
            .subcommand(
                Command::new("mcp")
                    .arg(Arg::new("url"))
                    .subcommand(Command::new("config").arg(Arg::new("site"))),
            );
        let config = Config::parse(r#"{"sites": {"tc": {"url": "https://tc.test/mcp"}}}"#).unwrap();
        let expand = |args: &[&str]| {
            let got = expand("ssoxy", &cli, strings(args), &config).unwrap();
            got.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let site = "https://tc.test/mcp";
        assert_eq!(
            expand(&["ssoxy", "request", "-H", "A: b", "-i", "tc"]),
            ["ssoxy", "request", "-H", "A: b", "-i", site]
        );
        assert_eq!(
            expand(&["ssoxy", "request", "-iH", "A: b", "tc"]),
            ["ssoxy", "request", "-iH", "A: b", site]
        );
        assert_eq!(
            expand(&["ssoxy", "request", "-HA: b", "tc"]),
            ["ssoxy", "request", "-HA: b", site]
        );
        assert_eq!(
            expand(&["ssoxy", "request", "--header", "A: b", "tc"]),
            ["ssoxy", "request", "--header", "A: b", site]
        );
        assert_eq!(expand(&["ssoxy", "mcp", "tc"]), ["ssoxy", "mcp", site]);
        assert_eq!(
            expand(&["ssoxy", "mcp", "config", "tc"]),
            ["ssoxy", "mcp", "config", "tc"]
        );
    }

    /// `setup` asks the extension only about the sites that use it: the site's `method`, else the
    /// top's, else the default.
    #[test]
    fn only_the_sites_that_use_the_extension_are_its_to_check() {
        let names = |text: &str| -> Vec<String> {
            let config = Config::parse(text).unwrap();
            config
                .extension_sites()
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        };
        let mixed = r#"{"sites": {
            "default": {"url": "https://a.test"},
            "ext": {"url": "https://b.test", "method": "extension"},
            "cookies": {"url": "https://c.test", "method": "cookies", "browser": "firefox"},
            "capture": {"url": "https://d.test", "method": "capture", "browser": "chrome"}
        }}"#;
        assert_eq!(names(mixed), ["default", "ext"]);
        // The top's method is the default of the sites with none of their own, and a site's own wins.
        let top = r#"{"method": "cookies", "browser": "chrome", "sites": {
            "plain": {"url": "https://a.test"},
            "ext": {"url": "https://b.test", "method": "extension"}
        }}"#;
        assert_eq!(names(top), ["ext"]);
        assert!(names("{}").is_empty());
        // The extension has work only for a config that uses it, or has no sites to say.
        let uses = |text: &str| Config::parse(text).unwrap().uses_extension();
        assert!(uses(mixed) && uses(top) && uses("{}"));
        assert!(!uses(r#"{"method": "cookies"}"#));
        // `ssoxy web` is the default method's: sites on other methods leave the extension to it.
        let cookies = r#"{"sites": {
            "a": {"url": "https://a.test", "method": "cookies"},
            "b": {"url": "https://b.test", "method": "capture", "browser": "chrome"}
        }}"#;
        assert!(uses(cookies));
        let on_cookies = r#"{"method": "cookies", "sites": {
            "a": {"url": "https://a.test"},
            "b": {"url": "https://b.test", "method": "capture", "browser": "chrome"}
        }}"#;
        assert!(!uses(on_cookies));
        // `web` on the extension needs it while every site is on another method, and `web` on
        // another method does not while the sites are on the extension's.
        let web_only = on_cookies.replacen('{', r#"{"web": {"method": "extension"}, "#, 1);
        assert!(uses(&web_only));
        assert!(!uses(
            r#"{"web": {"method": "cookies"}, "method": "cookies"}"#
        ));
        assert!(!uses(
            r#"{"method": "extension", "web": {"method": "cookies"}}"#
        ));
        let sites_only = r#"{"web": {"method": "cookies"}, "sites": {
            "e": {"url": "https://a.test", "method": "extension"}}}"#;
        assert!(uses(sites_only));
    }

    /// `web` has its own `method` and `browser` for `ssoxy web`, each falling back to the top-level
    /// one, and the sites never read them.
    #[test]
    fn web_takes_its_method_and_browser_from_its_object_else_the_top() {
        let of = |text: &str| Config::parse(text).unwrap();
        let none = of("{}");
        assert_eq!(
            (none.web_method(), none.web_browser()),
            (Method::Extension, None)
        );
        let top = of(r#"{"method": "cookies", "browser": "chrome"}"#);
        assert_eq!(top.web_method(), Method::Cookies);
        assert_eq!(
            top.web_browser(),
            Some(Browser::Chromium(BrowserKind::Chrome))
        );
        // The issue's case: the extension in Brave for `web`, the cookie store in Chrome elsewhere.
        let split = of(r#"{"method": "cookies", "browser": "chrome",
            "web": {"method": "extension", "browser": "brave"},
            "sites": {"a": {"url": "https://a.test"}}}"#);
        assert_eq!(split.web_method(), Method::Extension);
        assert_eq!(
            split.web_browser(),
            Some(Browser::Chromium(BrowserKind::Brave))
        );
        assert_eq!(Method::of(&split, &split.sites["a"]), Method::Cookies);
        // A key `web` leaves out is the top's.
        let half = of(r#"{"method": "cookies", "browser": "edge", "web": {"browser": "brave"}}"#);
        assert_eq!(half.web_method(), Method::Cookies);
        assert_eq!(
            half.web_browser(),
            Some(Browser::Chromium(BrowserKind::Brave))
        );
        let other = of(r#"{"browser": "edge", "web": {"method": "capture"}}"#);
        assert_eq!(other.web_method(), Method::Capture);
        assert_eq!(
            other.web_browser(),
            Some(Browser::Chromium(BrowserKind::Edge))
        );
        // `render` is `web`'s alone, and says nothing of where the session is (ADR 0068).
        assert_eq!(none.web_render(), None);
        assert_eq!(top.web_render(), None);
        let render =
            of(r#"{"method": "cookies", "browser": "chrome", "web": {"render": "brave"}}"#);
        assert_eq!(render.web_render(), Some(BrowserKind::Brave));
        assert_eq!(
            render.web_browser(),
            Some(Browser::Chromium(BrowserKind::Chrome))
        );
        // The browser ssoxy starts is Chromium-based: Firefox can't be driven.
        assert!(Config::parse(r#"{"web": {"render": "firefox"}}"#).is_err());
    }

    /// `web` is no flag of `run` or `mcp`: a site never takes its keys, and a typo in it is
    /// reported like any other key.
    #[test]
    fn the_web_object_is_not_a_setting_of_the_sites_and_its_typos_are_skipped() {
        let config = Config::parse(
            r#"{"web": {"method": "extension", "broswer": "brave"}, "sites": {"a": {"url": "https://a.test"}}}"#,
        )
        .unwrap();
        let got = expand("ssoxy", &cli(), strings(&["ssoxy", "run", "a"]), &config).unwrap();
        assert!(
            got.iter().all(|a| a != "--web" && a != "--method"),
            "{got:?}"
        );
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        assert!(
            config.warnings[0].starts_with("unknown key `web.broswer`"),
            "{:?}",
            config.warnings
        );
        assert!(Config::parse(r#"{"web": {"method": "nope"}}"#).is_err());
    }

    /// `web.extensions` is a list of folders, which only `~/` is written against: nothing else is
    /// checked until ssoxy's own browser loads it.
    #[test]
    fn the_extensions_of_ssoxys_own_browser_are_folders_with_a_home_written_as_tilde() {
        assert!(Config::parse("{}").unwrap().web_extensions().is_empty());
        let listed = r#"{"web": {"extensions": ["~/ext/a", "/opt/b", "relative/c", "C:/d"]}}"#;
        let got = Config::parse(listed).unwrap().web_extensions();
        let home = dirs::home_dir().unwrap();
        let rest = |p: &str| p.replace('/', std::path::MAIN_SEPARATOR_STR);
        let paths: Vec<_> = got.iter().map(|f| f.path.clone()).collect();
        assert_eq!(
            paths,
            [
                Some(home.join(rest("ext/a"))),
                Some(PathBuf::from("/opt/b")),
                Some(PathBuf::from("relative/c")),
                Some(PathBuf::from("C:/d")),
            ]
        );
        // As written, for the messages that name the folder.
        let written: Vec<_> = got.iter().map(|f| f.written.as_str()).collect();
        assert_eq!(written, ["~/ext/a", "/opt/b", "relative/c", "C:/d"]);
        assert!(Config::parse(r#"{"web": {"extensions": "a"}}"#).is_err());
        // A list that is empty is not written back.
        let written =
            serde_json::to_string(&Config::parse(r#"{"web": {"extensions": []}}"#).unwrap());
        assert!(!written.unwrap().contains("extensions"));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn the_flags_core_gives_run_and_mcp_are_a_site_s_keys() {
        check_cli(&cli());
    }

    #[test]
    fn the_flags_of_a_run_make_its_site() {
        let cli = cli();
        let argv = [
            "x",
            "run",
            "https://tc.test",
            "--browser",
            "brave",
            "--env",
            "T={token}",
            "--port",
            "8080",
            "--ask",
            "on",
            "--",
            "teamcity",
        ];
        let m = cli.clone().try_get_matches_from(argv).unwrap();
        let run = cli.find_subcommand("run").unwrap();
        let site = site_from(run, m.subcommand_matches("run").unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&site).unwrap(),
            serde_json::json!({
                "url": "https://tc.test", "browser": "brave", "env": {"T": "{token}"},
                "port": 8080, "ask": "always", "command": ["teamcity"],
            })
        );
        // A test hook has no key: a site would drop it without a word.
        let argv = [
            "x",
            "run",
            "https://tc.test",
            "--seed-cookie",
            "a=1",
            "--no-open",
            "--",
            "t",
        ];
        let m = cli.clone().try_get_matches_from(argv).unwrap();
        let e = site_from(run, m.subcommand_matches("run").unwrap()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "a site has no key for --no-open, --seed-cookie: leave it out"
        );
    }

    #[test]
    fn a_site_s_capture_options_and_booleans_become_the_flags_that_set_them() {
        let text = r#"{"sites": {"cap": {"url": "https://a.test", "method": "capture",
            "capture": {"launch": true, "url": "https://a.test/home", "timeout": 5,
                        "user-data-dir": "/p"},
            "xhr-header": false, "rewrite": false}}}"#;
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let got = settings_of(&config, "cap");
        for (flag, want) in [
            ("launch", serde_json::json!(true)),
            ("capture-url", "https://a.test/home".into()),
            ("capture-timeout", 5.into()),
            ("user-data-dir", "/p".into()),
            ("no-xhr-header", true.into()),
            ("no-rewrite", true.into()),
        ] {
            assert_eq!(got.get(flag), Some(&want), "{flag} in {got:?}");
        }
        for old in ["capture", "xhr-header", "rewrite", "attach", "timeout"] {
            assert!(!got.contains_key(old), "{old} in {got:?}");
        }
        // The defaults, `true`, set no flag.
        let text = r#"{"sites": {"a": {"url": "https://a.test", "xhr-header": true}}}"#;
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        assert!(!settings_of(&config, "a").contains_key("no-xhr-header"));
    }

    #[test]
    fn a_site_s_sapisid_origin_reaches_the_run_like_the_flag() {
        let text = r#"{"sites": {"a": {"url": "https://api.example.org", "command": ["c"],
            "sapisid-origin": "https://app.example.org"}}}"#;
        let config = Config::read(Path::new("config.jsonc"), text.to_owned()).unwrap();
        let got = expand("ssoxy", &cli(), strings(&["ssoxy", "run", "a"]), &config).unwrap();
        assert!(got.iter().any(|a| a == "--sapisid-origin"), "{got:?}");
        let m = cli().try_get_matches_from(&got).unwrap();
        let run = m.subcommand_matches("run").unwrap();
        assert_eq!(
            run.get_one::<String>("sapisid_origin").map(String::as_str),
            Some("https://app.example.org"),
            "{got:?}"
        );
        // And a value that is no origin is refused where the flag refuses it.
        let bad = r#"{"sites": {"a": {"url": "https://api.example.org", "command": ["c"],
            "sapisid-origin": "http://app.example.org/x"}}}"#;
        let config = Config::read(Path::new("config.jsonc"), bad.to_owned()).unwrap();
        let got = expand("ssoxy", &cli(), strings(&["ssoxy", "run", "a"]), &config).unwrap();
        // Refused for its value, not for a missing command.
        let e = cli().try_get_matches_from(&got).unwrap_err().to_string();
        assert!(e.contains("http://app.example.org/x"), "{e}");
        assert!(e.contains("--sapisid-origin"), "{e}");
    }

    fn settings_of(config: &Config, site: &str) -> Map<String, Value> {
        config.settings(Some(&config.sites[site]))
    }

    #[test]
    fn the_keys_of_an_earlier_version_are_skipped_with_a_hint_naming_the_new_one() {
        for (text, hint) in [
            (
                r#"{"webtools": {"allow": ["a.test"]}}"#,
                "`allow` (was `webtools.allow`)",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "no-xhr-header": true}}}"#,
                "`\"xhr-header\": false`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "no-rewrite": true}}}"#,
                "`\"rewrite\": false`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "attach": true}}}"#,
                "it is now `capture.attach`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "launch": true}}}"#,
                "it is now `capture.launch`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "user-data-dir": "/p"}}}"#,
                "it is now `capture.user-data-dir`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "capture-url": "https://a.test/x"}}}"#,
                "it is now `capture.url`",
            ),
            (
                r#"{"sites": {"a": {"url": "https://a.test", "timeout": 3}}}"#,
                "it is now `capture.timeout`",
            ),
        ] {
            let config = Config::parse(text).unwrap();
            assert_eq!(config.warnings.len(), 1, "{text}: {:?}", config.warnings);
            let w = &config.warnings[0];
            assert!(w.starts_with("unknown key `") && w.contains(hint), "{w}");
            // Skipped, not read as before: the old key allows nothing.
            assert!(config.allow.is_empty());
        }
        // A typo has no hint to give.
        let config = Config::parse(r#"{"alow": []}"#).unwrap();
        assert!(config.warnings[0].ends_with("a typo, or a key from a newer ssoxy"));
    }

    #[test]
    fn allow_and_lang_are_top_level_keys() {
        let config =
            Config::parse(r#"{"allow": ["a.test", "*.b.test"], "lang": "pt-BR"}"#).unwrap();
        assert_eq!(config.allow, ["a.test", "*.b.test"]);
        assert_eq!(config.lang.as_deref(), Some("pt-BR"));
        assert!(config.warnings.is_empty());
    }

    /// Not run by default: what `log::start` costs every command, which reads the config file.
    /// `cargo test -p ssoxy-core --release config_read_timing -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn config_read_timing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.jsonc");
        let sites: Vec<String> = (0..20)
            .map(|n| {
                format!(r#""s{n}": {{"url": "https://s{n}.example.org/", "method": "extension"}}"#)
            })
            .collect();
        let text = format!(
            r#"{{"allow": ["a.example.org", "*.example.com"], "sites": {{{}}}, "log": {{"keep-days": 30}}}}"#,
            sites.join(",")
        );
        std::fs::write(&file, &text).unwrap();
        let runs = 200;
        let t = std::time::Instant::now();
        for _ in 0..runs {
            Config::load(&file).unwrap();
        }
        println!("{} bytes: {:?} per read", text.len(), t.elapsed() / runs);
    }

    #[test]
    fn the_log_is_on_by_default_and_keeps_days_from_1_to_3650() {
        let none = Config::parse("{}").unwrap();
        assert!(none.log_enabled());
        assert_eq!(none.log_keep_days(), None);
        let set = Config::parse(r#"{"log": {"enabled": false, "keep-days": 30}}"#).unwrap();
        assert!(!set.log_enabled());
        assert_eq!(set.log_keep_days(), Some(30));
        for bad in ["0", "3651", "-1", "1.5", "\"30\""] {
            let text = format!(r#"{{"log": {{"keep-days": {bad}}}}}"#);
            assert!(Config::parse(&text).is_err(), "{bad}");
        }
        let e = Config::parse(r#"{"log": {"keep-days": 0}}"#).unwrap_err();
        assert!(e.to_string().contains("`log.keep-days`"), "{e}");
        // A typo is skipped with a warning, as everywhere in the file, and the log stays on.
        let typo = Config::parse(r#"{"log": {"enable": false}}"#).unwrap();
        assert!(typo.log_enabled() && typo.warnings()[0].contains("log.enable"));
    }

    #[test]
    fn points_value_is_reais_per_1000_points_above_0() {
        let config = Config::parse(r#"{"points-value": {"Livelo": 35}}"#).unwrap();
        assert_eq!(config.points_value["Livelo"], 35.0);
        for bad in ["0", "-1"] {
            let text = format!(r#"{{"points-value": {{"Livelo": {bad}}}}}"#);
            let e = Config::parse(&text).unwrap_err().to_string();
            assert!(
                e.contains("1,000 points are worth") && e.contains("Livelo"),
                "{e}"
            );
            assert!(!e.contains("  "), "{e}");
        }
    }

    #[test]
    fn one_rule_names_every_id() {
        for ok in [
            "teamcity",
            "a",
            "docker-compose",
            "google_flights",
            "0x",
            &"a".repeat(ID_MAX),
        ] {
            check_id(ok).unwrap();
        }
        for bad in [
            "",
            "Teamcity",
            "-a",
            "_a",
            "a.b",
            "a b",
            "ssoxy",
            "ssoxy-x",
            &"a".repeat(ID_MAX + 1),
        ] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
    }
}
