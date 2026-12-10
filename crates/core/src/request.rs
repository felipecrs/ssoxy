//! `ssoxy request`: one HTTP request to a site, made with your session, as `curl` would send it.
//!
//! Like `mcp`, it is a `run` ([`RequestArgs::into_run`]): core reads the session, starts the
//! loopback proxy, and starts this same binary again as the command, in request mode
//! ([`serve_if_child`]). The request goes through the proxy, so the session rules are `run`'s: the
//! cookies go only to the target's site and are never printed, an expired session asks the user to
//! sign in, and the child never holds a cookie. See docs/adr/0037-the-command-tree.md.
use crate::{ask::Ask, config::RunArgs, notify::Notify};
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use std::io::{IsTerminal, Read, Write};
use url::Url;

/// The argument that starts the request half (see [`serve_if_child`]).
const CHILD: &str = "request-child";
/// The proxy's URL for the request: `{url}` with the target's path and query.
const URL_ENV: &str = "SSOXY_REQUEST_URL";
/// The proxy's per-run token, which `run` puts here.
const TOKEN_ENV: &str = "SSOXY_REQUEST_TOKEN";
/// What the user asked for besides the URL, as JSON ([`Spec`]).
const SPEC_ENV: &str = "SSOXY_REQUEST_SPEC";
/// The exit code for an HTTP status of 400 or more, as `curl --fail` has it.
pub const HTTP_ERROR: u8 = 22;
/// The largest body `--data @file` reads: a request body is a few kilobytes of JSON.
const MAX_BODY: u64 = 64 * 1024 * 1024;
/// Headers the user can't set: the session is the credential, and ssoxy's proxy uses
/// `Authorization` for its own secret.
const REFUSED: [&str; 5] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "host",
    "content-length",
];

/// The `request` subcommand: what to ask the site, and the parts of `run` that apply to it.
#[derive(Args, Debug, Clone)]
pub struct RequestArgs {
    /// The page or API endpoint to request: https://app.example.org/api/v1/me. Its site gets
    /// your session, and no other does.
    #[arg(value_name = "URL", value_parser = crate::config::parse_target)]
    pub url: Url,
    /// The HTTP method (default: GET, or POST with --data or --json).
    #[arg(short = 'X', long = "request", value_name = "METHOD")]
    pub request: Option<String>,
    /// A header to send, as `'Name: value'`. Repeatable. Not `Authorization` or `Cookie`: your
    /// session is the credential.
    #[arg(short = 'H', long = "header", value_name = "NAME: VALUE")]
    pub headers: Vec<String>,
    /// The body to send: text, `@file` to read a file, or `@-` to read standard input.
    #[arg(long, value_name = "BODY", conflicts_with = "json")]
    pub data: Option<String>,
    /// A JSON body, in the same forms as --data, sent with `Content-Type` and `Accept` set to
    /// `application/json`.
    #[arg(long, value_name = "JSON")]
    pub json: Option<String>,
    /// Print the status line and the response headers before the body.
    #[arg(short = 'i', long)]
    pub include: bool,
    /// URL opened in the browser when you need to log in (default: the site's origin).
    #[arg(long)]
    pub login_url: Option<Url>,
    /// Desktop notifications when you must act (log in, quit the browser, ...). `auto` turns them
    /// off when `CI` is set. stderr gets every message either way.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    pub notify: Notify,
    /// Native dialogs that guide you through signing in. `auto` turns them off when `CI` is set
    /// or no dialog can show; then ssoxy notifies instead.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    pub ask: Ask,
    /// Test hook, only in a build with the `test-hooks` feature: see `run`. Hidden.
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
}

/// What the child needs besides the URL.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct Spec {
    method: Option<String>,
    headers: Vec<(String, String)>,
    /// The body: text, `@file` or `@-`, as the user typed it.
    body: Option<String>,
    json: bool,
    include: bool,
}

