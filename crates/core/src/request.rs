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
/// The proxy's URL, which `run` puts here.
const URL_ENV: &str = "SSOXY_REQUEST_URL";
/// The target's path and query.
const PATH_ENV: &str = "SSOXY_REQUEST_PATH";
/// The proxy's per-run token, which `run` puts here.
const TOKEN_ENV: &str = "SSOXY_REQUEST_TOKEN";
/// What the user asked for besides the URL, as JSON ([`Spec`]).
const SPEC_ENV: &str = "SSOXY_REQUEST_SPEC";
/// The exit code for an HTTP status of 400 or more, as `curl --fail` has it.
pub const HTTP_ERROR: u8 = 22;
/// The exit code when the session expired and the user has to sign in, or `limits` refused the
/// request: ssoxy's, not the site's. The allow list's refusal and the extension's exit 1 as well:
/// the words tell them apart ([`crate::expiry::EXPIRED_PREFIX`], [`crate::limits::REFUSED_PREFIX`],
/// [`crate::allow::NOT_IN_ALLOW`]).
pub const NEEDS_YOU: u8 = 1;
/// The largest body `--data @file` reads: a request body is a few kilobytes of JSON.
const MAX_BODY: u64 = 64 * 1024 * 1024;
/// How much of a 401's or 403's body is read to tell ssoxy's own answer from the site's.
const MAX_SIGN_IN_ANSWER: usize = 64 * 1024;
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
    /// Sign the request with Google's session header, as the web app at this origin, such as
    /// `https://app.example.org`: the URL is the API host the app calls. ssoxy adds
    /// `Authorization: SAPISIDHASH ...` from the session's `SAPISID` cookies.
    #[arg(long, value_name = "ORIGIN", value_parser = crate::config::parse_origin)]
    pub sapisid_origin: Option<String>,
    /// The overlay card when you must act (log in, quit the browser, ...). `auto` turns it off when
    /// `CI` is set or there is no desktop. stderr gets every message either way.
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
        let mut spec = self.spec()?;
        // A page's headers go around the child: see `RunArgs::headers_as_written`.
        let as_written = spec
            .headers
            .extract_if(.., |(name, _)| of_a_page(name))
            .map(|(name, value)| Ok((name.parse()?, value.parse()?)))
            .collect::<Result<_>>()?;
        let origin = Url::parse(&self.url.origin().ascii_serialization())?;
        let exe = std::env::current_exe()
            .context("finding ssoxy's own path")?
            .into_string()
            .map_err(|p| anyhow!("ssoxy's own path is not valid Unicode: {p:?}"))?;
        Ok(RunArgs {
            target: self.url.clone(),
            env: vec![
                (URL_ENV.to_owned(), "{url}".to_owned()),
                (TOKEN_ENV.to_owned(), "{token}".to_owned()),
            ],
            verbatim_env: vec![
                (
                    PATH_ENV.to_owned(),
                    self.url[url::Position::BeforePath..].to_owned(),
                ),
                (SPEC_ENV.to_owned(), serde_json::to_string(&spec)?),
            ],
            headers_as_written: as_written,
            allow_anonymous: false, // the child sends the token on every request
            limits: Default::default(),
            // The endpoint itself is no page to log in on.
            login_url: Some(self.login_url.unwrap_or(origin)),
            // A web app's own calls to its API host do not carry it.
            no_xhr_header: self.sapisid_origin.is_some(),
            sapisid_origin: self.sapisid_origin,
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

/// Whether a browser sets the header `name` on a page's requests, and the proxy its own for the
/// site: `Origin`, `Referer`, `X-Requested-With` or a `Sec-Fetch-*`.
fn of_a_page(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "origin" | "referer" | "x-requested-with")
        || name.starts_with("sec-fetch-")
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
    let url =
        Url::parse(&(var(URL_ENV)? + &var(PATH_ENV)?)).context("parsing the request's URL")?;
    let token = var(TOKEN_ENV)?;
    let spec: Spec = serde_json::from_str(&var(SPEC_ENV)?).context("reading the request")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")?
        .block_on(send(url, &token, spec, std::io::stdout().lock()))
}

/// Sends the request to `url`, the proxy's, with `token`, and writes the answer to `out`. The exit
/// code: 0, [`HTTP_ERROR`] for a status of 400 or more, or [`NEEDS_YOU`] when ssoxy itself answered
/// that the session expired or that `limits` refused the request: the site said nothing, so `out`
/// gets nothing.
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
        // The defaults, for a header the user didn't give: theirs replaces them, not joins them.
        let given = |name: &str| {
            spec.headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case(name))
        };
        if !given("content-type") {
            req = req.header(CONTENT_TYPE, "application/json");
        }
        if !given("accept") {
            req = req.header(reqwest::header::ACCEPT, "application/json");
        }
    }
    if let Some(b) = body {
        req = req.body(b);
    }
    let mut resp = req.send().await.context("the request failed")?;
    let status = resp.status();
    // A 401 or 403 may be ssoxy's own answer, which the user must act on: its body is held until
    // it is known which.
    let mut held = Vec::new();
    if matches!(status.as_u16(), 401 | 403) {
        while held.len() < MAX_SIGN_IN_ANSWER {
            match resp.chunk().await.context("reading the answer")? {
                Some(chunk) => held.extend_from_slice(&chunk),
                None => break,
            }
        }
        if let Some(message) = own_answer(status.as_u16(), &held) {
            // ssoxy's own words: where to sign in, and how long to wait when a login is too
            // recent, or what `limits` refused.
            crate::eprintln!("{}", String::from_utf8_lossy(&escaped(message.as_bytes())));
            return Ok(NEEDS_YOU);
        }
    }
    let mut shown = Shown::new(out_is_terminal());
    if spec.include {
        let mut head = format!("{:?} {status}\r\n", resp.version());
        for (name, value) in resp.headers() {
            head += &format!("{name}: {}\r\n", String::from_utf8_lossy(value.as_bytes()));
        }
        head += "\r\n";
        out.write_all(&shown.push(head.as_bytes()))?;
    }
    out.write_all(&shown.push(&held))?;
    while let Some(chunk) = resp.chunk().await.context("reading the answer")? {
        out.write_all(&shown.push(&chunk))?;
    }
    out.write_all(&shown.finish())?;
    out.flush()?;
    if status.as_u16() >= 400 {
        crate::eprintln!("ssoxy: the server answered {status}");
        return Ok(HTTP_ERROR);
    }
    Ok(0)
}

