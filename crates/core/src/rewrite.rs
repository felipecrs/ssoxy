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

/// Every form of ssoxy's local origins that a command may print, each with the site's origin in the
/// same form: as is, JSON-escaped (`http:\/\/`), and percent-encoded, as in `?redirect=`, with or
/// without its `/` encoded, whatever comes before it: an escape sequence, a JSON `\n` or an encoded
/// space. Nothing else changes: a URL that carries credentials
/// (`http://ssoxy:<token>@127.0.0.1:<port>`, what {proxy} becomes) has them before the host and
/// stays as it is, token included.
pub(crate) struct Rewrite {
    needles: Vec<Needle>,
    /// The byte after `http` in each needle: `:`, `%`, or the `s` of `https`.
    next: Vec<u8>,
    /// Matches in any ASCII case: the needles are lowercase.
    fold: bool,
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
    /// ssoxy's local origins, `local` ({url}'s `http://127.0.0.1:<port>`) and [`FORWARD`]
    /// ({proxy}'s), to the site's.
    pub(crate) fn new(local: &str, site: &Url) -> Self {
        Self::between(
            &[local, FORWARD],
            &site.origin().ascii_serialization(),
            false,
        )
    }

    /// The site's origin back to `back`, the address the command was given, in what an MCP host
    /// sends a stdio server: a resource the server listed, or a link it handed out that comes back
    /// in a tool's arguments, then reaches the site through ssoxy. Called with the site's URL, the
    /// server would skip ssoxy and send the site the token as its credentials. The host, or the
    /// model behind it, may write the origin in another case, or with its default port.
    pub(crate) fn back(site: &Url, back: &str) -> Self {
        let origin = site.origin().ascii_serialization();
        let mut origins = vec![origin.clone()];
        if site.port().is_none()
            && let Some(port) = site.port_or_known_default()
        {
            origins.push(format!("{origin}:{port}"));
        }
        let origins: Vec<_> = origins.iter().map(String::as_str).collect();
        Self::between(&origins, back, true)
    }

    fn between(origins: &[&str], to: &str, fold: bool) -> Self {
        let mut needles = Vec::new();
        for from in origins {
            let host = !from
                .rsplit_once(':')
                .is_some_and(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()));
            let json = |s: &str| s.replace('/', "\\/");
            let mut forms = vec![(from.to_string(), to.to_owned()), (json(from), json(to))];
            for set in [COMPONENT, PATH] {
                let percent = |s: &str| utf8_percent_encode(s, set).to_string();
                let (upper, upper_to) = (percent(from), percent(to));
                // Hosts are lowercase already, so only the hex digits change case. Folded, the
                // first stays: uppercase, which RFC 3986 prefers.
                let lower = (upper.to_ascii_lowercase(), upper_to.to_ascii_lowercase());
                forms.push((upper, upper_to));
                forms.push(lower);
            }
            for (from, to) in forms {
                let from = match fold {
                    true => from.to_ascii_lowercase(),
                    false => from,
                };
                let (from, to) = (from.into_bytes(), to.into_bytes());
                if !needles.iter().any(|n: &Needle| n.from == from) {
                    needles.push(Needle { from, to, host });
                }
            }
        }
        let mut next: Vec<u8> = needles.iter().map(|n| n.from[4]).collect();
        next.sort_unstable();
        next.dedup();
        Self {
            needles,
            next,
            fold,
        }
    }

    /// Rewrites `data` into `out`, and returns how much of it was read. Unless `end` says nothing
    /// follows, what may be the start of a match is left unread, for the caller to pass again with
    /// what comes next.
    fn feed(&self, data: &[u8], end: bool, out: &mut Vec<u8>) -> usize {
        // What is matched; `data` is what is copied.
        let hay = match self.fold {
            true => Cow::Owned(data.to_ascii_lowercase()),
            false => Cow::Borrowed(data),
        };
        let mut copied = 0;
        let mut at = 0;
        let http = memchr::memmem::Finder::new(b"http");
        'scan: while let Some(i) = http.find(&hay[at..]).map(|i| at + i) {
            let rest = &hay[i..];
            at = i + 1;
            // Most URLs in text go on from `http` other than every needle does.
            if !rest.get(4).is_none_or(|b| self.next.contains(b)) {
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
        // `h`, `ht` or `htt` at the very end waits for what comes next, but for an `h` that ends an
        // escape sequence, `ESC [` and parameter bytes, such as `\e[?25h` that a prompt may end in.
        let tail = data.len().saturating_sub(3).max(at);
        let ends_csi = |k: usize| {
            let params = hay[..k].iter().rev();
            let params = params.take_while(|b| (0x30..=0x3f).contains(*b)).count();
            k + 1 == data.len() && hay[..k - params].ends_with(b"\x1b[")
        };
        if !end
            && let Some(k) =
                (tail..data.len()).find(|&k| b"http".starts_with(&hay[k..]) && !ends_csi(k))
        {
            out.extend_from_slice(&data[copied..k]);
            return k;
        }
        out.extend_from_slice(&data[copied..]);
        data.len()
    }
}