impl RequestArgs {
    /// The `run` behind `request`: the proxy attaches the session for the URL, and the command is
    /// this binary's own request half, pointed at the proxy.
    pub fn into_run(self) -> Result<RunArgs> {
        let spec = self.spec()?;
        let origin = Url::parse(&self.url.origin().ascii_serialization())?;
        let exe = std::env::current_exe()
            .context("finding ssoxy's own path")?
            .into_string()
            .map_err(|p| anyhow!("ssoxy's own path is not valid Unicode: {p:?}"))?;
        Ok(RunArgs {
            target: self.url.clone(),
            env: vec![
                (
                    URL_ENV.to_owned(),
                    format!("{{url}}{}", &self.url[url::Position::BeforePath..]),
                ),
                (TOKEN_ENV.to_owned(), "{token}".to_owned()),
                (SPEC_ENV.to_owned(), serde_json::to_string(&spec)?),
            ],
            allow_anonymous: false, // the child sends the token on every request
            // The endpoint itself is no page to log in on.
            login_url: Some(self.login_url.unwrap_or(origin)),
            no_xhr_header: false,
            mcp: false,
            // The body goes to stdout as the site sent it, which a rewritten URL would change.
            no_rewrite: true,
            bridge: false,
            port: 0,
            notify: self.notify,
            quiet: true,
            verbatim_args: 0,
            read_on_request: false,
            terminal: false,
            ask: self.ask,
            seed_cookie: self.seed_cookie,
            no_open: self.no_open,
            state_dir: None,
            command: vec![exe, CHILD.to_owned()],
        })
    }

    /// What the user asked besides the URL, checked.
    fn spec(&self) -> Result<Spec> {
        let mut headers = Vec::new();
        for h in &self.headers {
            headers.push(header(h)?);
        }
        if let Some(m) = &self.request {
            reqwest::Method::from_bytes(m.as_bytes())
                .map_err(|_| anyhow!("-X {m}: not an HTTP method"))?;
        }
        Ok(Spec {
            method: self.request.clone(),
            headers,
            body: self.json.clone().or_else(|| self.data.clone()),
            json: self.json.is_some(),
            include: self.include,
        })
    }
}

/// `'Name: value'` as a name and a value, refusing the headers the user can't set.
fn header(h: &str) -> Result<(String, String)> {
    let (name, value) = h
        .split_once(':')
        .ok_or_else(|| anyhow!("-H {h:?}: write it as 'Name: value'"))?;
    let name = name.trim();
    HeaderName::from_bytes(name.as_bytes()).map_err(|_| anyhow!("-H {h:?}: bad header name"))?;
    let value = value.trim();
    HeaderValue::from_str(value).map_err(|_| anyhow!("-H {h:?}: bad header value"))?;
    if REFUSED.contains(&name.to_ascii_lowercase().as_str()) {
        bail!("-H {name}: ssoxy sets that one: your session is the credential");
    }
    Ok((name.to_owned(), value.to_owned()))
}

/// Runs the request half and exits when this process was started as it by `run` (see
/// [`RequestArgs::into_run`]); returns at once for any other command line. Call it first in `main`.
pub fn serve_if_child() {
    if std::env::args_os().nth(1).is_none_or(|a| a != CHILD) {
        return;
    }
    let code = match child() {
        Ok(code) => code,
        Err(e) => {
            crate::eprintln!("ssoxy: {e:#}");
            70
        }
    };
    std::process::exit(code.into());
}

fn child() -> Result<u8> {
    let var =
        |name| std::env::var(name).with_context(|| format!("{name} is not set; run `request`"));
    let url = Url::parse(&var(URL_ENV)?).context("parsing the request's URL")?;
    let token = var(TOKEN_ENV)?;
    let spec: Spec = serde_json::from_str(&var(SPEC_ENV)?).context("reading the request")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")?
        .block_on(send(url, &token, spec, std::io::stdout().lock()))
}

