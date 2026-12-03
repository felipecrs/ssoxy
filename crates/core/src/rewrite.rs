//! The site's own URLs where the command shows ssoxy's local ones. See
//! docs/adr/0016-show-the-sites-own-urls.md.
//!
//! The command reaches the site at ssoxy's `http://127.0.0.1:<port>` ({url}) or, as its HTTP proxy,
//! at `http://ssoxy.invalid` ({proxy}), so the links it builds from that base, prints, logs or
//! returns to an MCP host are dead outside the run. [`Rewrite`] turns them back into the site's
//! origin as the bytes go by: the proxy sends every path to the site as it is, so only the origin
//! differs. [`relay`] puts it between the command's output and ssoxy's.
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::borrow::Cow;
use url::Url;

mod relay;
pub(crate) use relay::relay;

/// The address a command that uses ssoxy as its HTTP proxy gives the site (ADR 0013).
const FORWARD: &str = "http://ssoxy.invalid";

/// Bytes past a match that decide whether it ends there: `http://ssoxy.invalid.example` names
/// another host, and so does `http%3A%2F%2Fssoxy.invalid%3A8080` (`%3A` is a `:`).
const LOOKAHEAD: usize = 4;

/// Every form of ssoxy's local origins that a command may print, each with the site's origin in the
/// same form: as is, JSON-escaped (`http:\/\/`), and percent-encoded, as in `?redirect=`, with or
/// without its `/` encoded. Nothing else changes: a URL that carries credentials
/// (`http://ssoxy:<token>@127.0.0.1:<port>`, what {proxy} becomes) has them before the host and
/// stays as it is, token included.
pub(crate) struct Rewrite {
    needles: Vec<Needle>,
}

struct Needle {
    from: Vec<u8>,
    to: Vec<u8>,
    /// The match is a host name, which `.` or `-` would continue; else it ends in a port, which a
    /// digit would continue.
    host: bool,
}

/// Unreserved characters stay as they are; the rest is encoded, as `encodeURIComponent` and Go's
/// `url.QueryEscape` do.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
/// As [`COMPONENT`], but `/` stays: Python's `urllib.parse.quote`.
const PATH: &AsciiSet = &COMPONENT.remove(b'/');

impl Rewrite {
    /// `local` is ssoxy's `http://127.0.0.1:<port>`; `site` the target.
    pub(crate) fn new(local: &str, site: &Url) -> Self {
        let site = site.origin().ascii_serialization();
        let mut needles = Vec::new();
        for (from, host) in [(local, false), (FORWARD, true)] {
            let json = |s: &str| s.replace('/', "\\/");
            let mut forms = vec![(from.to_owned(), site.clone()), (json(from), json(&site))];
            for set in [COMPONENT, PATH] {
                let percent = |s: &str| utf8_percent_encode(s, set).to_string();
                let (upper, upper_to) = (percent(from), percent(&site));
                // Hosts are lowercase already, so only the hex digits change case.
                forms.push((upper.to_ascii_lowercase(), upper_to.to_ascii_lowercase()));
                forms.push((upper, upper_to));
            }
            for (from, to) in forms {
                if needles.iter().all(|n: &Needle| n.from != from.as_bytes()) {
                    let (from, to) = (from.into_bytes(), to.into_bytes());
                    needles.push(Needle { from, to, host });
                }
            }
        }
        Self { needles }
    }

    /// Rewrites `data` into `out` and returns how much of it was read. Unless `end` says nothing
    /// follows, what may be the start of a match is left unread, for the caller to pass again with
    /// what comes next.
    fn feed(&self, data: &[u8], end: bool, out: &mut Vec<u8>) -> usize {
        let mut copied = 0;
        let mut at = 0;
        let http = memchr::memmem::Finder::new(b"http");
        'scan: while let Some(i) = http.find(&data[at..]).map(|i| at + i) {
            let rest = &data[i..];
            at = i + 1;
            // Every form starts with `http:` or `http%`, and most URLs in text with neither.
            if !matches!(rest.get(4), None | Some(b':' | b'%')) {
                continue;
            }
            for n in &self.needles {
                let found = if let Some(after) = rest.strip_prefix(n.from.as_slice()) {
                    n.ends(after, end)
                } else if !end && n.from.starts_with(rest) {
                    None
                } else {
                    Some(false)
                };
                match found {
                    Some(false) => {}
                    // Undecided until more bytes come.
                    None => {
                        out.extend_from_slice(&data[copied..i]);
                        return i;
                    }
                    Some(true) => {
                        out.extend_from_slice(&data[copied..i]);
                        out.extend_from_slice(&n.to);
                        copied = i + n.from.len();
                        at = copied;
                        continue 'scan;
                    }
                }
            }
        }
        // `h`, `ht` or `htt` at the very end waits for what comes next.
        let tail = data.len().saturating_sub(3).max(at);
        if !end && let Some(k) = (tail..data.len()).find(|&k| b"http".starts_with(&data[k..])) {
            out.extend_from_slice(&data[copied..k]);
            return k;
        }
        out.extend_from_slice(&data[copied..]);
        data.len()
    }
}

