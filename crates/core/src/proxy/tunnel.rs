//! HTTPS through ssoxy as the command's proxy: a `CONNECT` to the site's own host is answered by
//! ssoxy with a certificate from a per-run CA, so its requests go through [`super::handle`] with
//! the session like any other; a `CONNECT` to another host is passed through untouched. See
//! docs/adr/0018-open-source-actors.md.
//!
//! The CA's key is made at start and lives only in memory; its certificate, `{ca}` in an `--env`
//! value, is public. A name constraint limits it to the site's host, so it can vouch for nothing
//! else even where it is trusted.
use super::{Json, State, answer, token_ok};
use crate::upstream::{RespBody, Upstream};
use anyhow::{Context, Result};
use hyper::{Request, Response, StatusCode, body::Incoming, header, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, rustls};
use url::Url;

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
    host: String,
    port: u16,
    acceptor: TlsAcceptor,
    /// The CA's certificate, PEM.
    pub(super) ca_pem: String,
}

impl Mitm {
    /// A CA and a certificate for `target`'s host, when the site is on HTTPS.
    pub(super) fn new(target: &Url) -> Result<Option<Self>> {
        let (Some(host), "https") = (target.host_str(), target.scheme()) else {
            return Ok(None);
        };
        let host = host.to_ascii_lowercase();
        let (ca_pem, chain, key) = certify(&host)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .context("setting up TLS for the site's host")?;
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Some(Self {
            port: target.port_or_known_default().unwrap_or(443),
            host,
            acceptor: TlsAcceptor::from(Arc::new(config)),
            ca_pem,
        }))
    }
}

/// A CA limited to `host`, and a certificate for `host` that it signed: the CA's PEM, the chain and
/// the leaf's key.
fn certify(
    host: &str,
) -> Result<(
    String,
    Vec<rustls::pki_types::CertificateDer<'static>>,
    rustls::pki_types::PrivateKeyDer<'static>,
)> {
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa,
        Issuer, KeyPair, KeyUsagePurpose, NameConstraints,
    };
    let now = time::OffsetDateTime::now_utc();
    // A day back for clocks that run behind; a long `run` outlives a short validity.
    let (from, until) = (
        now - time::Duration::days(1),
        now + time::Duration::days(365),
    );

    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.distinguished_name
        .push(DnType::CommonName, format!("ssoxy per-run CA for {host}"));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName(host.to_string())],
        excluded_subtrees: vec![],
    });
    (ca.not_before, ca.not_after) = (from, until);
    let ca_key = KeyPair::generate()?;
    let ca_cert = ca.self_signed(&ca_key)?;

    let mut leaf = CertificateParams::new(vec![host.to_string()])?;
    leaf.distinguished_name.push(DnType::CommonName, host);
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    // Python 3.13's default context checks X.509 strictly, which wants it.
    leaf.use_authority_key_identifier_extension = true;
    (leaf.not_before, leaf.not_after) = (from, until);
    let leaf_key = KeyPair::generate()?;
    let leaf_cert = leaf.signed_by(&leaf_key, &Issuer::new(ca, ca_key))?;

    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
    Ok((
        ca_cert.pem(),
        vec![leaf_cert.der().clone(), ca_cert.der().clone()],
        key,
    ))
}

/// Answers a `CONNECT`: `200` and then the tunnel, once its `Proxy-Authorization` holds the token.
pub(super) fn connect<U: Upstream>(
    state: Arc<State<U>>,
    req: Request<Incoming>,
    json: Json,
    peer: std::net::SocketAddr,
) -> Response<RespBody> {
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
        return resp;
    }
    let Some(authority) = req.uri().authority().cloned() else {
        return answer(
            json,
            StatusCode::BAD_REQUEST,
            "bad_connect",
            "ssoxy: CONNECT names no host",
        );
    };
    let to_site = state.mitm.as_ref().is_some_and(|m| {
        authority.host().eq_ignore_ascii_case(&m.host) && authority.port_u16() == Some(m.port)
    });
    tokio::spawn(async move {
        // An error here is the client hanging up before or during the tunnel.
        let Ok(upgraded) = hyper::upgrade::on(req).await else {
            return;
        };
        let client = TokioIo::new(upgraded);
        if !to_site {
            // shortcut: connects straight to the host, past any proxy ssoxy's own requests use;
            // go through that proxy too if a company network needs it.
            if let Ok(mut site) = tokio::net::TcpStream::connect(authority.as_str()).await {
                let mut client = client;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut site).await;
            }
            return;
        }
        let Some(mitm) = state.mitm.as_ref() else {
            return;
        };
        let Ok(tls) = mitm.acceptor.accept(client).await else {
            return;
        };
        let svc = service_fn(move |mut req: Request<Incoming>| {
            req.extensions_mut().insert(Tunneled);
            super::handle(state.clone(), req, peer)
        });
        let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
            .serve_connection(TokioIo::new(tls), svc)
            .await;
    });
    use http_body_util::BodyExt;
    Response::new(
        http_body_util::Empty::new()
            .map_err(|e| -> crate::upstream::BoxErr { match e {} })
            .boxed(),
    )
}

#[cfg(test)]
mod tests {
    /// The site's certificate names its issuer's key (Authority Key Identifier, OID 2.5.29.35),
    /// which strict X.509 checks, Python 3.13's default, refuse to go without.
    #[test]
    fn the_leaf_names_its_issuers_key() {
        let (_, chain, _) = super::certify("app.test").unwrap();
        assert!(
            chain[0]
                .windows(5)
                .any(|w| w == [0x06, 0x03, 0x55, 0x1d, 0x23])
        );
    }
}
