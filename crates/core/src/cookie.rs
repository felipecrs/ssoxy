//! Method-independent cookie types and RFC 6265 request-selection.
//!
//! A cookie-extracting method (reading the browser store, DevTools, ...) supplies cookies through
//! the [`CookieSource`] seam; core replays them with [`crate::upstream::CookieReplayUpstream`].
//! Cookie values must never reach logs, `Debug` output, errors or disk.
use anyhow::Result;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

/// A cookie as stored by a browser. `Debug` redacts `value`.
#[derive(Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// As stored: a leading '.' means a domain cookie, otherwise host-only.
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix seconds; None = session cookie.
    pub expires: Option<i64>,
    /// CHIPS: the top-level site the cookie is partitioned under, if any, stored in the same form
    /// as `domain` — a leading '.' domain-matches that site and its subdomains, otherwise it is
    /// host-only. The cookie is sent only when the target top-level site matches it.
    pub partition_key: Option<String>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({} @ {}{})", self.name, self.domain, self.path)
    }
}

/// The cookies to send, and the profile they came from.
pub struct Found {
    /// A human label for the source, for the message ssoxy prints at startup (e.g.
    /// `<browser> <profile path>`). Never contains cookie values.
    pub profile: String,
    pub cookies: Vec<Cookie>,
    /// What the user should know about this read, one sentence each, with no path and no cookie
    /// value. `ssoxy cookies` prints them after the profile line and puts them in `--json`'s
    /// `warnings`, and `ssoxy run` prints them at start. The first read that waits for the first
    /// request, the re-read lines and `ssoxy web` do not carry them.
    pub warnings: Vec<String>,
}

/// What `ssoxy cookies` answers (`data`): the names, never the values.
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Names {
    /// The site the cookies are for.
    pub target: String,
    /// Where they were read from, such as a browser and its profile.
    pub from: String,
    /// Each cookie's name, in the order ssoxy would send them.
    pub names: Vec<String>,
}

impl Found {
    /// What a method's `cookies` subcommand prints: the profile on stderr, then each cookie's name
    /// (never its value) on stdout, or the envelope with `--json`, with [`anonymous_note`] as a
    /// warning when none of them looks like a login. `flags` is [`CookieSource::reports_flags`]
    /// for the source that read them.
    pub fn print_names(&self, target: &Url, json: crate::output::Json, flags: bool) {
        eprintln!("ssoxy: from {}", self.profile);
        let (data, text, warnings) = self.report(target, flags);
        crate::output::emit(json, true, &data, &warnings, &text);
    }

    /// What [`print_names`](Self::print_names) emits: the `data`, the text, and the `warnings`.
    fn report(&self, target: &Url, flags: bool) -> (serde_json::Value, String, Vec<String>) {
        let names = Names {
            target: target.as_str().to_owned(),
            from: self.profile.clone(),
            names: self.cookies.iter().map(|c| c.name.clone()).collect(),
        };
        let data = serde_json::to_value(&names).unwrap_or_default();
        let text = crate::output::printable(&names.names.join("\n"));
        let origin = target.origin().ascii_serialization();
        let note = anonymous_note(&origin, &self.cookies, flags);
        let warnings = self.warnings.iter().cloned().chain(note);
        (data, text, warnings.collect())
    }
}

/// The words of ADR 0053, as data: which names and shapes count as a login.
const LOGIN_NAMES: &str = include_str!("login_cookies.txt");

/// The names the user says are a login, from `--login-cookie` and a site's `login-cookie`: set once,
/// at start, by the command that reads the session.
static TAUGHT: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Records the names the user gave as a login, lowercase. Only the first call counts.
pub fn teach_login_names(names: &[String]) {
    let _ = TAUGHT.set(names.iter().map(|n| n.to_ascii_lowercase()).collect());
}

/// Whether `pattern` (`name`, `*ending` or `beginning*`, lowercase) is `name`.
fn named(pattern: &str, name: &str) -> bool {
    match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        (Some(end), _) => name.ends_with(end),
        (_, Some(start)) => name.starts_with(start),
        _ => pattern == name,
    }
}

