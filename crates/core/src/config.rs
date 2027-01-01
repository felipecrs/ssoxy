//! Reusable CLI argument groups. `crates/ssoxy` defines the `Cli`/`Command` and flattens these
//! groups into it.
use crate::{ask::Ask, notify::Notify};
use clap::{Args, ValueEnum};
use url::Url;

/// A Chromium-based browser ssoxy can read or drive. Methods that do not target a specific browser
/// (the extension runs in whichever browser loads it) define their own selector instead.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum BrowserKind {
    Chrome,
    Edge,
    Brave,
    // The standalone Brave Origin, which installs beside Brave (ADR 0083). Not a doc comment: clap
    // would turn every browser's `--browser` help into a list to show it.
    BraveOrigin,
    Chromium,
    Vivaldi,
}

impl BrowserKind {
    /// The browser's name as the user knows it, for messages: Chrome, Edge, ...
    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Brave => "Brave",
            Self::BraveOrigin => "Brave Origin",
            Self::Chromium => "Chromium",
            Self::Vivaldi => "Vivaldi",
        }
    }

    /// The browser's id, as `--browser` takes it: chrome, edge, ...
    pub fn id(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Brave => "brave",
            Self::BraveOrigin => "brave-origin",
            Self::Chromium => "chromium",
            Self::Vivaldi => "vivaldi",
        }
    }
}

/// A browser whose cookie store the cookies method reads: a Chromium one, or Firefox. The methods that
/// drive the browser (DevTools, its window, the screen) take [`BrowserKind`] instead, which has no
/// Firefox, so clap refuses `--browser firefox` there before anything runs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Browser {
    Chromium(BrowserKind),
    Firefox,
}

impl Browser {
    /// The browser's name as the user knows it, for messages: Chrome, Firefox, ...
    pub fn name(self) -> &'static str {
        match self {
            Self::Chromium(b) => b.name(),
            Self::Firefox => "Firefox",
        }
    }

    /// The browser's id, as `--browser` takes it: chrome, firefox, ...
    pub fn id(self) -> &'static str {
        match self {
            Self::Chromium(b) => b.id(),
            Self::Firefox => "firefox",
        }
    }
}

impl From<BrowserKind> for Browser {
    fn from(b: BrowserKind) -> Self {
        Self::Chromium(b)
    }
}

/// `--browser` takes every [`BrowserKind`], then `firefox`.
impl ValueEnum for Browser {
    fn value_variants<'a>() -> &'a [Self] {
        static ALL: std::sync::LazyLock<Vec<Browser>> = std::sync::LazyLock::new(|| {
            let chromium = BrowserKind::value_variants().iter().map(|&b| b.into());
            chromium.chain([Browser::Firefox]).collect()
        });
        &ALL
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        match self {
            Self::Chromium(b) => b.to_possible_value(),
            Self::Firefox => Some(clap::builder::PossibleValue::new(self.id())),
        }
    }
}

