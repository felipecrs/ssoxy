//! HTTPS through ssoxy as the command's proxy: a `CONNECT` to the site's own host is answered by
//! ssoxy with a certificate from a per-run CA, so its requests go through [`super::handle`] with
//! the session like any other; a `CONNECT` to another host is passed through untouched. See
//! docs/adr/0018-open-source-actors.md.
//!
//! The CA's key is made at start and dropped once it has signed the site's certificate, so nothing
//! can sign with it again. Its certificate, `{ca}`, is not secret, but stays private: Chromium's
//! SPKI flag trusts any chain that holds it. A name constraint limits the CA to the site's host
//! (and, as RFC 5280 has it, that host's subdomains).
//!
//! Before it goes, the key also signs an empty CRL, which the site's certificate names at
//! [`CRL_ROUTE`] on the proxy's own address. curl on Windows (Schannel) checks the revocation of a
//! certificate from the CA it was given, and refuses one that names no CRL ("the revocation status
//! is unknown"): with it, no command needs `--ssl-revoke-best-effort`.
use super::{Json, State, answer, base_of, carries, challenge};
use crate::upstream::{RespBody, Upstream};
use anyhow::{Context, Result};
use hyper::{
    Method, Request, Response, StatusCode, body::Incoming, header, http::uri::Authority,
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::{sync::Arc, time::Duration};
use tokio_rustls::{TlsAcceptor, rustls};
use url::{Host, Url};

/// Where the CA's CRL is on the proxy's address, followed by a name that is new on every run:
/// Windows keeps a CRL it fetched by its URL, and the next run on the same `--port` has another CA.
const CRL_ROUTE: &str = "/.ssoxy/crl/";

/// How long a host passed through may take to connect, and a connection to the site may sit
/// before its TLS handshake or a request's headers are in.
const WAIT: Duration = Duration::from_secs(10);

/// The file `{ca}` names: the CA's certificate, removed when dropped.
pub struct CaFile(std::path::PathBuf);

impl CaFile {
    /// Writes `pem`, the CA's certificate, which only a site on HTTPS has.
    pub(super) fn write(pem: Option<&str>) -> Result<Self> {
        let Some(pem) = pem else {
            anyhow::bail!(
                "{{ca}} is only for a site on https://: ssoxy has no certificate to sign for http://"
            );
        };
        let path =
            std::env::temp_dir().join(format!("ssoxy-ca-{}.pem", crate::run::random_secret()));
        // Yours alone where the temp folder is shared: with Chromium's SPKI flag, whoever holds
        // the certificate can stand in for any site (Windows gives each user a temp folder).
        let mut file = std::fs::OpenOptions::new();
        file.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        std::io::Write::write_all(&mut file.open(&path)?, pem.as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for CaFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Marks a request that came in through a tunnel to the site: its `CONNECT` carried the token.
#[derive(Clone, Copy)]
pub(super) struct Tunneled;

/// What answers a `CONNECT` to the site.
pub(super) struct Mitm {
    /// As a `CONNECT` names it: lowercase, an IPv6 address in brackets.
    host: String,
    port: u16,
    acceptor: TlsAcceptor,
    /// The CA's certificate, PEM.
    pub(super) ca_pem: String,
    /// The CA's empty CRL, DER, and its path on the proxy's address.
    crl: Vec<u8>,
    crl_path: String,
}

impl Mitm {
    /// A CA and a certificate for `target`'s host, when the site is on HTTPS, which names its CRL
    /// on the proxy at `local_url`.
    pub(super) fn new(target: &Url, local_url: &str) -> Result<Option<Self>> {
        let (Some(host), "https") = (target.host(), target.scheme()) else {
            return Ok(None);
        };
        let crl_path = format!("{CRL_ROUTE}{}.crl", crate::run::random_secret());
        let (ca_pem, chain, key, crl) =
            certify(&host.to_owned(), &format!("{local_url}{crl_path}"))?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .context("setting up TLS for the site's host")?;
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Some(Self {
            host: target.host_str().unwrap_or_default().to_ascii_lowercase(),
            port: target.port_or_known_default().unwrap_or(443),
            acceptor: TlsAcceptor::from(Arc::new(config)),
            ca_pem,
            crl,
            crl_path,
        }))
    }
}

/// The CA for `host`: it may sign a certificate for that host, its subdomains or that address, and
/// nothing else. A constraint names one type of name, and leaves the others free (RFC 5280,
/// 4.2.1.10), so the other type is excluded whole.
fn ca_params(host: &Host) -> Result<rcgen::CertificateParams> {
    use rcgen::{
        BasicConstraints, CertificateParams, CidrSubnet, DnType, GeneralSubtree, IsCa,
        KeyUsagePurpose, NameConstraints,
    };
    let any_ip = [
        GeneralSubtree::IpAddress(CidrSubnet::V4([0; 4], [0; 4])),
        GeneralSubtree::IpAddress(CidrSubnet::V6([0; 16], [0; 16])),
    ];
    let (permitted_subtrees, excluded_subtrees) = match host {
        Host::Domain(name) => (vec![GeneralSubtree::DnsName(name.clone())], any_ip.to_vec()),
        // An empty name stands for every DNS name.
        Host::Ipv4(ip) => (
            vec![GeneralSubtree::IpAddress(CidrSubnet::V4(
                ip.octets(),
                [255; 4],
            ))],
            vec![GeneralSubtree::DnsName(String::new())],
        ),
        Host::Ipv6(ip) => (
            vec![GeneralSubtree::IpAddress(CidrSubnet::V6(
                ip.octets(),
                [255; 16],
            ))],
            vec![GeneralSubtree::DnsName(String::new())],
        ),
    };
    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.distinguished_name
        .push(DnType::CommonName, format!("ssoxy per-run CA for {host}"));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.name_constraints = Some(NameConstraints {
        permitted_subtrees,
        excluded_subtrees,
    });
    Ok(ca)
}

/// A server certificate for `name`, a DNS name or an address.
fn leaf_params(name: &str) -> Result<rcgen::CertificateParams> {
    use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyUsagePurpose};
    let mut leaf = CertificateParams::new(vec![name.to_string()])?;
    leaf.distinguished_name.push(DnType::CommonName, name);
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    // Python 3.13's default context checks X.509 strictly, which wants it.
    leaf.use_authority_key_identifier_extension = true;
    Ok(leaf)
}

/// Valid from a day back, for clocks that run behind, for a year: a long `run` outlives a short
/// validity.
fn valid(params: &mut rcgen::CertificateParams) {
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(365);
}

/// A CA limited to `host`, and a certificate for `host` that it signed, which names the CA's CRL at
/// `crl_url`: the CA's PEM, the chain, the leaf's key and the CRL, empty. The CA's key goes when
/// this returns.
fn certify(
    host: &Host,
    crl_url: &str,
) -> Result<(
    String,
    Vec<rustls::pki_types::CertificateDer<'static>>,
    rustls::pki_types::PrivateKeyDer<'static>,
    Vec<u8>,
)> {
    use rcgen::{CertificateRevocationListParams, CrlDistributionPoint, Issuer, KeyPair};
    let mut ca = ca_params(host)?;
    valid(&mut ca);
    let ca_key = KeyPair::generate()?;
    let ca_cert = ca.self_signed(&ca_key)?;

    // An IPv6 address without its brackets, which rcgen takes for an address.
    let mut leaf = leaf_params(&host.to_string().replace(['[', ']'], ""))?;
    valid(&mut leaf);
    leaf.crl_distribution_points = vec![CrlDistributionPoint {
        uris: vec![crl_url.to_string()],
    }];
    let leaf_key = KeyPair::generate()?;
    // Good for as long as the certificates: the CA can't sign a newer one.
    let crl = CertificateRevocationListParams {
        this_update: ca.not_before,
        next_update: ca.not_after,
        crl_number: 1u64.into(),
        issuing_distribution_point: None,
        revoked_certs: Vec::new(),
        key_identifier_method: rcgen::KeyIdMethod::Sha256,
    };
    let issuer = Issuer::new(ca, ca_key);
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer)?;
    let crl = crl.signed_by(&issuer)?;

    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
    Ok((
        ca_cert.pem(),
        vec![leaf_cert.der().clone(), ca_cert.der().clone()],
        key,
        crl.der().to_vec(),
    ))
}

/// The CA's CRL, for a `GET` of its path at the proxy's own address; `None` for any other request.
/// Anyone may read it, as anyone may read a public CA's: it holds nothing but the CA's name.
pub(super) fn crl<U: Upstream>(
    state: &State<U>,
    req: &Request<Incoming>,
) -> Option<Response<RespBody>> {
    let mitm = state.mitm.as_ref()?;
    let authority = req
        .uri()
        .authority()
        .map(|a| a.as_str())
        .or_else(|| req.headers().get(header::HOST)?.to_str().ok())?;
    let ours = req.method() == Method::GET
        && req.uri().path() == mitm.crl_path
        && base_of(state, authority).as_ref() == Some(&state.local_url);
    ours.then(|| {
        Response::builder()
            .header(header::CONTENT_TYPE, "application/pkix-crl")
            .body(crate::serve::full(mitm.crl.clone()))
            .unwrap()
    })
}

/// What a request's browser says of where it comes from (Fetch Metadata), lowercased: `None` from
/// a command, which sends no `Sec-Fetch-Site`. One that asks for the Storage Access API's
/// cookies (`Sec-Fetch-Storage-Access`, Chromium) is a frame inside another site: cross-site.
fn fetch_site(req: &Request<Incoming>) -> Option<String> {
    if req.headers().contains_key("sec-fetch-storage-access") {
        return Some("cross-site".into());
    }
    let site = req.headers().get("sec-fetch-site")?.to_str().ok()?;
    Some(site.to_ascii_lowercase())
}

/// Whether `req` finds an expired session quietly, never opening or notifying anything, and reading
/// the session again only where that shows nothing: any browser request but one the user made by
/// opening the site themselves (`Sec-Fetch-Site: none`). The site's own page may sit in another
/// site's frame, where that site drives it.
pub(super) fn quiet(req: &Request<Incoming>) -> bool {
    fetch_site(req).is_some_and(|s| s != "none")
}

/// Whether `req` loads the site into another site's frame (`iframe`, `frame`, `embed` or
/// `object`), which ssoxy refuses: the page's own requests there would be `same-origin`, and get
/// the session.
pub(super) fn framed_elsewhere(req: &Request<Incoming>) -> bool {
    let dest = req
        .headers()
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok());
    fetch_site(req).as_deref() == Some("cross-site")
        && dest.is_some_and(|d| {
            ["iframe", "frame", "embed", "object"]
                .iter()
                .any(|f| d.eq_ignore_ascii_case(f))
        })
}

