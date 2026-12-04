//! HTTPS through ssoxy as the command's proxy: a `CONNECT` to the site's own host is answered by
//! ssoxy with a certificate from a per-run CA, so its requests go through [`super::handle`] with
//! the session like any other; a `CONNECT` to another host is passed through untouched. See
//! docs/adr/0018-open-source-actors.md.
//!
//! The CA's key is made at start and dropped once it has signed the site's certificate, so nothing
//! can sign with it again; its certificate, `{ca}`, is public. A name constraint limits it to the
//! site's host (and, as RFC 5280 has it, that host's subdomains).
use super::{Json, State, answer, token_ok};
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
        std::fs::write(&path, pem).with_context(|| format!("writing {}", path.display()))?;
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
}

impl Mitm {
    /// A CA and a certificate for `target`'s host, when the site is on HTTPS.
    pub(super) fn new(target: &Url) -> Result<Option<Self>> {
        let (Some(host), "https") = (target.host(), target.scheme()) else {
            return Ok(None);
        };
        let (ca_pem, chain, key) = certify(&host.to_owned())?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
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

/// A CA limited to `host`, and a certificate for `host` that it signed: the CA's PEM, the chain and
/// the leaf's key. The CA's key goes when this returns.
fn certify(
    host: &Host,
) -> Result<(
    String,
    Vec<rustls::pki_types::CertificateDer<'static>>,
    rustls::pki_types::PrivateKeyDer<'static>,
)> {
    use rcgen::{Issuer, KeyPair};
    let mut ca = ca_params(host)?;
    valid(&mut ca);
    let ca_key = KeyPair::generate()?;
    let ca_cert = ca.self_signed(&ca_key)?;

    // An IPv6 address without its brackets, which rcgen takes for an address.
    let mut leaf = leaf_params(&host.to_string().replace(['[', ']'], ""))?;
    valid(&mut leaf);
    let leaf_key = KeyPair::generate()?;
    let leaf_cert = leaf.signed_by(&leaf_key, &Issuer::new(ca, ca_key))?;

    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
    Ok((
        ca_cert.pem(),
        vec![leaf_cert.der().clone(), ca_cert.der().clone()],
        key,
    ))
}

/// Whether a request through the tunnel gets the session, from where its browser says it comes
/// from (Fetch Metadata), as a `SameSite=Lax` cookie would: a command sends no `Sec-Fetch-Site`,
/// and the site's own pages `same-origin`. A sibling subdomain may read; another site only opens a
/// page in a tab. With the browser method the session's request runs in the site's own page, which
/// the site takes for its own, so nothing else may write with it. A browser that sends `Origin`
/// but no `Sec-Fetch-Site` is held to `Origin`.
pub(super) fn signed_in(req: &Request<Incoming>, site_origin: &str) -> bool {
    let get = |name| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase)
    };
    match get("sec-fetch-site").as_deref() {
        None => get(header::ORIGIN.as_str()).is_none_or(|o| o == site_origin),
        Some("none" | "same-origin") => true,
        Some("same-site") => req.method().is_safe(),
        Some("cross-site") => {
            matches!(*req.method(), Method::GET | Method::HEAD)
                && get("sec-fetch-mode").as_deref() == Some("navigate")
                && get("sec-fetch-dest").as_deref() == Some("document")
        }
        Some(_) => false,
    }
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
    let authorized = req
        .headers()
        .get_all(header::PROXY_AUTHORIZATION)
        .iter()
        .any(|v| token_ok(v.to_str().ok(), &state.secret));
    if !authorized {
        let mut resp = answer(
            json,
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            "bad_token",
            "ssoxy: missing or wrong token: use {proxy} as the command's HTTPS proxy",
        );
        resp.headers_mut().insert(
            header::PROXY_AUTHENTICATE,
            header::HeaderValue::from_static("Basic realm=\"ssoxy\""),
        );
        return Connect::Answered(resp);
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
            let svc = service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(Tunneled);
                super::handle(state.clone(), req, peer)
            });
            let mut conn = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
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
    // shortcut: connects straight to the host, past any proxy ssoxy's own requests use; go through
    // that proxy too if a company network needs it.
    let mut there = match tokio::time::timeout(
        WAIT,
        tokio::net::TcpStream::connect(authority.as_str()),
    )
    .await
    {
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
        let (_, chain, _) = certify(&Host::Domain("app.test".into())).unwrap();
        assert!(
            chain[0]
                .windows(5)
                .any(|w| w == [0x06, 0x03, 0x55, 0x1d, 0x23])
        );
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
        let provider = Arc::new(rustls::crypto::ring::default_provider());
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
    fn a_site_at_an_address_gets_a_certificate_for_it() {
        for site in ["https://127.0.0.1:8443", "https://[::1]"] {
            let mitm = Mitm::new(&Url::parse(site).unwrap()).unwrap().unwrap();
            assert!(
                mitm.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"),
                "{site}"
            );
        }
    }
}
