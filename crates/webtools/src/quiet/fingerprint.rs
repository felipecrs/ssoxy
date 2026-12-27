//! What the quiet client sends, measured against a local TLS server that records the bytes
//! (ADR 0058): the TLS ClientHello, as JA3 and JA4 read it, and what HTTP/2 opens with (the
//! SETTINGS frame, the connection's WINDOW_UPDATE, the pseudo-header order, the order of the
//! request's headers).
//!
//! Two tests use it. One always runs: it checks that the quiet client sends what Chrome is known
//! to send. The other starts the headless Chrome that ssoxy's own browser starts, on a throwaway
//! profile and with no window, loads the same page from the same server and compares the two; it
//! runs only when `SSOXY_REQUIRE_BROWSER` is set, like every test that starts a browser. Neither
//! goes near a real site.
//!
//! `SSOXY_WRITE_FINGERPRINT=<file>` writes what the second one measured, for the ADR.
use super::*;
use md5::Md5;
use rcgen::PublicKeyData as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `v` is a GREASE value (RFC 8701), which Chrome sprinkles over a hello and which JA3 and
/// JA4 leave out.
fn grease(v: u16) -> bool {
    v & 0x0f0f == 0x0a0a && (v >> 8) == (v & 0xff)
}

fn sorted(v: &[u16]) -> Vec<u16> {
    let mut v = v.to_vec();
    v.sort_unstable();
    v
}

fn list(data: &[u8], width: usize) -> Vec<u16> {
    data.chunks_exact(width)
        .map(|c| c.iter().fold(0u16, |a, b| a << 8 | *b as u16))
        .collect()
}

/// A TLS ClientHello, read as JA3 and JA4 read it.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
struct Hello {
    version: u16,
    ciphers: Vec<u16>,
    extensions: Vec<u16>,
    groups: Vec<u16>,
    points: Vec<u16>,
    signatures: Vec<u16>,
    versions: Vec<u16>,
    alpn: Vec<String>,
    sni: bool,
    /// JA3's text, its extensions as the hello had them, and its MD5.
    ja3: String,
    ja3_md5: String,
    /// JA3 with its extensions sorted, which stays the same across Chrome's shuffling of them.
    ja3_sorted: String,
    ja3_sorted_md5: String,
    ja4: String,
}

fn parse_hello(record: &[u8]) -> Hello {
    assert_eq!(record[0], 0x16, "a TLS handshake record");
    let body = &record[5 + 4..];
    let mut h = Hello {
        version: u16::from_be_bytes([body[0], body[1]]),
        ..Hello::default()
    };
    let mut at = 2 + 32;
    at += 1 + body[at] as usize;
    let n = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
    h.ciphers = list(&body[at + 2..at + 2 + n], 2);
    at += 2 + n;
    at += 1 + body[at] as usize;
    let total = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
    at += 2;
    let end = at + total;
    while at < end {
        let kind = u16::from_be_bytes([body[at], body[at + 1]]);
        let n = u16::from_be_bytes([body[at + 2], body[at + 3]]) as usize;
        let data = &body[at + 4..at + 4 + n];
        at += 4 + n;
        h.extensions.push(kind);
        match kind {
            0 => h.sni = true,
            10 => h.groups = list(&data[2..], 2),
            11 => h.points = list(&data[1..], 1),
            13 => h.signatures = list(&data[2..], 2),
            43 => h.versions = list(&data[1..], 2),
            16 => {
                let mut p = 2;
                while p < data.len() {
                    let l = data[p] as usize;
                    h.alpn
                        .push(String::from_utf8_lossy(&data[p + 1..p + 1 + l]).into());
                    p += 1 + l;
                }
            }
            _ => {}
        }
    }
    let plain = |v: &[u16]| {
        let v: Vec<String> = (v.iter().filter(|x| !grease(**x)))
            .map(u16::to_string)
            .collect();
        v.join("-")
    };
    let ja3 = |extensions: &[u16]| {
        format!(
            "{},{},{},{},{}",
            h.version,
            plain(&h.ciphers),
            plain(extensions),
            plain(&h.groups),
            plain(&h.points)
        )
    };
    h.ja3 = ja3(&h.extensions);
    let mut sorted = h.extensions.clone();
    sorted.sort_unstable();
    h.ja3_sorted = ja3(&sorted);
    h.ja3_md5 = hex(Md5::digest(h.ja3.as_bytes()));
    h.ja3_sorted_md5 = hex(Md5::digest(h.ja3_sorted.as_bytes()));
    // JA4: https://github.com/FoxIO-LLC/ja4/blob/main/technical_details/JA4.md
    let ciphers: Vec<u16> = (h.ciphers.iter().copied().filter(|c| !grease(*c))).collect();
    let extensions: Vec<u16> = (h.extensions.iter().copied().filter(|c| !grease(*c))).collect();
    let version = (h.versions.iter().copied().filter(|v| !grease(*v)))
        .max()
        .unwrap_or(h.version);
    let version = match version {
        0x0304 => "13",
        0x0303 => "12",
        _ => "00",
    };
    let alpn = h.alpn.first().map_or("00".to_owned(), |a| {
        let (f, l) = (a.chars().next().unwrap(), a.chars().last().unwrap());
        format!("{f}{l}")
    });
    let hashed = |parts: Vec<u16>| {
        let text: Vec<String> = parts.iter().map(|p| format!("{p:04x}")).collect();
        text.join(",")
    };
    let mut sorted_ciphers = ciphers.clone();
    sorted_ciphers.sort_unstable();
    let mut sorted_extensions: Vec<u16> = (extensions.iter().copied())
        .filter(|e| *e != 0 && *e != 16)
        .collect();
    sorted_extensions.sort_unstable();
    let mut c = hashed(sorted_extensions);
    if !h.signatures.is_empty() {
        c = format!("{c}_{}", hashed(h.signatures.clone()));
    }
    let sha = |s: String| hex(&Sha256::digest(s.as_bytes())[..6]);
    h.ja4 = format!(
        "t{version}{}{:02}{:02}{alpn}_{}_{}",
        if h.sni { 'd' } else { 'i' },
        ciphers.len(),
        extensions.len(),
        sha(hashed(sorted_ciphers)),
        sha(c)
    );
    h
}