/// Whether a request through the tunnel gets the session, from where its browser says it comes
/// from: a command's and the site's own pages' requests do, and a sibling subdomain's reads. Not
/// another site's, not even a navigation: ssoxy can't tell a `SameSite=Lax` cookie from a
/// `Strict` one. With the browser method the session's request runs in the site's own page, which
/// the site takes for its own, so nothing else may write with it. A browser that sends `Origin`
/// but no `Sec-Fetch-Site` is held to `Origin`.
pub(super) fn signed_in(req: &Request<Incoming>, site_origin: &str) -> bool {
    match fetch_site(req).as_deref() {
        None => req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|o| o.eq_ignore_ascii_case(site_origin)),
        Some("none" | "same-origin") => true,
        Some("same-site") => matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS),
        Some(_) => false,
    }
}

/// Whether a redirect through the tunnel says the session is gone: the client follows the others
/// itself, so only one to the login page's host does.
pub(super) fn to_login(location: Option<&str>, target: &Url, login: Option<&Url>) -> bool {
    let to = location.and_then(|l| target.join(l).ok());
    let (Some(to), Some(login)) = (to, login) else {
        return false;
    };
    to.host_str().is_some()
        && to.host_str() == login.host_str()
        && to.host_str() != target.host_str()
}

/// What a `CONNECT` gets.
pub(super) enum Connect {
    Answered(Response<RespBody>),
    /// One to another host, for [`pass`]: a separate step, since a future that led back to
    /// `handle` through the tunnel could not be shown to be `Send`.
    Elsewhere(Request<Incoming>, Authority),
}