/// The host's message for a stdio MCP server (`run --mcp`). A resource URI is the server's own
/// name for something it listed, so one that went out as the site's ([`Rewrite`]) comes back
/// to the server as the address it knows, `local`. Nothing else the host sends changes: a site
/// URL in a tool's arguments may be data the tool stores, such as a link in a dashboard, where
/// the local address would be wrong for everyone.
pub(crate) fn to_server<'a>(line: &'a [u8], local: &str, site: &Url) -> Cow<'a, [u8]> {
    const URI: [(&str, &str); 4] = [
        ("resources/read", "/params/uri"),
        ("resources/subscribe", "/params/uri"),
        ("resources/unsubscribe", "/params/uri"),
        ("completion/complete", "/params/ref/uri"),
    ];
    // Most messages are neither: skip parsing them.
    if memchr::memmem::find(line, b"uri").is_none() {
        return Cow::Borrowed(line);
    }
    let Ok(mut msg) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Cow::Borrowed(line);
    };
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let Some((_, path)) = URI.iter().find(|(m, _)| *m == method) else {
        return Cow::Borrowed(line);
    };
    let site = site.origin().ascii_serialization();
    let Some(uri) = msg.pointer_mut(path) else {
        return Cow::Borrowed(line);
    };
    let Some(rest) = uri.as_str().and_then(|u| u.strip_prefix(site.as_str())) else {
        return Cow::Borrowed(line);
    };
    if !(rest.is_empty() || rest.starts_with(['/', '?', '#'])) {
        return Cow::Borrowed(line);
    }
    *uri = format!("{local}{rest}").into();
    let mut out = serde_json::to_vec(&msg).unwrap_or_else(|_| line.to_vec());
    if line.ends_with(b"\n") {
        out.push(b'\n');
    }
    Cow::Owned(out)
}

impl Needle {
    /// Whether a match ends before `after`, or `None` until enough of it has come. It doesn't when
    /// a digit continues the port, or when a letter, digit, `-` or `_` continues the host name, or
    /// `.` or `:` (`%3A` encoded) followed by a letter or digit: another host, or a port given.
    fn ends(&self, after: &[u8], end: bool) -> Option<bool> {
        if after.len() < LOOKAHEAD && !end {
            return None;
        }
        let word = |b: u8| b.is_ascii_alphanumeric();
        let (first, second) = match after {
            [b'%', b'3', b'A' | b'a', rest @ ..] => (Some(b':'), rest.first().copied()),
            _ => (after.first().copied(), after.get(1).copied()),
        };
        Some(match (first, second) {
            (None, _) => true,
            (Some(b), _) if !self.host && b.is_ascii_digit() => false,
            (Some(b), _) if self.host && (word(b) || b == b'-' || b == b'_') => false,
            (Some(b'.' | b':'), Some(b)) => !word(b),
            _ => true,
        })
    }
}

/// A stream through a [`Rewrite`]: the start of a match at the end of one chunk waits for the
/// next.
pub(crate) struct Stream<'a> {
    rewrite: &'a Rewrite,
    held: Vec<u8>,
}

impl<'a> Stream<'a> {
    pub(crate) fn new(rewrite: &'a Rewrite) -> Self {
        Self {
            rewrite,
            held: Vec::new(),
        }
    }