/// What a client opened an HTTP/2 connection with, and asked for.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
struct H2 {
    settings: Vec<(u16, u32)>,
    window_update: u32,
    /// The request's header names in the order they were sent, pseudo-headers first.
    headers: Vec<String>,
    /// The value of its `cache-control` header, empty when it sent none.
    cache_control: String,
    user_agent: String,
    sec_ch_ua: String,
    accept_language: String,
    accept_encoding: String,
}

/// What one connection showed the server.
#[derive(Debug, Default, serde::Serialize)]
struct Seen {
    hello: Hello,
    alpn: Option<String>,
    h2: H2,
}

/// A TLS server on `localhost` that records the hello and the HTTP/2 opening of each connection
/// that asks for a page, and answers it.
struct Lab {
    port: u16,
    /// What a client must trust to talk to it: its certificate.
    cert: Vec<u8>,
    /// SHA-256 of its public key, as Chrome's `--ignore-certificate-errors-spki-list` takes it.
    spki: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// How each connection ended, for a test that fails to say what the client did (a handshake
    /// that failed, a client that closed before it asked).
    ends: Arc<Mutex<Vec<String>>>,
}

async fn lab() -> Lab {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    use base64::Engine as _;
    let spki = base64::engine::general_purpose::STANDARD
        .encode(Sha256::digest(key.subject_public_key_info()));
    let der = CertificateDer::from(cert.der().to_vec());
    let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let mut config = rustls::ServerConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], private)
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let (record, ends) = (seen.clone(), Arc::<Mutex<Vec<String>>>::default());
    let ended = ends.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, record, ended) = (acceptor.clone(), record.clone(), ended.clone());
            tokio::spawn(async move {
                let end = match answer(tcp, acceptor, record).await {
                    Ok(()) => "ok".to_owned(),
                    Err(e) => e.to_string(),
                };
                lock(&ended).push(end);
            });
        }
    });
    Lab {
        port,
        cert: der.as_ref().to_vec(),
        spki,
        seen,
        ends,
    }
}