impl Needle {
    /// Whether a match ends before `after`, or `None` until the bytes that decide it have come. It
    /// doesn't when a digit continues the port, or when a letter, digit, `-` or `_` continues the
    /// host name, or `.` or `:` (`%3A` encoded) followed by a letter or digit: another host, or a
    /// port given.
    fn ends(&self, after: &[u8], end: bool) -> Option<bool> {
        let word = |b: u8| b.is_ascii_alphanumeric();
        let (first, rest) = match after {
            [b'%', b'3', b'A' | b'a', rest @ ..] => (b':', rest),
            [b'%'] | [b'%', b'3'] if !end => return None,
            [first, rest @ ..] => (*first, rest),
            [] => return end.then_some(true),
        };
        Some(match first {
            b if !self.host && b.is_ascii_digit() => false,
            b if self.host && (word(b) || b == b'-' || b == b'_') => false,
            b'.' | b':' => match rest.first() {
                Some(&b) => !word(b),
                None if end => true,
                None => return None,
            },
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
        assert_eq!(r.next, b"%:");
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
        // What follows a URL decides it at once, but for a `.` or `:` that may yet start a host
        // name or a port.
        for (written, shown) in [
            ("http://127.0.0.1:5555\n", "https://app.test\n"),
            ("http://127.0.0.1:5555/x\n", "https://app.test/x\n"),
            ("http://127.0.0.1:5555 ", "https://app.test "),
            ("http://127.0.0.1:55556", "http://127.0.0.1:55556"),
            (
                "http%3A%2F%2F127.0.0.1%3A5555%2F",
                "https%3A%2F%2Fapp.test%2F",
            ),
        ] {
            let mut out = Vec::new();
            let mut s = Stream::new(&r);
            s.push(written.as_bytes(), &mut out);
            assert!(!s.holding(), "{written}");
            assert_eq!(out, shown.as_bytes());
        }
        for undecided in [
            "http://127.0.0.1:5555.",
            "http://ssoxy.invalid:",
            "http%3A%2F%2F127.0.0.1%3A5555%",
        ] {
            let mut s = Stream::new(&r);
            s.push(undecided.as_bytes(), &mut Vec::new());
            assert!(s.holding(), "{undecided}");
        }
        // The `h` that ends an escape sequence starts no URL.
        for written in ["\x1b[?25h", "\x1b[?1049h", "\x1b[?1049h\x1b[22;0;0t"] {
            let mut out = Vec::new();
            let mut s = Stream::new(&r);
            s.push(written.as_bytes(), &mut out);
            assert!(!s.holding(), "{written:?}");
            assert_eq!(out, written.as_bytes());
        }
        // Any other may start one: after a digit too, as in `%20h`, or with no `ESC [` before.
        for undecided in ["see h", "on a path", "\x1b[36mht", "x htt", "%20h", "[25h"] {
            let mut s = Stream::new(&r);
            s.push(undecided.as_bytes(), &mut Vec::new());
            assert!(s.holding(), "{undecided:?}");
        }
    }

    /// A URL right after what ends another word: an escape sequence, a JSON escape or an encoded
    /// space, in any chunks, and the same in what an MCP host sends back.
    #[test]
    fn rewrites_a_url_whatever_comes_before_it() {
        let r = rewrite("https://app.test");
        for (input, want) in [
            (
                "\x1b[36mhttp://127.0.0.1:5555/a\x1b[0m",
                "\x1b[36mhttps://app.test/a\x1b[0m",
            ),
            (
                r#""line\nhttp://127.0.0.1:5555/b""#,
                r#""line\nhttps://app.test/b""#,
            ),
            (
                r#""col\thttp:\/\/ssoxy.invalid\/c""#,
                r#""col\thttps:\/\/app.test\/c""#,
            ),
            (
                "q=see%20http%3A%2F%2F127.0.0.1%3A5555%2Fd",
                "q=see%20https%3A%2F%2Fapp.test%2Fd",
            ),
        ] {
            for size in 1..=input.len() {
                assert_eq!(streamed(&r, input, size), want, "{input:?} in {size}s");
            }
        }
        let back = Rewrite::back(&Url::parse("https://app.test").unwrap(), LOCAL);
        for (sent, got) in [
            (
                r#""a\nhttps://app.test/x""#,
                r#""a\nhttp://127.0.0.1:5555/x""#,
            ),
            (
                r#""a\thttps:\/\/app.test\/y""#,
                r#""a\thttp:\/\/127.0.0.1:5555\/y""#,
            ),
            (
                "a%20https%3A%2F%2Fapp.test%2Fz",
                "a%20http%3A%2F%2F127.0.0.1%3A5555%2Fz",
            ),
        ] {
            let mut out = Vec::new();
            back.feed(sent.as_bytes(), true, &mut out);
            assert_eq!(String::from_utf8(out).unwrap(), got);
        }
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
    fn maps_the_site_back_in_what_the_host_sends() {
        let back = Rewrite::back(
            &Url::parse("https://grafana.example.org/g/").unwrap(),
            LOCAL,
        );
        let to_server = |line: &str| {
            let mut out = Vec::new();
            back.feed(line.as_bytes(), true, &mut out);
            String::from_utf8(out).unwrap()
        };
        for (sent, got) in [
            // A link the server handed out, back in a tool's arguments.
            (
                r#"{"method":"tools/call","params":{"arguments":{"url":"https://grafana.example.org/g/d/abc"}}}"#,
                r#"{"method":"tools/call","params":{"arguments":{"url":"http://127.0.0.1:5555/g/d/abc"}}}"#,
            ),
            (
                r#"{"method":"resources/read","params":{"uri":"https:\/\/grafana.example.org?x"}}"#,
                r#"{"method":"resources/read","params":{"uri":"http:\/\/127.0.0.1:5555?x"}}"#,
            ),
            (
                "?next=https%3A%2F%2Fgrafana.example.org%2Fd and https://grafana.example.org\n",
                "?next=http%3A%2F%2F127.0.0.1%3A5555%2Fd and http://127.0.0.1:5555\n",
            ),
            // The same origin, as a host or a model may write it: in another case, with the
            // default port.
            (
                "HTTPS://Grafana.Example.ORG/g/d/AbC https://grafana.example.org:443/g/x",
                "http://127.0.0.1:5555/g/d/AbC http://127.0.0.1:5555/g/x",
            ),
            (
                r#""Https:\/\/grafana.example.org:443\/x" HTTPS%3a%2f%2fGRAFANA.example.org%3A443%2F"#,
                r#""http:\/\/127.0.0.1:5555\/x" http%3A%2F%2F127.0.0.1%3A5555%2F"#,
            ),
        ] {
            assert_eq!(to_server(sent), got);
        }
        for same in [
            "https://other.example.org/d",
            "https://grafana.example.org.evil.test/d",
            "https://grafana.example.org:8443/d",
            "https://grafana.example.org:4430/d",
            "https://grafana.example.org:443.evil.test/d",
            "http://grafana.example.org/d",
            "http://grafana.example.org:443/d",
            "grafana://dash/abc",
        ] {
            assert_eq!(to_server(same), same);
        }
        // A site on a port of its own ends there.
        let back = Rewrite::back(&Url::parse("http://jenkins.test:8080").unwrap(), FORWARD);
        let mut out = Vec::new();
        back.feed(
            b"http://jenkins.test:8080/job/a http://jenkins.test:80801 HTTP://JENKINS.TEST:8080/b",
            true,
            &mut out,
        );
        assert_eq!(
            out,
            b"http://ssoxy.invalid/job/a http://jenkins.test:80801 http://ssoxy.invalid/b"
        );
        // And a site on port 80 may be written with it.
        let back = Rewrite::back(&Url::parse("http://jenkins.test").unwrap(), FORWARD);
        let mut out = Vec::new();
        back.feed(b"http://jenkins.test:80/x", true, &mut out);
        assert_eq!(out, b"http://ssoxy.invalid/x");
    }
}
