//! What a host that may use your session is narrowed to: `limits` in the config file
//! (docs/adr/0092-read-only-hosts-and-paths.md). `allow` says whether a host gets the session at
//! all; a limit says which requests carry it there: `GET` and `HEAD` only, certain paths only, or
//! both. The proxy checks every request it attaches the session to, so `run`, `mcp`, `request` and
//! the shims get it whatever method reads the session. `ssoxy web` loads pages in a browser that
//! sends its own requests, so it checks the pages it opens and runs no action there. No command
//! writes `limits`: it is widened only in the file.
use crate::allow;
use crate::settings::{Config, Paths};
use anyhow::{Result, bail};
use hyper::header::{CONTENT_TYPE, HeaderMap};
use percent_encoding::percent_decode;
use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
use url::Url;

/// What one host in `limits` is narrowed to.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
// A key skipped in here could be a restriction this version doesn't know: refused instead.
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Limit {
    /// `true`: your session goes to the host with `GET` and `HEAD` only.
    #[serde(default)]
    pub read_only: bool,
    /// Only these paths get your session: `/api/projects`, or `/api/projects/*` for that path and
    /// all below it. Default: every path.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Paths a `read-only` host also takes a `POST` on, written as `paths` are, for an API that
    /// reads with `POST`: an MCP server's endpoint, Grafana's `/api/ds/query`, a GraphQL endpoint.
    /// Anything a `POST` there can do stays possible.
    #[serde(default)]
    pub post: Vec<String>,
}

/// Headers that make a server read a request as another method or path than the one checked.
const OVERRIDES: [&str; 5] = [
    "x-http-method-override",
    "x-http-method",
    "x-method-override",
    "x-original-url",
    "x-rewrite-url",
];

impl Limit {
    fn narrows(&self) -> bool {
        self.read_only || !self.paths.is_empty()
    }

    /// Why `method` may not go to `path`, which is written as a URL has it.
    fn refuses(&self, method: &str, path: &str) -> Option<String> {
        let listed = |patterns: &[String]| patterns.iter().any(|p| covers(p, path));
        let posts = method == "POST" && listed(&self.post);
        let why = if !posts && self.read_only && !matches!(method, "GET" | "HEAD") {
            format!(
                "it is read-only, and {method} {path} is neither a GET or HEAD nor a POST that \
                 `post` lists"
            )
        } else if !posts && !self.paths.is_empty() && !listed(&self.paths) {
            format!("{path} is not in its `paths`")
        } else if (posts || !self.paths.is_empty()) && hides_dots(path) {
            format!("{path} hides a `..` that the server may resolve to another path")
        } else {
            return None;
        };
        Some(why)
    }
}

/// Whether `pattern` names `path`: the path itself, or for `dir/*` also everything below `dir`.
fn covers(pattern: &str, path: &str) -> bool {
    match pattern.strip_suffix("/*") {
        Some(dir) => path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
        None => pattern == path,
    }
}

/// Whether a server that decodes more of `path` than a URL does could resolve it elsewhere: `..`
/// behind `%2F`, `%5C`, a second encoding, or a `;parameter` (Tomcat's `..;/`). A plain `..` is
/// already resolved by the URL the request is sent as.
fn hides_dots(path: &str) -> bool {
    let mut decoded = path.as_bytes().to_vec();
    loop {
        let next: Vec<u8> = percent_decode(&decoded).collect();
        if next == decoded {
            break;
        }
        decoded = next;
    }
    decoded.split(|b| matches!(b, b'/' | b'\\')).any(|segment| {
        let name = segment.split(|b| *b == b';').next().unwrap_or_default();
        matches!(name.trim_ascii_end(), b"." | b"..")
    })
}

/// Whether the request names another method in `_method`, as Rails and Laravel read it from a form
/// or a body.
fn renames_method(url: &Url, headers: &HeaderMap, body: &[u8]) -> bool {
    let form =
        |bytes| url::form_urlencoded::parse(bytes).any(|(name, _)| names_method(name.as_bytes()));
    let json = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(body)
        .is_ok_and(|object| object.contains_key("_method"));
    // Written plainly, it counts whatever the body is said to be.
    let plain = [&b"name=\"_method\""[..], b"name=_method"]
        .iter()
        .any(|name| body.windows(name.len()).any(|w| w == *name));
    url.query().is_some_and(|q| form(q.as_bytes()))
        || form(body)
        || json
        || plain
        || multipart_mentions_method(headers, body)
}