async fn answer(
    tcp: TcpStream,
    acceptor: TlsAcceptor,
    record: Arc<Mutex<Vec<Seen>>>,
) -> std::io::Result<()> {
    // The hello, read without taking it from the stream the handshake needs.
    let mut buf = vec![0u8; 16 * 1024];
    let need = loop {
        let n = tcp.peek(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        if n >= 5 {
            let need = 5 + u16::from_be_bytes([buf[3], buf[4]]) as usize;
            if n >= need {
                break need;
            }
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    };
    let mut seen = Seen {
        hello: parse_hello(&buf[..need]),
        ..Seen::default()
    };
    let mut tls = acceptor.accept(tcp).await?;
    seen.alpn = (tls.get_ref().1.alpn_protocol()).map(|a| String::from_utf8_lossy(a).into());
    let mut preface = [0u8; 24];
    tls.read_exact(&mut preface).await?;
    let mut hpack = fluke_hpack::Decoder::new();
    loop {
        let mut head = [0u8; 9];
        tls.read_exact(&mut head).await?;
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let (kind, flags) = (head[3], head[4]);
        let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        tls.read_exact(&mut payload).await?;
        match kind {
            // SETTINGS: the client's, then ours and the acknowledgement.
            4 if flags & 1 == 0 => {
                seen.h2.settings = payload
                    .as_chunks::<6>()
                    .0
                    .iter()
                    .map(|c| {
                        (
                            u16::from_be_bytes([c[0], c[1]]),
                            u32::from_be_bytes([c[2], c[3], c[4], c[5]]),
                        )
                    })
                    .collect();
                tls.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 4, 1, 0, 0, 0, 0])
                    .await?;
            }
            8 if stream == 0 => {
                seen.h2.window_update =
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            }
            // HEADERS: the request, past its padding and priority.
            1 => {
                let (mut from, mut to) = (0, payload.len());
                if flags & 0x8 != 0 {
                    to -= payload[0] as usize;
                    from += 1;
                }
                if flags & 0x20 != 0 {
                    from += 5;
                }
                let decoded = hpack.decode(&payload[from..to]).unwrap();
                for (name, value) in decoded {
                    let (name, value) = (
                        String::from_utf8_lossy(&name).into_owned(),
                        String::from_utf8_lossy(&value).into_owned(),
                    );
                    match name.as_str() {
                        "user-agent" => seen.h2.user_agent = value,
                        "sec-ch-ua" => seen.h2.sec_ch_ua = value,
                        "accept-language" => seen.h2.accept_language = value,
                        "accept-encoding" => seen.h2.accept_encoding = value,
                        "cache-control" => seen.h2.cache_control = value,
                        _ => {}
                    }
                    seen.h2.headers.push(name);
                }
                // Answered: `:status 200`, and a body.
                let mut reply = vec![0, 0, 1, 1, 4];
                reply.extend(stream.to_be_bytes());
                reply.push(0x88);
                reply.extend([0, 0, 2, 0, 1]);
                reply.extend(stream.to_be_bytes());
                reply.extend(b"ok");
                tls.write_all(&reply).await?;
                if seen.h2.headers.first().is_some_and(|h| h == ":method") {
                    lock(&record).push(seen);
                }
                // Left to the client to close, for Chrome to take what it was sent.
                let _ = tokio::time::timeout(Duration::from_secs(2), tls.read(&mut [0u8; 1])).await;
                return Ok(());
            }
            _ => {}
        }
    }
}