/// Whether `cookie` looks like what keeps a login: a name in a `not` line of `login_cookies.txt`
/// never does; one the user gave (`taught`) or a `login` line names does; and an HttpOnly one does.
/// Judged on the name and flags only; the value is never read.
fn looks_like_login(cookie: &Cookie, taught: &[String]) -> bool {
    let name = cookie.name.to_ascii_lowercase();
    let listed = |kind: &str| {
        LOGIN_NAMES
            .lines()
            .filter_map(|l| l.strip_prefix(kind)?.strip_prefix(' '))
            .any(|pattern| named(pattern.trim(), &name))
    };
    !listed("not") && (taught.contains(&name) || listed("login") || cookie.http_only)
}

/// What to tell the user when `cookies`, the ones ssoxy sends to `origin`, hold none that
/// [`looks_like_login`]: the site is then likely to see a guest, and to answer 200 as it would a
/// page that needs no login, or to refuse. Nothing when there is none at all (that is
/// the logged-out case, which says so) or one that looks like a login. `flags` says whether the
/// source reads each cookie's flags ([`CookieSource::reports_flags`]), as a check on HttpOnly
/// needs them. Names only, never a value.
pub fn anonymous_note(origin: &str, cookies: &[Cookie], flags: bool) -> Option<String> {
    let taught = TAUGHT.get().map(Vec::as_slice).unwrap_or_default();
    note_for(origin, cookies, flags, taught)
}

fn note_for(origin: &str, cookies: &[Cookie], flags: bool, taught: &[String]) -> Option<String> {
    if !flags || cookies.is_empty() || cookies.iter().any(|c| looks_like_login(c, taught)) {
        return None;
    }
    Some(format!(
        "None of the {} cookie(s) ssoxy sends to {origin} looks like a login, so the site probably \
         sees a guest (a 200 can be a guest's answer). If you are signed in there, check that ssoxy \
         reads the browser and profile you signed in with (--browser, --profile): some sites keep \
         their session where ssoxy can't read it. If one of the cookies is your login, name it \
         with --login-cookie NAME, or `login-cookie` on the site in the config file, and ssoxy \
         stops saying this",
        cookies.len()
    ))
}

/// A method that supplies the cookies to send to a target. Implemented per method (method 1 reads
/// the browser store; method 3 will read DevTools); core replays whatever it returns. Blocking
/// (DB read + decryption): core calls it from a blocking thread. Return a [`NoCookies`] error when
/// there is simply no session yet, so core can open the login page instead of failing hard, and a
/// [`NotReady`] one when the browser it reads through is not running.
pub trait CookieSource: Send + Sync + 'static {
    fn load(&self, target: &Url) -> Result<Found>;

    /// Open `login_url` so the user can re-authenticate. Core dedupes the call across wrappers;
    /// this only performs the open. The default opens the system's default browser; a method that
    /// owns a dedicated browser profile opens that instead.
    fn open_login(&self, login_url: &Url) {
        let _ = crate::browser::open_default(login_url);
    }
    /// How the user signs in, for the sign-in dialog: in which browser, and what to do after.
    fn sign_in(&self) -> crate::expiry::login::SignIn {
        crate::expiry::login::SignIn::default()
    }

    /// Whether core starts the command when the first read finds no session, answering 401 until a
    /// later read finds one. A source whose every read is a burden on the user can stop instead.
    fn start_logged_out(&self) -> bool {
        true
    }

    /// Whether core reads the session before it starts the command. A source whose read asks the
    /// user first can leave it to the first request instead: an MCP host gives a server about 30
    /// seconds to start, and the question can wait longer.
    fn read_at_start(&self) -> bool {
        true
    }

    /// The least time between two reads, the one at startup included: within it, core reuses the
    /// last read's outcome, except that a session read before the failed request went out counts
    /// as logged out. A source whose read costs the user something asks for more.
    fn reread_after(&self) -> Duration {
        REREAD_AFTER
    }

    /// Whether each cookie `load` returns carries the flags the browser stored (HttpOnly, Secure)
    /// and not a guess, as a cookie copied from a request's header does not.
    /// [`anonymous_note`] judges on them.
    fn reports_flags(&self) -> bool {
        true
    }

    /// Whether a read shows the user nothing and starts nothing they could see: no dialog, prompt,
    /// window or browser process. Only such a source is read for a request a page sent, which may
    /// come in a loop ([`crate::proxy`]'s quiet requests).
    fn reads_silently(&self) -> bool {
        false
    }

    /// [`load`](CookieSource::load) for the look that tells the user of a wait: a browser that
    /// refuses the site may come to the front, where it asks for the click (ADR 0103).
    fn load_in_front(&self, target: &Url) -> Result<Found> {
        self.load(target)
    }

    /// Whether `e`, a failed [`load`](CookieSource::load), is the browser refusing the site until
    /// the user allows it there: a command that somebody can be asked then waits for the click
    /// and reads again, as `ssoxy web` does (ADR 0049, [`crate::allow::load_waiting`]).
    fn refused_until_allowed(&self, _e: &anyhow::Error) -> bool {
        false
    }
}