/// Whether a multipart body spells `_method` anywhere. Servers unquote, unescape and unfold a part's
/// name each their own way, and Rack also takes it from `Content-ID`: instead of following them,
/// any spelling counts, without the backslashes and white space that can split it.
fn multipart_mentions_method(headers: &HeaderMap, body: &[u8]) -> bool {
    let multipart = headers.get_all(CONTENT_TYPE).iter().any(|v| {
        let start = v.as_bytes().get(..10);
        start.is_some_and(|s| s.eq_ignore_ascii_case(b"multipart/"))
    });
    multipart && {
        let text: Vec<u8> = (body.iter().copied())
            .filter(|b| !(b.is_ascii_whitespace() || matches!(b, b'\\' | 0x0b)))
            .collect();
        text.windows(7).any(|w| w == b"_method" || w == b".method")
    }
}

/// Whether a server reads a field `name` as `_method`. PHP ends a name at a NUL, drops its leading
/// spaces and turns `.` and spaces into `_`; Rails on Rack 2 drops brackets around it.
fn names_method(name: &[u8]) -> bool {
    let mut name = name.split(|b| *b == 0).next().unwrap_or_default();
    name = name.trim_ascii_start();
    while let [b'[' | b']', rest @ ..] = name {
        name = rest;
    }
    while let [rest @ .., b']'] = name {
        name = rest;
    }
    matches!(name, [b'_' | b'.', rest @ ..] if rest == b"method")
}

/// `limits` as written. A host written twice is refused: the second would silently replace the
/// first, and with it what the first narrowed.
pub(crate) fn hosts<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Limit>, D::Error> {
    struct Hosts;
    impl<'de> Visitor<'de> for Hosts {
        type Value = BTreeMap<String, Limit>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object of hosts")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut hosts = BTreeMap::new();
            while let Some((host, limit)) = map.next_entry::<String, Limit>()? {
                if hosts.contains_key(&host) {
                    let why = format!("`limits` names {host:?} twice: keep one");
                    return Err(A::Error::custom(why));
                }
                hosts.insert(host, limit);
            }
            Ok(hosts)
        }
    }
    d.deserialize_map(Hosts)
}

/// Refuses a `limits` entry that names no host or path, or wouldn't narrow as it reads.
pub(crate) fn check_entry(host: &str, limit: &Limit) -> Result<()> {
    if host != "*" {
        allow::check_pattern(host)?;
    }
    if !limit.post.is_empty() && !limit.read_only {
        bail!("`post` is for a `read-only` host: without it, the host takes `POST` anyway");
    }
    for path in limit.paths.iter().chain(&limit.post) {
        check_path(path)?;
    }
    Ok(())
}

fn check_path(pattern: &str) -> Result<()> {
    let dir = pattern.strip_suffix("/*").unwrap_or(pattern);
    let written = Url::parse(&format!("http://x{dir}"))
        .is_ok_and(|url| dir.starts_with('/') && url.path() == dir);
    if pattern != "/*" && (!written || dir.contains('*') || hides_dots(dir)) {
        bail!(
            "{pattern:?} is not a path: write it as a URL has it, such as `/api/projects`, or \
             `/api/*` for that path and all below it"
        );
    }
    Ok(())
}

/// How ssoxy's proxy starts its answer for a [`NotPermitted`] request, for a caller that has only
/// the words to go by (`ssoxy request` run as a child).
pub const REFUSED_PREFIX: &str = "ssoxy: not_permitted: ";

/// A request that `limits` doesn't let carry the session.
#[derive(Debug)]
pub struct NotPermitted {
    pub host: String,
    pub why: String,
    pub file: PathBuf,
}

impl std::fmt::Display for NotPermitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { host, why, file } = self;
        write!(
            f,
            "not_permitted: `limits` in {} narrows {host}: {why}. Only the user can change that: \
             tell them, and don't look for another way",
            file.display()
        )
    }
}

impl std::error::Error for NotPermitted {}

/// The `limits` of the config file.
#[derive(Clone, Debug, Default)]
#[must_use = "limits narrow a session only when whoever sends it has them"]
pub struct Limits {
    hosts: BTreeMap<String, Limit>,
    file: PathBuf,
}

impl Limits {
    /// `config`'s `limits`, which reading it checked.
    pub fn of(config: &Config) -> Self {
        Self {
            hosts: config.limits.clone(),
            file: config.path.clone(),
        }
    }

    /// The limits in the config file.
    pub fn load() -> Result<Self> {
        Ok(Self::of(&Config::load(&Paths::get()?.config)?))
    }

    /// The limit of `host`, when it has one that narrows it: its own entry, else the closest
    /// `*.domain`, else `*`. One entry counts, so `{}` for a host lifts a wider one.
    pub fn of_host(&self, host: &str) -> Option<&Limit> {
        // `example.com.` is the same host.
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.hosts
            .iter()
            .filter(|(pattern, _)| allow::matches(pattern, &host))
            .max_by_key(|(pattern, _)| match pattern.as_str() {
                p if p == host => usize::MAX,
                "*" => 0,
                p => p.len(),
            })
            .map(|(_, limit)| limit)
            .filter(|limit| limit.narrows())
    }