/// What ssoxy's own answer says, when `body` is that answer and not the site's: a 401 for a
/// session that expired, a 403 for a request `limits` refused. JSON with its `error`, or the text
/// that a client taking no JSON gets. A site that imitates it only changes the exit code and what
/// stderr says, which is escaped.
fn own_answer(status: u16, body: &[u8]) -> Option<String> {
    let (code, prefix) = match status {
        401 => ("session_expired", crate::expiry::EXPIRED_PREFIX),
        _ => ("not_permitted", crate::limits::REFUSED_PREFIX),
    };
    let message = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(json) if json["error"] == code => json["message"].as_str()?.to_owned(),
        Ok(_) => return None,
        Err(_) => std::str::from_utf8(body).ok()?.trim().to_owned(),
    };
    message.starts_with(prefix).then_some(message)
}

/// The request body `text` stands for: itself, a file's content for `@file`, or standard input's
/// for `@-`, which can't be longer than [`MAX_BODY`].
fn body(text: &str) -> Result<Vec<u8>> {
    let Some(file) = text.strip_prefix('@') else {
        return Ok(text.as_bytes().to_vec());
    };
    match file {
        "-" => read_up_to(std::io::stdin().lock(), MAX_BODY),
        path => read_up_to(
            std::fs::File::open(path).with_context(|| format!("reading {path}"))?,
            MAX_BODY,
        ),
    }
}