/// The method-independent `run` arguments: the target, how the child is wired to the proxy, and the
/// hidden test hooks. A binary flattens this and adds its own method flags (which browser, which
/// mode, ...) alongside it.
#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// The site: a name in the config file, or its URL, e.g. https://app.example.org. Its session
    /// goes to this site and no other.
    #[arg(value_name = "SITE", value_parser = parse_target)]
    pub target: Url,
    /// Set an env var for the child. Repeatable. ssoxy replaces `{token}` in VALUE with a random
    /// per-run secret, which the command must send on every request in `Authorization`: as
    /// `Bearer <secret>`, another `<scheme> <secret>`, or the Basic password. At least one VALUE
    /// needs it: `API_TOKEN={token}`, or `VAULT_HEADERS={"Authorization":"Bearer {token}"}` for a
    /// command that reads extra headers from a variable. ssoxy refuses `{token}` in the command's
    /// arguments, which other users can read. `{url}` becomes the local proxy's origin,
    /// `http://127.0.0.1:<port>`, as in the command's arguments: a site at
    /// https://example.org/grafana is `{url}/grafana`. `{proxy}` becomes ssoxy as an HTTP proxy
    /// with the secret as its password, for a command that sends its own `Authorization`: set
    /// `HTTP_PROXY={proxy}` (ssoxy sets `http_proxy` too), clear `NO_PROXY` and `no_proxy`, and
    /// give the command `http://ssoxy.invalid` as the site's URL, a name that doesn't resolve, so a
    /// command that skips its proxy fails instead of reaching the site. For a site on https://,
    /// `HTTPS_PROXY={proxy}` lets the command use the site's own URL: ssoxy answers its `CONNECT` to
    /// the site's host with a certificate from a CA made for the run, and passes other hosts
    /// through without the session. `{ca}` becomes the path of that CA's certificate, for the
    /// command to trust, such as `NODE_EXTRA_CA_CERTS={ca}`. Quote VALUE in PowerShell and fish,
    /// which expand `{...}`.
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
    pub env: Vec<(String, String)>,
    /// Set by `mcp` and `request`, not a flag: variables the child gets as they are, with no
    /// placeholder filled, for what the user or an agent sent, which may say `{token}` as text.
    #[arg(skip)]
    pub verbatim_env: Vec<(String, String)>,
    /// Set by `request`, not a flag: the `Origin`, `Referer`, `Sec-Fetch-*` and `X-Requested-With`
    /// its caller gave with -H, which the proxy sends the site in place of its own. The command
    /// can't send them itself: the proxy refuses an `Origin` as a web page's.
    #[arg(skip)]
    pub headers_as_written: reqwest::header::HeaderMap,
    /// Pass on requests that carry no `Authorization` at all, without your session: no cookies, and
    /// the site's `Set-Cookie` is dropped. For a command that calls a public endpoint, such as a
    /// status check, without the token. A wrong token is still refused.
    #[arg(long)]
    pub allow_anonymous: bool,
    /// URL opened in the browser when you need to log in: at start without a session, or when it
    /// expires (default: the target).
    #[arg(long)]
    pub login_url: Option<Url>,
    /// Do not add `X-Requested-With: XMLHttpRequest` to upstream requests.
    #[arg(long)]
    pub no_xhr_header: bool,
    /// Sign requests with Google's session header, as the web app at this origin, such as
    /// `https://app.example.org`: ssoxy sends that origin and adds `Authorization: SAPISIDHASH ...`,
    /// which it derives from the session's `SAPISID` cookies, and `X-Goog-AuthUser: 0` unless the
    /// request has one. The target is the API host the app calls. The command never sees the
    /// cookie, only a hash of it.
    #[arg(long, value_name = "ORIGIN", value_parser = parse_origin)]
    pub sapisid_origin: Option<String>,
    /// The command is a stdio MCP server: ssoxy reads what the host sends it, a message per line,
    /// and maps the site's URLs in it back to the address ssoxy gave the command, so a resource the
    /// server listed, or a link it handed out, reaches the site through ssoxy again. Without it, the
    /// command reads ssoxy's stdin itself: reading ahead, ssoxy would take what comes after, such as
    /// the next lines of a `while read` loop.
    #[arg(long)]
    pub mcp: bool,
    /// Give the command ssoxy's own stdin, stdout and stderr, and rewrite no URL either way: for
    /// messages that count their bytes, such as a language server's `Content-Length`, which a
    /// rewritten URL would break.
    #[arg(long, conflicts_with = "mcp")]
    pub no_rewrite: bool,
    /// Set by `mcp`, not a flag: the command is its bridge to a remote MCP server.
    #[arg(skip)]
    pub bridge: bool,
    /// Set by the caller from the config file's `limits`, not a flag.
    #[arg(skip)]
    pub limits: crate::limits::Limits,
    /// Local port for the proxy; 0 picks a free one.
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// The overlay card in a corner of your screen: what ssoxy waits for while you sign in, before
    /// it takes the keyboard and mouse, after it gives them back, and when you must act (log in,
    /// quit the browser, ...). `auto` turns it off when `CI` is set or there is no desktop. stderr
    /// gets every message either way.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    pub notify: Notify,
    /// Print only errors and what needs you, not which cookies ssoxy sends. Shims run quiet unless
    /// `SSOXY_QUIET` is set; `SSOXY_QUIET=0` shows those lines again.
    #[arg(long, env = "SSOXY_QUIET", value_parser = clap::builder::FalseyValueParser::new())]
    pub quiet: bool,
    /// Set by shims: the last N arguments of the command are what the shim's user typed, and go to
    /// it as typed, `{url}` and `{token}` included. Hidden.
    #[arg(long, hide = true, default_value_t = 0)]
    pub verbatim_args: usize,
    /// Set by shims: read the session on the first request that needs it, not before the command
    /// starts, so `tool --help` reads nothing and asks nothing. Hidden.
    #[arg(long, hide = true)]
    pub read_on_request: bool,
    /// Set by `run`, not a flag: whether ssoxy's input and stderr are a terminal, where a person
    /// waits for the command. There a request that finds the session expired waits for the sign-in
    /// dialog.
    #[arg(skip)]
    pub terminal: bool,
    /// Native dialogs: ask before ssoxy takes the keyboard and mouse, and guide you through signing
    /// in. `auto` turns them off when `CI` is set or no dialog can show; then ssoxy notifies instead.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    pub ask: Ask,
    /// Test hook, only in a build with the `test-hooks` feature: seed the jar with `name=value`
    /// directly instead of reading a browser. Repeatable. The variable is for a shim's run, whose
    /// line the test doesn't write. Hidden.
    #[cfg_attr(
        feature = "test-hooks",
        arg(
            long = "seed-cookie",
            value_name = "NAME=VALUE",
            hide = true,
            env = "SSOXY_SEED_COOKIE"
        )
    )]
    #[cfg_attr(not(feature = "test-hooks"), arg(skip))]
    pub seed_cookie: Vec<String>,
    /// Test hook: open no login page, as `SSOXY_NO_OPEN` does. Hidden.
    #[arg(long, hide = true, env = crate::browser::NO_OPEN_ENV, value_parser = crate::browser::no_open_parser())]
    pub no_open: bool,
    /// Where the login dedupe files, the screen lock and `serve`'s tokens go, for core's own tests
    /// to name; not a flag: ssoxy keeps them in `state` under its data folder, which `SSOXY_HOME`
    /// moves.
    #[arg(skip)]
    pub state_dir: Option<std::path::PathBuf>,
    /// The command to run, after `--`. ssoxy replaces `{url}` in its arguments with the local
    /// proxy's URL, `http://127.0.0.1:<port>`: put it where the command takes the site's URL, such
    /// as `--url '{url}/api'`. ssoxy changes nothing else. In what the command prints, ssoxy's
    /// local URLs show as the site's, except where it prints to a Windows console.
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}