    /// Whether `host`'s limit names `paths`, which a request a page makes for ssoxy can't be held
    /// to.
    pub fn path_scoped(&self, host: &str) -> bool {
        self.of_host(host).is_some_and(|l| !l.paths.is_empty())
    }

    /// `Ok` when the session may go to `url` with `method`.
    pub fn check(&self, method: &str, url: &Url) -> Result<(), NotPermitted> {
        let host = url.host_str().unwrap_or_default();
        match self
            .of_host(host)
            .and_then(|l| l.refuses(method, url.path()))
        {
            None => Ok(()),
            Some(why) => Err(self.refusal(host, why)),
        }
    }

    /// [`check`](Self::check) for a request a command wrote, whose headers and body may ask the
    /// server to take it for another one.
    pub fn check_request(
        &self,
        method: &str,
        url: &Url,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<(), NotPermitted> {
        self.check(method, url)?;
        let host = url.host_str().unwrap_or_default();
        let Some(limit) = self.of_host(host) else {
            return Ok(());
        };
        // A server that puts headers in variables, as PHP does, reads `_` in a name as `-`.
        let overrides = |name: &&hyper::header::HeaderName| {
            OVERRIDES.contains(&name.as_str().replace('_', "-").as_str())
        };
        if let Some(name) = headers.keys().find(overrides) {
            let why = format!("the header {name} asks the server for another method or path");
            return Err(self.refusal(host, why));
        }
        if limit.read_only && method == "POST" && renames_method(url, headers, body) {
            let why = "`_method` asks the server for another method than POST".to_owned();
            return Err(self.refusal(host, why));
        }
        Ok(())
    }

    /// What refuses a request to `host` because of `why`.
    pub fn refusal(&self, host: &str, why: String) -> NotPermitted {
        NotPermitted {
            host: host.to_owned(),
            why,
            file: self.file.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(json: &str) -> Limits {
        let hosts: BTreeMap<String, Limit> = serde_json::from_str(json).unwrap();
        for (host, limit) in &hosts {
            check_entry(host, limit).unwrap();
        }
        Limits {
            hosts,
            file: "config.json".into(),
        }
    }

    #[test]
    fn a_limit_narrows_the_methods_and_paths_that_carry_the_session() {
        let limits = limits(
            r#"{"*": {"read-only": true},
                "open.test": {},
                "*.api.test": {"paths": ["/v1/*", "/health"]},
                "ro.api.test": {"read-only": true, "paths": ["/v1/*"], "post": ["/query"]}}"#,
        );
        let allowed = |method: &str, url: &str| {
            let url = Url::parse(url).unwrap();
            let headers = HeaderMap::new();
            limits.check_request(method, &url, &headers, b"").is_ok()
        };

        // The most specific entry is the only one that counts.
        assert!(allowed("GET", "https://other.test/x"));
        assert!(!allowed("POST", "https://other.test/x"));
        assert!(!allowed("OPTIONS", "https://other.test/x"));
        assert!(!allowed("POST", "https://other.test./x"));
        assert!(allowed("DELETE", "https://open.test/x"));
        assert!(allowed("DELETE", "https://a.api.test/v1/x"));
        assert!(allowed("DELETE", "https://api.test/health"));
        assert!(!allowed("GET", "https://a.api.test/health/x"));
        assert!(!allowed("GET", "https://a.api.test/v10"));

        assert!(allowed("GET", "https://ro.api.test/v1"));
        assert!(allowed("HEAD", "https://ro.api.test/v1/a?b=/c"));
        assert!(allowed("POST", "https://ro.api.test/query"));
        assert!(!allowed("POST", "https://ro.api.test/v1/x"));
        assert!(!allowed("PUT", "https://ro.api.test/query"));
        assert!(!allowed("GET", "https://ro.api.test/query"));
        assert!(!allowed("POST", "https://ro.api.test/query?_method=delete"));

        // A `..` the URL resolves leaves the path; one it can't is refused.
        for escape in [
            "v1/../admin",
            "v1/%2e%2e/admin",
            "v1/..%2Fadmin",
            "v1/..%252fadmin",
            "v1/..%5cadmin",
            "v1/..;/admin",
        ] {
            let url = format!("https://ro.api.test/{escape}");
            assert!(!allowed("GET", &url), "{escape}");
        }
        // An encoded slash alone is how GitLab names a project.
        assert!(allowed("GET", "https://ro.api.test/v1/group%2Fproject"));
    }

    #[test]
    fn a_request_that_names_another_method_is_refused() {
        let limits = limits(r#"{"a.test": {"read-only": true, "post": ["/q"]}}"#);
        let url = Url::parse("https://a.test/q").unwrap();
        for body in [
            "a=1&_method=delete",
            r#"{"_method": "DELETE"}"#,
            "--b\r\nContent-Disposition: form-data; name=\"_method\"\r\n\r\nDELETE",
        ] {
            let got = limits.check_request("POST", &url, &HeaderMap::new(), body.as_bytes());
            assert!(got.is_err(), "{body}");
        }
        let graphql = br#"{"query": "{ order { payment_method } }"}"#;
        let mut headers = HeaderMap::new();
        assert!(
            limits
                .check_request("POST", &url, &headers, graphql)
                .is_ok()
        );
        headers.insert("X-HTTP-Method-Override", "DELETE".parse().unwrap());
        assert!(
            limits
                .check_request("POST", &url, &headers, graphql)
                .is_err()
        );
    }

    #[test]
    fn a_method_named_the_way_the_server_reads_it_is_refused() {
        let limits = limits(r#"{"a.test": {"read-only": true, "post": ["/q"]}}"#);
        let post = |query: &str, body: &str, headers: &HeaderMap| {
            let url = Url::parse(&format!("https://a.test/q{query}")).unwrap();
            limits.check_request("POST", &url, headers, body.as_bytes())
        };
        let none = HeaderMap::new();
        assert!(post("?.method=delete", "", &none).is_err());
        for body in [
            ".method=delete",
            "+.method=delete",
            "_method%00x=delete",
            "%5B_method%5D=delete",
        ] {
            assert!(post("", body, &none).is_err(), "{body}");
        }
        let mut multipart = HeaderMap::new();
        let form_data = "Multipart/Form-Data; boundary=b".parse().unwrap();
        multipart.insert("content-type", form_data);
        let part = |head: &str| format!("--b\r\n{head}\r\n\r\nDELETE\r\n--b--\r\n");
        for head in [
            "Content-Disposition: form-data; name='_method'",
            "Content-Disposition: form-data; NAME=\"_method\"",
            "Content-Disposition: form-data; Name== \".method\"",
            // Rack ends a bare name at any of these, unescapes a quoted one, and takes one from
            // `Content-ID` too. PHP joins a folded line to the one before.
            "Content-Disposition: form-data; name=_method,",
            "Content-Disposition: form-data; name=.method:",
            "Content-Disposition: form-data; name=\"\\_method\"",
            "Content-ID: _method",
            "Content-Disposition: form-data; name=\"_me\r\n thod\"",
        ] {
            assert!(post("", &part(head), &multipart).is_err(), "{head}");
        }
        // Written plainly it is refused whatever the body is said to be.
        assert!(post("", "name=_method,", &none).is_err());
        for (body, headers) in [
            ("method=delete", &none),
            ("a_method=1", &none),
            // No multipart: a mention in a query's text is only that.
            (r#"{"query": "SELECT payment_method -- x"}"#, &none),
            (
                "--b\r\nContent-Disposition: form-data; name=q\r\n\r\n1",
                &multipart,
            ),
        ] {
            assert!(post("", body, headers).is_ok(), "{body}");
        }
        let mut headers = HeaderMap::new();
        headers.insert("X_HTTP_Method_Override", "DELETE".parse().unwrap());
        assert!(post("", "a=1", &headers).is_err());
    }

    #[test]
    fn a_host_written_twice_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.jsonc");
        let text = r#"{"limits": {"a.test": {"read-only": true}, "a.test": {"paths": ["/x"]}}}"#;
        std::fs::write(&path, text).unwrap();
        let e = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(e.contains("a.test") && e.contains("twice"), "{e}");
    }

    #[test]
    fn an_entry_that_would_not_narrow_as_it_reads_is_refused() {
        for (host, limit) in [
            ("A.test", r#"{}"#),
            ("a.test:443", r#"{}"#),
            ("a.test", r#"{"post": ["/q"]}"#),
            ("a.test", r#"{"paths": ["api"]}"#),
            ("a.test", r#"{"paths": ["/a/*/b"]}"#),
            ("a.test", r#"{"paths": ["/a*"]}"#),
            ("a.test", r#"{"paths": ["/a?b"]}"#),
            ("a.test", r#"{"paths": ["/a/../b"]}"#),
            ("a.test", r#"{"paths": ["https://a.test/b"]}"#),
        ] {
            let limit: Limit = serde_json::from_str(limit).unwrap();
            assert!(check_entry(host, &limit).is_err(), "{host} {limit:?}");
        }
        assert!(serde_json::from_str::<Limit>(r#"{"readonly": true}"#).is_err());
    }
}