/// Answers a `CONNECT` once its `Proxy-Authorization` holds the token: to the site, `200` and then
/// the tunnel.
pub(super) fn connect<U: Upstream>(
    state: Arc<State<U>>,
    req: Request<Incoming>,
    json: Json,
    peer: std::net::SocketAddr,
) -> Connect {
    if !carries(req.headers(), header::PROXY_AUTHORIZATION, &state.secret) {
        let msg = "ssoxy: missing or wrong token: use {proxy} as the command's HTTPS proxy";
        return Connect::Answered(challenge(json, msg));
    }
    let Some(authority) = req.uri().authority().cloned() else {
        return Connect::Answered(answer(
            json,
            StatusCode::BAD_REQUEST,
            "bad_connect",
            "ssoxy: CONNECT names no host",
        ));
    };
    let to_site = state.mitm.as_ref().is_some_and(|m| {
        authority.host().eq_ignore_ascii_case(&m.host) && authority.port_u16() == Some(m.port)
    });
    if to_site {
        tokio::spawn(async move {
            // An error here is the client hanging up before or during the tunnel.
            let Ok(upgraded) = hyper::upgrade::on(req).await else {
                return;
            };
            let Some(mitm) = state.mitm.as_ref() else {
                return;
            };
            let accept = mitm.acceptor.accept(TokioIo::new(upgraded));
            let Ok(Ok(tls)) = tokio::time::timeout(WAIT, accept).await else {
                return;
            };
            // As TLS settled it, so nothing waits for the client's first bytes to tell.
            let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
            let svc = service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(Tunneled);
                super::handle(state.clone(), req, peer)
            });
            let conn = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
            let mut conn = if h2 {
                conn.http2_only()
            } else {
                conn.http1_only()
            };
            conn.http1()
                .timer(TokioTimer::new())
                .header_read_timeout(WAIT);
            conn.http2()
                .timer(TokioTimer::new())
                .keep_alive_interval(WAIT)
                .keep_alive_timeout(WAIT);
            let _ = conn.serve_connection(TokioIo::new(tls), svc).await;
        });
        return Connect::Answered(ok());
    }
    Connect::Elsewhere(req, authority)
}