/// Hidden diagnostic client used by the end-to-end tests (and handy for manual debugging). Only in
/// a build with the `test-hooks` feature.
#[cfg(feature = "test-hooks")]
#[derive(Args, Debug, Clone)]
pub struct ProbeArgs {
    /// Base URL of the proxy to talk to (usually injected via `ssoxy run --env`).
    #[arg(long, env = "SSOXY_PROBE_URL")]
    pub url: Url,
    /// Path to GET (default "/echo").
    #[arg(long, default_value = "/echo")]
    pub path: String,
    /// Send `Accept: application/json`.
    #[arg(long)]
    pub accept_json: bool,
    /// POST this JSON body instead of a GET.
    #[arg(long)]
    pub data: Option<String>,
    /// Send N requests at once, each with `?i=<n>`, and print one `STATUS <code> MATCH` line per
    /// request whose answer echoes its own `i`.
    #[arg(long, value_name = "N")]
    pub concurrent: Option<usize>,
    /// Send `Authorization: Bearer <value of this env var>` (used to carry the per-run secret).
    #[arg(long, value_name = "VAR")]
    pub bearer_env: Option<String>,
    /// Send Basic auth with user `ssoxy` and the value of this env var as the password.
    #[arg(long, value_name = "VAR")]
    pub basic_env: Option<String>,
    /// Send the headers in this env var, a JSON object, as Vault's clients do with `VAULT_HEADERS`.
    #[arg(long, value_name = "VAR")]
    pub headers_env: Option<String>,
    /// Print `SLEEPING` and sleep this many seconds instead of making a request (for
    /// signal-propagation tests).
    #[arg(long)]
    pub sleep_secs: Option<u64>,
    /// Print `WAITING` and wait this many seconds before the request, so a test can change the
    /// world (stop the browser) under a running proxy.
    #[arg(long)]
    pub delay_secs: Option<u64>,
    /// Send a bogus `Origin` header (should be rejected by the proxy).
    #[arg(long)]
    pub send_origin: bool,
    /// Send a bogus `Host` header (should be rejected by the proxy).
    #[arg(long)]
    pub bad_host: bool,
    /// Exit with this code after the request.
    #[arg(long, default_value_t = 0)]
    pub exit_code: u8,
}