    /// Rewrites `chunk` into `out`, but for what may be the start of a match.
    pub(crate) fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        let data = if self.held.is_empty() {
            Cow::Borrowed(chunk)
        } else {
            let mut held = std::mem::take(&mut self.held);
            held.extend_from_slice(chunk);
            Cow::Owned(held)
        };
        let read = self.rewrite.feed(&data, false, out);
        self.held.extend_from_slice(&data[read..]);
    }

    /// Whether bytes wait for the next chunk.
    pub(crate) fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// The bytes held back, as if the stream ended there: at its end, or when nothing more came
    /// for a moment, so that a prompt is never kept from the user.
    pub(crate) fn flush(&mut self, out: &mut Vec<u8>) {
        let held = std::mem::take(&mut self.held);
        self.rewrite.feed(&held, true, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "http://127.0.0.1:5555";

    fn rewrite(site: &str) -> Rewrite {
        Rewrite::new(LOCAL, &Url::parse(site).unwrap())
    }

    /// `input` through a stream in chunks of `size` bytes.
    fn streamed(r: &Rewrite, input: &str, size: usize) -> String {
        let mut s = Stream::new(r);
        let mut out = Vec::new();
        for chunk in input.as_bytes().chunks(size) {
            s.push(chunk, &mut out);
        }
        s.flush(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn maps_every_local_form_to_the_site_s() {
        let r = rewrite("https://grafana.example.org/grafana/");
        // `feed` looks only at an `http` followed by one of these.
        assert!(r.needles.iter().all(|n| matches!(n.from[4], b':' | b'%')));
        let cases = [
            (
                "Logged in to http://127.0.0.1:5555/grafana/d/abc?x=1",
                "Logged in to https://grafana.example.org/grafana/d/abc?x=1",
            ),
            (
                "see http://127.0.0.1:5555.",
                "see https://grafana.example.org.",
            ),
            (
                r#"{"url":"http:\/\/127.0.0.1:5555\/d\/abc"}"#,
                r#"{"url":"https:\/\/grafana.example.org\/d\/abc"}"#,
            ),
            (
                "/login?redirect=http%3A%2F%2F127.0.0.1%3A5555%2Fd%2Fabc",
                "/login?redirect=https%3A%2F%2Fgrafana.example.org%2Fd%2Fabc",
            ),
            (
                "?r=http%3a%2f%2f127.0.0.1%3a5555%2f",
                "?r=https%3a%2f%2fgrafana.example.org%2f",
            ),
            (
                "GET http://ssoxy.invalid/api/v1/apps: 404",
                "GET https://grafana.example.org/api/v1/apps: 404",
            ),
            ("(http://ssoxy.invalid)", "(https://grafana.example.org)"),
            (
                r#""http:\/\/ssoxy.invalid\/x""#,
                r#""https:\/\/grafana.example.org\/x""#,
            ),
            (
                "u=http%3A%2F%2Fssoxy.invalid%2Fx",
                "u=https%3A%2F%2Fgrafana.example.org%2Fx",
            ),
            (
                "at http://ssoxy.invalid: refused",
                "at https://grafana.example.org: refused",
            ),
            // Python's `urllib.parse.quote(url)`, which leaves `/` as it is.
            (
                "next=http%3A//127.0.0.1%3A5555/d",
                "next=https%3A//grafana.example.org/d",
            ),
            (
                "next=http%3A//ssoxy.invalid%3F",
                "next=https%3A//grafana.example.org%3F",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(streamed(&r, input, 4096), want, "{input}");
        }
    }

    #[test]
    fn keeps_a_site_port_and_encodes_it_like_the_rest() {
        let r = rewrite("https://app.test:8443");
        assert_eq!(
            streamed(
                &r,
                "x=http%3A%2F%2F127.0.0.1%3A5555%2Fa http://127.0.0.1:5555/a",
                7
            ),
            "x=https%3A%2F%2Fapp.test%3A8443%2Fa https://app.test:8443/a"
        );
    }

    #[test]
    fn leaves_everything_else_alone() {
        let r = rewrite("https://app.test");
        for input in [
            "http://127.0.0.1:55551/x",
            "http://127.0.0.1:555/x",
            "https://127.0.0.1:5555/x",
            "http://localhost:5555/x",
            "http://ssoxy.invalid.example.org/x",
            "http://ssoxy.invalidx/x",
            "http://ssoxy.invalid-x/x",
            "http://ssoxy.invalid:8080/x",
            "u=http%3A%2F%2Fssoxy.invalid%3A8080%2Fx",
            "u=http%3a%2f%2fssoxy.invalid%3a8080",
            "http://127.0.0.1:5555.evil.test/x",
            "connected to 127.0.0.1 port 5555",
            "hhhhttp:/ http:// h",
            "binary \u{0}\u{ff} http:/\\/127.0.0.1:5555",
        ] {
            assert_eq!(streamed(&r, input, 3), input);
        }
    }

    /// The URL {proxy} becomes has the per-run token before the host, so it is no match: rewritten,
    /// it would be a link that sends the token to the site.
    #[test]
    fn never_moves_the_token_onto_the_site() {
        let r = rewrite("https://app.test");
        let secret = "0123456789abcdef";
        let input =
            format!("HTTP_PROXY=http://ssoxy:{secret}@127.0.0.1:5555 then http://127.0.0.1:5555/");
        let out = streamed(&r, &input, 5);
        assert_eq!(
            out,
            format!("HTTP_PROXY=http://ssoxy:{secret}@127.0.0.1:5555 then https://app.test/")
        );
        assert!(!out.contains(&format!("{secret}@app.test")));
        // The token never appears where it was not.
        let out = streamed(&r, "http://127.0.0.1:5555/x http://ssoxy.invalid/y", 1);
        assert!(!out.contains(secret));
    }

    /// A URL split anywhere between two chunks comes out the same as whole.
    #[test]
    fn rewrites_across_every_chunk_boundary() {
        let r = rewrite("https://app.test");
        let input = "h ht htt hhttp a http://127.0.0.1:5555/b \"http:\\/\\/ssoxy.invalid\\/c\" \
                     d=http%3A%2F%2F127.0.0.1%3A5555 http://127.0.0.1:55559 e";
        let want = "h ht htt hhttp a https://app.test/b \"https:\\/\\/app.test\\/c\" \
                    d=https%3A%2F%2Fapp.test http://127.0.0.1:55559 e";
        for size in 1..=input.len() {
            assert_eq!(streamed(&r, input, size), want, "chunks of {size}");
        }
        // And at every split into two.
        for split in 0..=input.len() {
            let mut s = Stream::new(&r);
            let mut out = Vec::new();
            s.push(&input.as_bytes()[..split], &mut out);
            s.push(&input.as_bytes()[split..], &mut out);
            s.flush(&mut out);
            assert_eq!(String::from_utf8(out).unwrap(), want, "split at {split}");
        }
    }

    /// Only what may still become a match waits, and only a few bytes of it.
    #[test]
    fn holds_back_only_a_possible_start() {
        let r = rewrite("https://app.test");
        let mut s = Stream::new(&r);
        let mut out = Vec::new();
        s.push(b"Open (y/n)? ", &mut out);
        assert!(!s.holding());
        assert_eq!(out, b"Open (y/n)? ");
        s.push(b"URL [http://127.0.0", &mut out);
        assert!(s.holding());
        assert_eq!(out, b"Open (y/n)? URL [");
        // A prompt that ends there is shown once nothing more comes.
        s.flush(&mut out);
        assert_eq!(out, b"Open (y/n)? URL [http://127.0.0");
        // A whole URL at the very end waits for what follows it, then goes as the site's.
        let mut out = Vec::new();
        s.push(b"go to http://127.0.0.1:5555", &mut out);
        assert!(s.holding());
        s.flush(&mut out);
        assert_eq!(out, b"go to https://app.test");
    }

    #[test]
    fn passes_bytes_that_are_not_text() {
        let r = rewrite("https://app.test");
        let mut input: Vec<u8> = (0..=255).collect();
        input.extend_from_slice(b"http://127.0.0.1:5555/\xff\xfe");
        let mut s = Stream::new(&r);
        let mut out = Vec::new();
        for chunk in input.chunks(13) {
            s.push(chunk, &mut out);
        }
        s.flush(&mut out);
        let mut want: Vec<u8> = (0..=255).collect();
        want.extend_from_slice(b"https://app.test/\xff\xfe");
        assert_eq!(out, want);
    }

    #[test]
    fn maps_resource_uris_back_and_nothing_else() {
        let site = Url::parse("https://grafana.example.org").unwrap();
        let to_server = |line: &str| {
            String::from_utf8(to_server(line.as_bytes(), LOCAL, &site).into_owned()).unwrap()
        };
        let read = r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"https://grafana.example.org/d/abc"}}"#;
        let back: serde_json::Value = serde_json::from_str(&to_server(read)).unwrap();
        assert_eq!(back["params"]["uri"], "http://127.0.0.1:5555/d/abc");
        assert_eq!(back["id"], 3);
        let complete = r#"{"jsonrpc":"2.0","id":4,"method":"completion/complete","params":{"ref":{"type":"ref/resource","uri":"https://grafana.example.org"}}}"#;
        let back: serde_json::Value = serde_json::from_str(&to_server(complete)).unwrap();
        assert_eq!(back["params"]["ref"]["uri"], "http://127.0.0.1:5555");
        let sub = "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"resources/subscribe\",\"params\":{\"uri\":\"https://grafana.example.org?x\"}}\n";
        assert!(to_server(sub).ends_with("\"uri\":\"http://127.0.0.1:5555?x\"}}\n"));
        for same in [
            // A tool's arguments may be data the server stores.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"annotate","arguments":{"uri":"https://grafana.example.org/d/abc"}}}"#,
            // Another site, or a host that only starts like the site's.
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"https://other.example.org/d"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"https://grafana.example.org.evil.test/d"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"grafana://dash/abc"}}"#,
            "not json, uri",
        ] {
            assert_eq!(to_server(same), same);
        }
    }
}