/// All of `from`, which must not be more than `limit` bytes: sending the first part of a body as if
/// it were the whole would write a wrong record on the site.
fn read_up_to(from: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(limit + 1)
        .read_to_end(&mut bytes)
        .context("reading the body")?;
    if bytes.len() as u64 > limit {
        bail!(
            "the body is over {} MiB, which ssoxy doesn't send",
            limit >> 20
        );
    }
    Ok(bytes)
}

fn out_is_terminal() -> bool {
    std::io::stdout().is_terminal()
}

/// The answer's bytes as they go to stdout: unchanged, except to a terminal, where the control
/// characters a site could use to write on the user's screen (all but line breaks and tabs) show as
/// `\u{..}`. A character that a chunk of the answer ends in the middle of waits for the next chunk,
/// so that it prints whole.
struct Shown {
    terminal: bool,
    /// The start of a character, from the end of the last chunk.
    held: Vec<u8>,
}

impl Shown {
    fn new(terminal: bool) -> Self {
        Self {
            terminal,
            held: Vec::new(),
        }
    }

    /// What to write for `chunk`.
    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if !self.terminal {
            return chunk.to_vec();
        }
        self.held.extend_from_slice(chunk);
        let ready = self.held.len() - unfinished_char(&self.held);
        let out = escaped(&self.held[..ready]);
        self.held.drain(..ready);
        out
    }

    /// What to write for what is left once the answer ends: a character that never finished is an
    /// invalid one.
    fn finish(&mut self) -> Vec<u8> {
        escaped(&std::mem::take(&mut self.held))
    }
}

/// How many bytes at the end of `bytes` are the start of a UTF-8 character that more bytes finish:
/// at most 3.
fn unfinished_char(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        // Continuation bytes (10xxxxxx) go on to the byte before; a lead byte says how long it is.
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let len = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return 0,
        };
        return if back < len { back } else { 0 };
    }
    0
}