/// The least time between two session reads for a source that asks for no more: enough for a
/// burst of failures to share one read.
pub(crate) const REREAD_AFTER: Duration = Duration::from_secs(3);

/// No profile had cookies for the target and nothing failed to read: the user is not logged in.
/// Core treats this specially (open the login page) rather than as a plain error.
#[derive(Debug)]
pub struct NoCookies(pub String);

impl std::fmt::Display for NoCookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoCookies {}

/// The source cannot read yet, though nothing is set up wrong: the browser it reads through is not
/// running, as when ssoxy starts with the desktop session before the browser. Core starts the
/// command anyway and reads again on a request, as for [`NoCookies`], but opens no login page.
#[derive(Debug)]
pub struct NotReady(pub String);

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotReady {}

/// As [`NotReady`], and the reason is that ssoxy can't use the extension it reads through, for
/// something the user puts right outside ssoxy: the browser is closed or not set up, several
/// browsers are connected, a policy or a version stands in the way, or the browser didn't answer.
/// Core starts the command and reads again on a request, and the proxy's 401 names the code
/// `extension_not_connected` (ADR 0043).
#[derive(Debug)]
pub struct NotConnected {
    /// The source's own words: a path, the OS's error. For ssoxy's stderr, never for a host, a
    /// command's output or a notification.
    pub why: String,
    /// What the user does about it, in fixed words with no path or OS text: what a host, a 401 and
    /// a notification say.
    pub ask: String,
    /// A command that doesn't start for it (not an MCP server, and the browser is running) stops
    /// with `why`, exit 70. A later read of one that started says `ask` in its 401 all the same.
    pub stops: bool,
    /// The browser couldn't be asked: it may only be closed, or its extension gave no answer.
    /// `download` then goes on without the session (ADR 0106).
    pub unasked: bool,
}

impl std::fmt::Display for NotConnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for NotConnected {}

/// RFC 6265 request-selection over an arbitrary cookie set: the cookies the browser would attach to
/// a top-level request to `target`. Pure and deterministic — the unit-tested core of every cookie
/// source (sources that read a real browser cannot themselves be fixture-tested; see
/// `tests/cookie_selection.rs`).
pub fn select_cookies(target: &Url, cookies: Vec<Cookie>) -> Vec<Cookie> {
    let host = target.host_str().unwrap_or_default().to_ascii_lowercase();
    let path = match target.path() {
        "" => "/",
        p => p,
    };
    let secure_req = matches!(target.scheme(), "https" | "wss");
    let now = now_unix();

    cookies
        .into_iter()
        .filter(|c| {
            if let Some(exp) = c.expires
                && exp <= now
            {
                return false; // expired; session cookies (None) stay
            }
            if c.secure && !secure_req {
                return false;
            }
            if !domain_match(&host, &c.domain) {
                return false;
            }
            if !path_match(path, &c.path) {
                return false;
            }
            // CHIPS: a partitioned cookie is only sent when the top-level site matches its
            // partition. ssoxy proxies `target` as the top-level site, so compare against `host`.
            if let Some(pk) = &c.partition_key
                && !domain_match(&host, site_host(pk))
            {
                return false;
            }
            true
        })
        .collect()
}