/// An `http` or `https` URL with a host, the only kind the proxy can reach.
pub(crate) fn parse_target(s: &str) -> Result<Url, String> {
    match Url::parse(s) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host().is_some() => Ok(u),
        _ if !s.contains("://") => Err(format!("expected the site's URL, such as https://{s}")),
        _ => Err("expected an http:// or https:// URL, such as https://app.example.org".into()),
    }
}

/// An `https` origin with no path, user name, query or fragment: what a web app sends as `Origin`.
pub(crate) fn parse_origin(s: &str) -> Result<String, String> {
    let bad = || format!("expected a web app's origin, such as https://app.example.org, got {s:?}");
    let u = Url::parse(s).map_err(|_| bad())?;
    let origin = u.origin().ascii_serialization();
    match u.scheme() == "https" && u.host().is_some() && u.as_str().trim_end_matches('/') == origin
    {
        true => Ok(origin),
        false => Err(bad()),
    }
}

fn parse_env(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_owned(), v.to_owned())),
        _ => Err(format!("expected KEY=VALUE, got {s:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Browser, BrowserKind, parse_origin, parse_target};
    use clap::ValueEnum;

    #[test]
    fn browser_id_is_the_name_browser_takes() {
        for b in BrowserKind::value_variants() {
            assert_eq!(b.id(), b.to_possible_value().unwrap().get_name());
        }
        for b in Browser::value_variants() {
            assert_eq!(b.id(), b.to_possible_value().unwrap().get_name());
        }
    }

    #[test]
    fn only_the_cookie_store_takes_firefox() {
        assert!(BrowserKind::from_str("firefox", false).is_err());
        assert_eq!(Browser::from_str("firefox", false), Ok(Browser::Firefox));
        let edge = Browser::Chromium(BrowserKind::Edge);
        assert_eq!(Browser::from_str("edge", false), Ok(edge));
    }

    #[test]
    fn target_must_be_an_http_url_and_a_bare_host_gets_a_hint() {
        assert!(parse_target("https://app.example.org").is_ok());
        assert!(parse_target("http://127.0.0.1:8080/x").is_ok());
        assert_eq!(
            parse_target("app.example.org").unwrap_err(),
            "expected the site's URL, such as https://app.example.org"
        );
        assert!(
            parse_target("localhost:3000")
                .unwrap_err()
                .contains("https://localhost:3000")
        );
        assert!(
            parse_target("ftp://files.example.org")
                .unwrap_err()
                .contains("http://")
        );
        assert!(parse_target("file:///etc/passwd").is_err());
    }

    #[test]
    fn an_origin_is_https_with_a_host_and_nothing_after_it() {
        for ok in [
            "https://app.example.org",
            "https://app.example.org/",
            "https://app.example.org:8443",
        ] {
            let got = parse_origin(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert!(!got.ends_with('/'), "{got}");
        }
        for bad in [
            "http://app.example.org",
            "https://app.example.org/app",
            "https://user@app.example.org",
            "https://app.example.org?x=1",
            "https://app.example.org#top",
            "app.example.org",
            "",
        ] {
            assert!(parse_origin(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_origin("https://app.example.org/").unwrap(),
            "https://app.example.org"
        );
    }
}