/// Sends the request to `url`, the proxy's, with `token`, and writes the answer to `out`. The exit
/// code: 0, or [`HTTP_ERROR`] for a status of 400 or more.
async fn send(url: Url, token: &str, spec: Spec, mut out: impl Write) -> Result<u8> {
    let client = crate::upstream::http_client()
        .no_proxy() // the proxy is on loopback; HTTP_PROXY must not catch it
        // A redirect is the server's answer, as for curl without -L: the proxy leaves it alone.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client")?;
    let body = spec.body.as_deref().map(body).transpose()?;
    let method = match (&spec.method, &body) {
        (Some(m), _) => reqwest::Method::from_bytes(m.as_bytes())?,
        (None, Some(_)) => reqwest::Method::POST,
        (None, None) => reqwest::Method::GET,
    };
    let mut req = client
        .request(method, url)
        .header(AUTHORIZATION, format!("Bearer {token}"));
    for (name, value) in &spec.headers {
        req = req.header(name, value);
    }
    if spec.json {
        req = req
            .header(CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json");
    }
    if let Some(b) = body {
        req = req.body(b);
    }
    let mut resp = req.send().await.context("the request failed")?;
    let status = resp.status();
    let terminal = out_is_terminal();
    if spec.include {
        let mut head = format!("{:?} {status}\r\n", resp.version());
        for (name, value) in resp.headers() {
            head += &format!("{name}: {}\r\n", String::from_utf8_lossy(value.as_bytes()));
        }
        head += "\r\n";
        out.write_all(shown(head.as_bytes(), terminal).as_slice())?;
    }
    while let Some(chunk) = resp.chunk().await.context("reading the answer")? {
        out.write_all(&shown(&chunk, terminal))?;
    }
    out.flush()?;
    if status.as_u16() >= 400 {
        crate::eprintln!("ssoxy: the server answered {status}");
        return Ok(HTTP_ERROR);
    }
    Ok(0)
}

/// The request body `text` stands for: itself, a file's content for `@file`, or standard input's
/// for `@-`.
fn body(text: &str) -> Result<Vec<u8>> {
    let Some(file) = text.strip_prefix('@') else {
        return Ok(text.as_bytes().to_vec());
    };
    let mut bytes = Vec::new();
    match file {
        "-" => std::io::stdin()
            .lock()
            .take(MAX_BODY)
            .read_to_end(&mut bytes),
        path => std::fs::File::open(path)
            .with_context(|| format!("reading {path}"))?
            .take(MAX_BODY)
            .read_to_end(&mut bytes),
    }
    .context("reading the body")?;
    Ok(bytes)
}

fn out_is_terminal() -> bool {
    std::io::stdout().is_terminal()
}

/// `bytes` as they go to stdout: unchanged, except to a terminal, where the control characters a
/// site could use to write on the user's screen (all but line breaks and tabs) show as `\u{..}`.
fn shown(bytes: &[u8], terminal: bool) -> Vec<u8> {
    if !terminal {
        return bytes.to_vec();
    }
    let text = String::from_utf8_lossy(bytes);
    text.chars()
        .map(
            |c| match c.is_control() && !matches!(c, '\n' | '\r' | '\t') {
                true => c.escape_unicode().to_string(),
                false => c.to_string(),
            },
        )
        .collect::<String>()
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        request: RequestArgs,
    }

    fn parse(args: &[&str]) -> Result<RequestArgs, clap::Error> {
        let head = ["ssoxy request", "https://app.test/api/me"];
        Ok(Cli::try_parse_from(head.iter().chain(args))?.request)
    }

    #[test]
    fn a_body_makes_it_a_post_and_json_sets_the_content_type() {
        let r = parse(&[]).unwrap();
        let spec = r.spec().unwrap();
        assert_eq!((spec.method, spec.body, spec.json), (None, None, false));
        let r = parse(&["--json", r#"{"q": 1}"#, "-i"]).unwrap();
        let spec = r.spec().unwrap();
        assert_eq!(spec.body.as_deref(), Some(r#"{"q": 1}"#));
        assert!(spec.json && spec.include);
        assert!(parse(&["--data", "a", "--json", "b"]).is_err());
    }

    #[test]
    fn the_method_and_headers_are_checked_before_anything_starts() {
        let spec = parse(&["-X", "PUT", "-H", "X-Thing:  a b "])
            .unwrap()
            .spec()
            .unwrap();
        assert_eq!(spec.method.as_deref(), Some("PUT"));
        assert_eq!(spec.headers, [("X-Thing".to_owned(), "a b".to_owned())]);
        let bad = |args: &[&str]| parse(args).unwrap().spec().unwrap_err().to_string();
        assert!(bad(&["-X", "not a method"]).contains("not an HTTP method"));
        assert!(bad(&["-H", "NoColon"]).contains("'Name: value'"));
        for name in ["Authorization", "cookie", "Host", "Proxy-Authorization"] {
            let e = bad(&["-H", &format!("{name}: x")]);
            assert!(e.contains("your session is the credential"), "{e}");
        }
    }

    #[test]
    fn the_run_behind_it_sends_the_session_to_the_urls_site_only() {
        let run = parse(&["--json", "{}"]).unwrap().into_run().unwrap();
        assert_eq!(run.target.as_str(), "https://app.test/api/me");
        assert_eq!(run.login_url.unwrap().as_str(), "https://app.test/");
        assert!(run.no_rewrite && !run.bridge);
        let env: std::collections::HashMap<_, _> = run.env.into_iter().collect();
        assert_eq!(env[URL_ENV], "{url}/api/me");
        assert_eq!(env[TOKEN_ENV], "{token}");
        assert!(env[SPEC_ENV].contains(r#""json":true"#));
        // No cookie, and not the token, is in the spec the user's arguments make.
        assert!(!env[SPEC_ENV].contains("{token}"));
        assert_eq!(run.command[1], CHILD);
    }

    #[test]
    fn a_terminal_gets_no_escape_sequences_but_a_pipe_gets_every_byte() {
        let hostile = b"ok\x1b]52;c;aGk=\x07 \x9b2J\n\tdone";
        let to_terminal = String::from_utf8(shown(hostile, true)).unwrap();
        assert!(!to_terminal.contains('\x1b'), "{to_terminal}");
        assert!(to_terminal.contains("\\u{1b}") && to_terminal.contains("\n\tdone"));
        assert_eq!(shown(hostile, false), hostile);
        assert_eq!(shown(&[0xff, 0xfe], false), [0xff, 0xfe]);
    }

    /// A server that answers one request with `answer` and sends back what it received.
    async fn once(answer: &'static str) -> (Url, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!(
            "http://{}/api?x=1",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let seen = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut got = vec![0; 8192];
            let n = conn.read(&mut got).await.unwrap();
            conn.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&got[..n]).into_owned()
        });
        (url, seen)
    }

    #[tokio::test]
    async fn it_sends_the_token_and_prints_the_body_and_exits_zero() {
        let (url, seen) = once("HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nbody").await;
        let spec = parse(&["--json", r#"{"q":1}"#, "-H", "X-A: b"])
            .unwrap()
            .spec()
            .unwrap();
        let mut out = Vec::new();
        let code = send(url, "tok", spec, &mut out).await.unwrap();
        assert_eq!((code, out.as_slice()), (0, &b"body"[..]));
        let request = seen.await.unwrap().to_ascii_lowercase();
        assert!(request.starts_with("post /api?x=1 "), "{request}");
        for line in [
            "authorization: bearer tok",
            "x-a: b",
            "content-type: application/json",
        ] {
            assert!(request.contains(line), "{line}: {request}");
        }
        assert!(request.ends_with(r#"{"q":1}"#), "{request}");
    }

    #[tokio::test]
    async fn an_http_error_exits_22_and_include_shows_the_headers() {
        let (url, _) =
            once("HTTP/1.1 404 Not Found\r\nx-why: gone\r\ncontent-length: 2\r\n\r\nno").await;
        let spec = parse(&["-i"]).unwrap().spec().unwrap();
        let mut out = Vec::new();
        assert_eq!(send(url, "t", spec, &mut out).await.unwrap(), HTTP_ERROR);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("HTTP/1.1 404 Not Found\r\n"), "{out}");
        assert!(
            out.contains("x-why: gone") && out.ends_with("\r\n\r\nno"),
            "{out}"
        );
    }

    #[test]
    fn a_body_is_text_or_a_file() {
        assert_eq!(body("plain").unwrap(), b"plain");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("b.json");
        std::fs::write(&file, b"{\"a\":1}").unwrap();
        let at = format!("@{}", file.display());
        assert_eq!(body(&at).unwrap(), b"{\"a\":1}");
        assert!(format!("{:#}", body("@/no/such/file").unwrap_err()).contains("reading"));
    }
}