/// The first request the lab saw, waited for.
async fn first(lab: &Lab) -> Seen {
    for _ in 0..200 {
        let next = {
            let mut seen = lock(&lab.seen);
            (!seen.is_empty()).then(|| seen.remove(0))
        };
        if let Some(seen) = next {
            return seen;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the lab saw no request; its connections ended: {:?}",
        lock(&lab.ends)
    );
}

/// The quiet client at Chrome `kind`, trusting only the lab's certificate.
fn client(lab: &Lab) -> Quiet {
    Quiet::with(BrowserKind::Chrome, None, Some(&lab.cert)).unwrap()
}

async fn quiet_sends(lab: &Lab, quiet: &Quiet) -> Seen {
    let url = Url::parse(&format!("https://localhost:{}/", lab.port)).unwrap();
    let paced = Mutex::default();
    let page = quiet.fetch(&url, &Load::default(), &paced).await.unwrap();
    assert_eq!((page.status, page.html.as_str()), (200, "ok"));
    first(lab).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_quiet_client_opens_a_connection_as_chrome_does() {
    let lab = lab().await;
    let quiet = client(&lab);
    let seen = quiet_sends(&lab, &quiet).await;
    let (hello, h2) = (&seen.hello, &seen.h2);
    assert_eq!(seen.alpn.as_deref(), Some("h2"));
    assert_eq!(hello.alpn, ["h2", "http/1.1"]);
    assert!(hello.versions.contains(&0x0304), "TLS 1.3");
    assert!(hello.sni && hello.ja4.starts_with("t13d"), "{}", hello.ja4);
    // Chrome sends GREASE in the ciphers, the extensions and the groups.
    assert!(hello.ciphers.iter().any(|c| grease(*c)));
    assert!(hello.extensions.iter().any(|c| grease(*c)));
    // HTTP/2 as Chrome opens it: no push, a 6 MiB window, a 16 MiB connection window, and the
    // pseudo-headers in the order method, authority, scheme, path.
    assert_eq!(
        h2.settings,
        [(1, 65536), (2, 0), (4, 6291456), (6, 262144)],
        "{h2:?}"
    );
    assert_eq!(h2.window_update, 15663105);
    assert_eq!(
        h2.headers[..4],
        [":method", ":authority", ":scheme", ":path"]
    );
    // Its user agent, its client hints and its TLS are one browser's.
    let major = quiet.major();
    assert!(
        h2.user_agent.contains(&format!("Chrome/{major}.")),
        "{h2:?}"
    );
    assert!(h2.sec_ch_ua.contains(&format!("v=\"{major}\"")), "{h2:?}");
    assert!(h2.accept_encoding.contains("br"), "{h2:?}");
}

/// A server whose certificate no bundled root vouches for fails the handshake, with a hint that
/// names where to install the root; once its root is in what the client trusts (the platform's
/// store, in a run), the same server answers. The bundled roots stay in either case (ADR 0064).
#[tokio::test(flavor = "multi_thread")]
async fn a_root_the_machine_trusts_is_trusted_and_the_check_is_never_off() {
    let lab = lab().await;
    let url = Url::parse(&format!("https://localhost:{}/", lab.port)).unwrap();
    let fetch = |extra: Option<&[u8]>| {
        let roots = roots_with(extra.into_iter()).unwrap();
        let quiet = Quiet::build(BrowserKind::Chrome, None, Some(roots)).unwrap();
        let url = url.clone();
        async move { quiet.fetch(&url, &Load::default(), &Mutex::default()).await }
    };
    let err = fetch(None).await.unwrap_err().to_string();
    assert!(err.contains("failed the TLS handshake"), "{err}");
    assert!(
        err.contains("SSL_CERT_FILE") && err.contains("web.quiet"),
        "{err}"
    );
    let page = fetch(Some(&lab.cert)).await.unwrap();
    assert_eq!((page.status, page.html.as_str()), (200, "ok"));
}

/// Serializes the tests that set `SSL_CERT_FILE`: the process's environment is shared. No other
/// test of this crate reads it.
static ENV: Mutex<()> = Mutex::new(());

/// The path a client is made through in a run (`platform_roots`), with `SSL_CERT_FILE` naming a PEM
/// file that holds the lab's certificate: the root a security tool would have installed.
#[tokio::test(flavor = "multi_thread")]
async fn the_roots_a_run_trusts_come_from_the_systems_store() {
    use base64::Engine as _;
    let lab = lab().await;
    let url = Url::parse(&format!("https://localhost:{}/", lab.port)).unwrap();
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        (base64::engine::general_purpose::STANDARD.encode(&lab.cert))
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("root.pem");
    std::fs::write(&file, pem).unwrap();
    // Built with the variable set and then used: the store is read when the client is made.
    let make = |path: &std::path::Path| {
        let _env = lock(&ENV);
        let before = std::env::var_os("SSL_CERT_FILE");
        // SAFETY: every test that touches the variable holds `ENV`.
        unsafe { std::env::set_var("SSL_CERT_FILE", path) };
        let quiet = Quiet::on_platform_roots(BrowserKind::Chrome, None).unwrap();
        match before {
            Some(v) => unsafe { std::env::set_var("SSL_CERT_FILE", v) },
            None => unsafe { std::env::remove_var("SSL_CERT_FILE") },
        }
        quiet
    };
    // An empty file: the system's store is replaced by nothing, and the lab is nobody's root.
    let empty = dir.path().join("empty.pem");
    std::fs::write(&empty, "").unwrap();
    let err = (make(&empty)
        .fetch(&url, &Load::default(), &Mutex::default())
        .await)
        .unwrap_err()
        .to_string();
    assert!(err.contains("failed the TLS handshake"), "{err}");
    let page = (make(&file)
        .fetch(&url, &Load::default(), &Mutex::default())
        .await)
        .unwrap();
    assert_eq!((page.status, page.html.as_str()), (200, "ok"));
}

/// A language the config sets changes the value of `Accept-Language` and nothing of how the
/// request is sent: the same headers in the same order, as Chrome with `--lang` sends them.
#[tokio::test(flavor = "multi_thread")]
async fn a_language_set_changes_the_value_and_not_the_order_of_the_headers() {
    let lab = lab().await;
    let plain = Quiet::with(BrowserKind::Chrome, None, Some(&lab.cert)).unwrap();
    let without = quiet_sends(&lab, &plain).await;
    let with = Quiet::with(BrowserKind::Chrome, Some("pt-BR"), Some(&lab.cert)).unwrap();
    let with = quiet_sends(&lab, &with).await;
    assert_eq!(with.h2.headers, without.h2.headers);
    assert_eq!(with.h2.accept_language, "pt-BR,pt;q=0.9");
    assert_ne!(without.h2.accept_language, with.h2.accept_language);
    assert_eq!(with.hello.ja4, without.hello.ja4);
}

/// A request's header names, without the `cache-control: max-age=0` of a reload, and whether it
/// had one. Chrome reloads its own error page 1 s after a load that failed (`NetErrorAutoReloader`,
/// on unless `--disable-auto-reload` or `--enable-automation`), so when its first load of the lab's
/// page fails, the request the lab sees is a reload (#308). Seen with Chrome against a server that
/// drops the first request. In the Linux CI run that reloaded, two connections closed before asking
/// for anything and the test took 1 s longer; why that load failed is not known. Chromium adds the
/// header in `HttpNetworkTransaction::BuildRequestHeaders` (net/http/http_network_transaction.cc)
/// for `LOAD_VALIDATE_CACHE`, which the browser sets for a reload and a POST, not for the first load
/// of a page, and before the request's own headers, so it comes first after the pseudo-headers. The
/// quiet client asks as a first load does, so that header, there and with that value, is left out of
/// Chrome's order. Anything else still differs: another value (`no-cache`, with `pragma`, is a hard
/// reload), or the header anywhere else.
fn without_reload(headers: &[String], cache_control: &str) -> (Vec<String>, bool) {
    let mut headers = headers.to_vec();
    let first = headers.iter().position(|h| !h.starts_with(':'));
    match first {
        Some(at) if headers[at] == "cache-control" && cache_control == "max-age=0" => {
            headers.remove(at);
            (headers, true)
        }
        _ => (headers, false),
    }
}

/// What #308 saw (the quiet client's headers plus `cache-control` right after the pseudo-headers) is
/// what `without_reload` takes out, and nothing else.
#[test]
fn a_reload_is_the_one_difference_a_chrome_request_may_have() {
    let names = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    let quiet = ":method :authority :scheme :path sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform upgrade-insecure-requests user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-user sec-fetch-dest accept-encoding accept-language priority";
    let reload = quiet.replace(":path ", ":path cache-control ");
    let (kept, reloaded) = without_reload(&names(&reload), "max-age=0");
    assert_eq!((kept.join(" "), reloaded), (quiet.to_owned(), true));
    // A first load has none, so nothing goes.
    assert_eq!(without_reload(&names(quiet), ""), (names(quiet), false));
    // Another value, or one that is not the first after the pseudo-headers, is a difference.
    assert_eq!(
        without_reload(&names(&reload), "no-cache"),
        (names(&reload), false)
    );
    let later = quiet.replace("priority", "cache-control priority");
    assert_eq!(
        without_reload(&names(&later), "max-age=0"),
        (names(&later), false)
    );
}

/// The same page from the headless Chrome that ssoxy's own browser starts, on a throwaway profile
/// with no window, and from the quiet client, side by side.
#[tokio::test(flavor = "multi_thread")]
async fn chrome_and_the_quiet_client_send_the_same_connection() {
    let Ok(exe) = ssoxy_cdp::executable(BrowserKind::Chrome) else {
        assert!(
            std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none(),
            "SSOXY_REQUIRE_BROWSER is set and no Chrome is installed"
        );
        return;
    };
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        return;
    }
    let lab = lab().await;
    let profile = tempfile::tempdir().unwrap();
    let spki = format!("--ignore-certificate-errors-spki-list={}", lab.spki);
    let mux = ssoxy_cdp::mux::Mux::launch(&exe, profile.path(), &["--headless", &spki]).unwrap();
    let version = mux
        .call(
            "Browser.getVersion",
            json!({}),
            None,
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    let target = mux
        .call(
            "Target.createTarget",
            json!({ "url": format!("https://localhost:{}/", lab.port) }),
            None,
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert!(target["targetId"].is_string());
    let chrome = first(&lab).await;
    mux.close(Duration::from_secs(2)).await;
    // What else Chrome asked for (its icon, say) is not the page.
    let others = std::mem::take(&mut *lock(&lab.seen));
    let quiet = client(&lab);
    let ours = quiet_sends(&lab, &quiet).await;

    let product = version["product"].as_str().unwrap_or_default();
    let major: u32 = (product.split('/').nth(1))
        .and_then(|v| v.split('.').next())
        .and_then(|v| v.parse().ok())
        .unwrap();
    let mut table = String::new();
    let mut differs = Vec::new();
    let mut row = |what: &str, chrome: String, ours: String, must: bool| {
        let same = chrome == ours;
        table.push_str(&format!(
            "| {what} | {} | {} | {} |\n",
            chrome,
            ours,
            if same { "same" } else { "differs" }
        ));
        if must && !same {
            differs.push(what.to_owned());
        }
    };
    // The newest profile is Chrome 149. A newer Chrome adds extensions and signature algorithms
    // that no profile has yet, so what only a newer hello can differ in is held to the match only
    // when the two are the same version, and reported otherwise.
    let same_version = major == quiet.major();
    let (c, q) = (&chrome.hello, &ours.hello);
    row("JA4", c.ja4.clone(), q.ja4.clone(), same_version);
    row(
        "JA3 (extensions sorted), MD5",
        c.ja3_sorted_md5.clone(),
        q.ja3_sorted_md5.clone(),
        same_version,
    );
    row(
        "JA3 (extensions as sent), MD5",
        c.ja3_md5.clone(),
        q.ja3_md5.clone(),
        false,
    );
    // GREASE values change on every connection, by design: leave them out of the comparison.
    let plain = |v: &[u16]| {
        format!(
            "{:x?}",
            v.iter().filter(|v| !grease(**v)).collect::<Vec<_>>()
        )
    };
    row("ciphers", plain(&c.ciphers), plain(&q.ciphers), true);
    row(
        "extensions (sorted)",
        plain(&sorted(&c.extensions)),
        plain(&sorted(&q.extensions)),
        same_version,
    );
    row("groups", plain(&c.groups), plain(&q.groups), true);
    row(
        "signature algorithms",
        plain(&c.signatures),
        plain(&q.signatures),
        same_version,
    );
    row(
        "ALPN",
        format!("{:?}", c.alpn),
        format!("{:?}", q.alpn),
        true,
    );
    let (c, q) = (&chrome.h2, &ours.h2);
    row(
        "HTTP/2 SETTINGS",
        format!("{:?}", c.settings),
        format!("{:?}", q.settings),
        true,
    );
    row(
        "HTTP/2 WINDOW_UPDATE",
        c.window_update.to_string(),
        q.window_update.to_string(),
        true,
    );
    let (chrome_headers, reloaded) = without_reload(&c.headers, &c.cache_control);
    row(
        "request header order",
        chrome_headers.join(" "),
        q.headers.join(" "),
        true,
    );
    row(
        "accept-encoding",
        c.accept_encoding.clone(),
        q.accept_encoding.clone(),
        true,
    );
    println!(
        "Chrome {major} against the quiet client sending Chrome {}:\n\n| | Chrome | quiet | |\n|---|---|---|---|\n{table}",
        quiet.major()
    );
    // What a run needs to say how Chrome got here, whichever row differs. A run that passes shows
    // it too, in nextest's summary (`.config/nextest.toml`), so a reload that was left out is not
    // lost with the output of a passed test.
    println!(
        "Chrome's request, as sent: {}\nIts cache-control: {:?}{}\nChrome's other requests: {:?}\nHow the lab's connections ended: {:?}",
        c.headers.join(" "),
        c.cache_control,
        if reloaded {
            " (a reload: left out of the order above)"
        } else {
            ""
        },
        others
            .iter()
            .map(|s| s.h2.headers.join(" "))
            .collect::<Vec<_>>(),
        lock(&lab.ends),
    );
    if let Some(path) = std::env::var_os("SSOXY_WRITE_FINGERPRINT") {
        let wrote = json!({ "chrome": major, "quiet": quiet.major(), "table": table,
                            "chrome_seen": chrome, "quiet_seen": ours });
        std::fs::write(path, serde_json::to_string_pretty(&wrote).unwrap()).unwrap();
    }
    assert!(
        differs.is_empty(),
        "differs from Chrome {major}: {differs:?}"
    );
}