/// RFC 6265 domain-match. `cookie_domain` keeps its stored form: a leading '.' marks a domain
/// (subdomain) cookie, otherwise it is host-only (exact host only).
fn domain_match(host: &str, cookie_domain: &str) -> bool {
    let host_only = !cookie_domain.starts_with('.');
    let dom = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    if host_only {
        return host == dom;
    }
    host == dom || (host.len() > dom.len() && host.ends_with(&format!(".{dom}")))
}

/// RFC 6265 path-match of a request path against a cookie's Path.
fn path_match(req_path: &str, cookie_path: &str) -> bool {
    let cp = if cookie_path.is_empty() {
        "/"
    } else {
        cookie_path
    };
    if req_path == cp {
        return true;
    }
    if let Some(rest) = req_path.strip_prefix(cp) {
        return cp.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// Host portion of a CHIPS partition site, e.g. "https://sub.example.com" → "sub.example.com".
fn site_host(site: &str) -> &str {
    site.rsplit("://")
        .next()
        .unwrap_or(site)
        .split('/')
        .next()
        .unwrap_or(site)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, http_only: bool) -> Cookie {
        Cookie {
            name: name.into(),
            value: "never-printed".into(),
            domain: "app.test".into(),
            path: "/".into(),
            secure: true,
            http_only,
            expires: None,
            partition_key: None,
        }
    }

    #[test]
    fn a_cookie_looks_like_a_login_by_its_name_or_by_being_http_only() {
        // Sessions as the frameworks and the tested sites name them, script-readable or not.
        for name in [
            "grafana_session",
            "sessionid",
            "argocd.token",
            "JWT",
            "access_token",
        ] {
            assert!(looks_like_login(&cookie(name, false), &[]), "{name}");
        }
        // Any other name counts when page script can't read the cookie.
        assert!(looks_like_login(&cookie("kc_identity", true), &[]));
        assert!(looks_like_login(
            &cookie("__Host-GCP_IAP_AUTH_TOKEN_1A", true),
            &[]
        ));
    }

    #[test]
    fn trackers_csrf_tokens_and_what_servers_hand_to_guests_do_not() {
        // The three the reporter of #192 saw, the common script-set ones with "session" or
        // "sid" in the name, and double-submit CSRF tokens: the names alone say no.
        for name in [
            "cf_country-region",
            "optimizelyEndUserId",
            "optimizelySession",
            "_hjSession_123",
            "intercom-session-abc12",
            "__stripe_sid",
            "XSRF-TOKEN",
            "csrftoken",
            "_ga",
        ] {
            assert!(!looks_like_login(&cookie(name, false), &[]), "{name}");
        }
        // Servers start these for anyone, signed in or not, with any flags: `*sessionid` matches
        // two of them, and the `not` line wins.
        for name in [
            "JSESSIONID",
            "TCSESSIONID",
            "PHPSESSID",
            "connect.sid",
            "ASP.NET_SessionId",
            "_gitlab_session",
            "laravel_session",
        ] {
            for http_only in [false, true] {
                assert!(!looks_like_login(&cookie(name, http_only), &[]), "{name}");
            }
        }
    }

    #[test]
    fn a_waf_a_bot_manager_or_a_load_balancer_s_cookie_does_not_even_when_http_only() {
        for name in [
            "__cf_bm",
            "cf_clearance",
            "_cfuvid",
            "__cflb",
            "cf_chl_rc_i",
            "AWSALB",
            "AWSALBCORS",
            "AWSALBTG",
            "AWSELB",
            "ak_bmsc",
            "bm_sz",
            "_abck",
            "incap_ses_123_456",
            "visid_incap_456",
        ] {
            assert!(!looks_like_login(&cookie(name, true), &[]), "{name}");
        }
    }

    #[test]
    fn a_name_the_user_gave_counts_whatever_its_flags_and_case() {
        let taught = vec!["myauthcookie".to_owned()];
        assert!(!looks_like_login(&cookie("MyAuthCookie", false), &[]));
        assert!(looks_like_login(&cookie("MyAuthCookie", false), &taught));
        // Not a name that says nothing about a login: that stays what the file says.
        assert!(!looks_like_login(
            &cookie("optimizelySession", false),
            &taught
        ));
        let jar = [
            cookie("optimizelySession", false),
            cookie("MyAuthCookie", false),
        ];
        assert_eq!(note_for("https://app.test", &jar, true, &taught), None);
        assert!(note_for("https://app.test", &jar, true, &[]).is_some());
    }

    #[test]
    fn a_jar_with_no_login_says_so_by_name_and_count_only() {
        let origin = "https://youtrack.test";
        let jar = vec![
            cookie("cf_country-region", false),
            cookie("optimizelyEndUserId", false),
            cookie("__cf_bm", true),
        ];
        let note = note_for(origin, &jar, true, &[]).expect("no login in the jar");
        assert!(note.starts_with("None of the 3 cookie(s)"), "{note}");
        assert!(note.contains(origin), "{note}");
        // It says how to teach it, in the words of the flag and of the site's key.
        assert!(note.contains("--login-cookie NAME"), "{note}");
        assert!(note.contains("`login-cookie`"), "{note}");
        assert!(!note.contains("never-printed"), "{note}");
        assert!(!note.contains("cf_country-region"), "{note}");

        let mut with_login = jar.clone();
        with_login.push(cookie("session", false));
        assert_eq!(note_for(origin, &with_login, true, &[]), None);
        // Nothing to judge: no cookie at all is the logged-out case, which says so already. And a
        // source that reads no flags (a request's header) can't tell an HttpOnly one.
        assert_eq!(note_for(origin, &[], true, &[]), None);
        assert_eq!(note_for(origin, &jar, false, &[]), None);
    }

    #[test]
    fn cookies_says_it_as_a_warning_and_leaves_the_data_alone() {
        let target = Url::parse("https://youtrack.test/api").unwrap();
        let found = |cookies| Found {
            warnings: Vec::new(),
            profile: "Chrome, profile Default".into(),
            cookies,
        };
        let guest = found(vec![
            cookie("_ga", false),
            cookie("optimizelySession", false),
        ]);
        let (data, text, warnings) = guest.report(&target, true);
        assert_eq!(
            data["names"],
            serde_json::json!(["_ga", "optimizelySession"])
        );
        assert_eq!(text, "_ga\noptimizelySession");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("None of the 2 cookie(s)"),
            "{warnings:?}"
        );
        assert!(
            warnings[0].contains("https://youtrack.test "),
            "{warnings:?}"
        );
        // With the flags unknown, or a login among the cookies, there is none.
        assert!(guest.report(&target, false).2.is_empty());
        let signed_in = found(vec![cookie("_ga", false), cookie("grafana_session", true)]);
        assert!(signed_in.report(&target, true).2.is_empty());
        // What the read itself warned of is there whatever the cookies look like.
        let mut warned = found(vec![cookie("grafana_session", true)]);
        warned.warnings.push("could not list a folder".into());
        assert_eq!(warned.report(&target, true).2, ["could not list a folder"]);
    }

    #[test]
    fn the_names_file_has_only_lines_it_means() {
        for line in LOGIN_NAMES
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let (kind, name) = line.split_once(' ').expect(line);
            assert!(["login", "not"].contains(&kind), "{line}");
            assert_eq!(name, name.to_ascii_lowercase(), "{line}");
            assert!(!name.contains(' '), "{line}");
            assert!(!name.trim_matches('*').is_empty(), "{line}");
            // `*` at one end: `*x*` would be read as an ending, which is not what it says.
            assert!(
                !(name.starts_with('*') && name.ends_with('*')),
                "{line}: a `*` at both ends is not supported"
            );
            assert!(
                !name[1..name.len().saturating_sub(1)].contains('*'),
                "{line}"
            );
        }
    }
}