/// Connects to another host for a `CONNECT`, and then answers: `200` and the tunnel, untouched, or
/// a `502` that says why not.
pub(super) async fn pass(
    req: Request<Incoming>,
    authority: Authority,
    json: Json,
) -> Response<RespBody> {
    let failed = |why: String| {
        let msg = format!("ssoxy: could not reach {authority}: {why}");
        answer(json, StatusCode::BAD_GATEWAY, "connect_failed", &msg)
    };
    if authority.port_u16().is_none() {
        return failed("CONNECT names no port".into());
    }
    // Never a local or private address, which a web page could reach through a name it rebinds.
    let addrs = match Url::parse(&format!("https://{authority}")) {
        Ok(url) => super::passable(&url).await,
        Err(e) => return failed(e.to_string()),
    };
    let addrs = match addrs {
        None => return failed(PRIVATE.into()),
        Some(a) if a.is_empty() => return failed("its name doesn't resolve".into()),
        Some(a) => a,
    };
    // shortcut: connects straight to the host, past any proxy ssoxy's own requests use (see
    // https://ssoxy.felipecrs.com/guides/company-machines/); go through that proxy too once a company network needs it.
    let mut there =
        match tokio::time::timeout(WAIT, tokio::net::TcpStream::connect(&addrs[..])).await {
            Ok(Ok(there)) => there,
            Ok(Err(e)) => return failed(e.to_string()),
            Err(_) => return failed(format!("no connection within {} s", WAIT.as_secs())),
        };
    tokio::spawn(async move {
        if let Ok(upgraded) = hyper::upgrade::on(req).await {
            let mut client = TokioIo::new(upgraded);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut there).await;
        }
    });
    ok()
}

/// Why ssoxy passes nothing on to a host.
pub(super) const PRIVATE: &str = "it has no public address: ssoxy passes nothing on to a local \
                                  or private address, so put such a host in NO_PROXY";