/// `bytes` with each control character but a line break or a tab written out.
fn escaped(bytes: &[u8]) -> Vec<u8> {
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
        assert_eq!(env[URL_ENV], "{url}");
        assert_eq!(env[TOKEN_ENV], "{token}");
        // What the user sent is not among the values `run` fills.
        assert_eq!(env.len(), 2);
        let sent: std::collections::HashMap<_, _> = run.verbatim_env.into_iter().collect();
        assert_eq!(sent[PATH_ENV], "/api/me");
        assert!(sent[SPEC_ENV].contains(r#""json":true"#));
        assert_eq!(run.command[1], CHILD);
    }

    #[test]
    fn a_terminal_gets_no_escape_sequences_but_a_pipe_gets_every_byte() {
        let hostile = b"ok\x1b]52;c;aGk=\x07 \x9b2J\n\tdone";
        let mut terminal = Shown::new(true);
        let to_terminal = String::from_utf8(terminal.push(hostile)).unwrap();
        assert!(!to_terminal.contains('\x1b'), "{to_terminal}");
        assert!(to_terminal.contains("\\u{1b}") && to_terminal.contains("\n\tdone"));
        let mut pipe = Shown::new(false);
        assert_eq!(pipe.push(hostile), hostile);
        assert_eq!(pipe.push(&[0xff, 0xfe]), [0xff, 0xfe]);
        assert!(pipe.finish().is_empty());
    }

    /// A character that the network splits between two chunks prints whole on a terminal, as one
    /// that came in one chunk does, wherever the split falls.
    #[test]
    fn a_character_split_between_chunks_prints_whole_on_a_terminal() {
        let text = "caf\u{e9} \u{20ac}5 \u{1f600}!";
        for cut in 0..=text.len() {
            let (first, second) = text.as_bytes().split_at(cut);
            let mut terminal = Shown::new(true);
            let mut out = terminal.push(first);
            out.extend(terminal.push(second));
            out.extend(terminal.finish());
            assert_eq!(String::from_utf8(out).unwrap(), text, "cut at {cut}");
        }
        // A character that never finishes is an invalid one, shown once the answer ends.
        let mut terminal = Shown::new(true);
        assert_eq!(terminal.push(b"ok\xe2\x82"), b"ok");
        assert_eq!(String::from_utf8(terminal.finish()).unwrap(), "\u{fffd}");
    }

    #[test]
    fn only_ssoxy_s_own_answers_are_taken_for_one() {
        let own = br#"{"error":"session_expired","message":"ssoxy: the session for https://a.test expired; sign in"}"#;
        let said = Some("ssoxy: the session for https://a.test expired; sign in".to_owned());
        assert_eq!(own_answer(401, own), said);
        assert_eq!(
            own_answer(
                401,
                b"ssoxy: the session for https://a.test expired; sign in\n"
            ),
            said
        );
        let refused = br#"{"error":"not_permitted","message":"ssoxy: not_permitted: no"}"#;
        assert_eq!(
            own_answer(403, refused),
            Some("ssoxy: not_permitted: no".to_owned())
        );
        assert_eq!(own_answer(403, b"Forbidden"), None);
        // A site's own 401 is the site's, even one that names the same error.
        let site = br#"{"error":"session_expired","message":"please log in again"}"#;
        assert_eq!(own_answer(401, site), None);
        assert_eq!(own_answer(401, br#"{"error":"unauthorized"}"#), None);
        assert_eq!(own_answer(401, b"Unauthorized"), None);
        assert_eq!(own_answer(401, b""), None);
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

    /// A body past the limit is an error: the first part of it sent as the whole would write a
    /// wrong record on the site.
    #[test]
    fn a_body_over_the_limit_is_refused_not_cut() {
        assert_eq!(read_up_to(&b"12345"[..], 5).unwrap(), b"12345");
        let e = read_up_to(&b"123456"[..], 5).unwrap_err();
        assert!(format!("{e:#}").contains("the body is over"), "{e:#}");
    }

    #[tokio::test]
    async fn json_sets_the_two_headers_the_user_did_not_give() {
        let (url, seen) = once("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        let spec = parse(&[
            "--json",
            "{}",
            "-H",
            "content-type: application/vnd.api+json",
        ])
        .unwrap()
        .spec()
        .unwrap();
        send(url, "t", spec, Vec::new()).await.unwrap();
        let request = seen.await.unwrap().to_ascii_lowercase();
        // One Content-Type, the user's; Accept is still the default.
        assert_eq!(request.matches("content-type:").count(), 1, "{request}");
        assert!(
            request.contains("content-type: application/vnd.api+json"),
            "{request}"
        );
        assert!(request.contains("accept: application/json"), "{request}");
    }

    #[tokio::test]
    async fn a_401_that_is_ssoxy_s_expired_session_exits_for_the_user_and_prints_nothing() {
        let own = r#"{"error":"session_expired","message":"ssoxy: the session for https://a.test expired"}"#;
        let answer = Box::leak(
            format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\n\r\n{own}",
                own.len()
            )
            .into_boxed_str(),
        );
        let (url, _) = once(answer).await;
        let mut out = Vec::new();
        let spec = parse(&[]).unwrap().spec().unwrap();
        let code = send(url, "t", spec, &mut out).await.unwrap();
        assert_eq!((code, out.as_slice()), (NEEDS_YOU, &b""[..]));
        // The site's own 401 is its answer, with the status's exit code.
        let (url, _) = once("HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\n\r\nno").await;
        let mut out = Vec::new();
        let spec = parse(&[]).unwrap().spec().unwrap();
        let code = send(url, "t", spec, &mut out).await.unwrap();
        assert_eq!((code, out.as_slice()), (HTTP_ERROR, &b"no"[..]));
    }
}