/// `200` with no body: the tunnel is open.
fn ok() -> Response<RespBody> {
    use http_body_util::BodyExt;
    Response::new(
        http_body_util::Empty::new()
            .map_err(|e| -> crate::upstream::BoxErr { match e {} })
            .boxed(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{
        RootCertStore,
        client::{WebPkiServerVerifier, danger::ServerCertVerifier},
        pki_types::{CertificateDer, ServerName, UnixTime},
    };

    /// The site's certificate names its issuer's key (Authority Key Identifier, OID 2.5.29.35),
    /// which strict X.509 checks, Python 3.13's default, refuse to go without.
    #[test]
    fn the_leaf_names_its_issuers_key() {
        let (_, chain, _, _) = certify(&Host::Domain("app.test".into()), "http://x/c.crl").unwrap();
        assert!(
            chain[0]
                .windows(5)
                .any(|w| w == [0x06, 0x03, 0x55, 0x1d, 0x23])
        );
    }

    /// The site's certificate names the CA's CRL, which the CA signed and which doesn't list it:
    /// a client that refuses an unknown revocation status, as Windows' TLS does, takes it.
    #[test]
    fn the_crl_clears_the_site_s_certificate() {
        let url = "http://127.0.0.1:1/.ssoxy/crl/x.crl";
        let (_, chain, _, crl) = certify(&Host::Domain("app.test".into()), url).unwrap();
        assert!(chain[0].windows(url.len()).any(|w| w == url.as_bytes()));
        let mut roots = RootCertStore::empty();
        roots.add(chain[1].clone()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = |crls: Vec<Vec<u8>>| {
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone())
                .with_crls(crls.into_iter().map(Into::into))
                .build()
                .unwrap()
        };
        let server = ServerName::try_from("app.test").unwrap();
        let check =
            |crls| verifier(crls).verify_server_cert(&chain[0], &[], &server, &[], UnixTime::now());
        check(vec![crl]).unwrap();
        // Another run's CRL doesn't clear it.
        let (_, _, _, other) = certify(&Host::Domain("app.test".into()), url).unwrap();
        assert!(check(vec![other]).is_err());
    }

    /// Whether a TLS client that trusts the CA for `site` takes a certificate for `name` that the
    /// CA signed, as webpki checks it, name constraints included.
    fn trusted(site: &str, name: &str) -> bool {
        let host = Url::parse(site).unwrap().host().unwrap().to_owned();
        let mut ca = ca_params(&host).unwrap();
        valid(&mut ca);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca_der = ca.self_signed(&ca_key).unwrap().der().clone();
        let mut leaf = leaf_params(name).unwrap();
        valid(&mut leaf);
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf_der = leaf
            .signed_by(&leaf_key, &rcgen::Issuer::new(ca, ca_key))
            .unwrap()
            .der()
            .clone();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca_der.to_vec())).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let server = ServerName::try_from(name.to_string()).unwrap();
        verifier
            .verify_server_cert(&leaf_der, &[], &server, &[], UnixTime::now())
            .is_ok()
    }

    #[test]
    fn the_ca_vouches_for_the_site_s_host_alone() {
        assert!(trusted("https://app.test", "app.test"));
        // RFC 5280: a name constraint takes in its subdomains.
        assert!(trusted("https://app.test", "sub.app.test"));
        assert!(!trusted("https://app.test", "other.test"));
        assert!(!trusted("https://app.test", "app.test.evil"));
        assert!(!trusted("https://app.test", "127.0.0.1"));
        assert!(!trusted("https://app.test", "::1"));
        assert!(trusted("https://127.0.0.1", "127.0.0.1"));
        assert!(!trusted("https://127.0.0.1", "127.0.0.2"));
        assert!(!trusted("https://127.0.0.1", "app.test"));
        assert!(trusted("https://[::1]", "::1"));
        assert!(!trusted("https://[::1]", "::2"));
        assert!(!trusted("https://[::1]", "app.test"));
    }

    #[test]
    fn only_a_redirect_to_the_login_host_says_the_session_is_gone() {
        let target = Url::parse("https://app.test/x").unwrap();
        let login = Url::parse("https://sso.test/login").unwrap();
        let to = |l, login| to_login(Some(l), &target, login);
        assert!(to("https://sso.test/auth?next=x", Some(&login)));
        assert!(to("//sso.test/auth", Some(&login)));
        assert!(!to("https://www.app.test/", Some(&login)));
        assert!(!to("https://click.track.test/?u=x", Some(&login)));
        assert!(!to("/login", Some(&login)));
        assert!(!to("https://sso.test/auth", None));
    }

    #[test]
    fn a_site_at_an_address_gets_a_certificate_for_it() {
        for site in ["https://127.0.0.1:8443", "https://[::1]"] {
            let mitm = Mitm::new(&Url::parse(site).unwrap(), "http://127.0.0.1:1")
                .unwrap()
                .unwrap();
            assert!(
                mitm.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"),
                "{site}"
            );
        }
    }
}
