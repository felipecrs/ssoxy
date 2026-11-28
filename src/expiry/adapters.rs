//! App adapters (Grafana first). OWNER: expiry worker.
//! Hook: after an upstream response, `detect` says whether the app wants the client to take part in a
//! session refresh; `refresh` performs it through the proxy-provided `Upstream`, which also updates the jar.
use bytes::Bytes;
use url::Url;

/// Provided by the proxy: issue a request to the target with jar cookies and apply Set-Cookie to the jar.
pub trait Upstream {
    fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Bytes,
    ) -> impl std::future::Future<Output = anyhow::Result<(u16, Bytes)>> + Send;
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    Grafana,
}

impl Adapter {
    pub fn all() -> &'static [Adapter] {
        &[Adapter::Grafana]
    }
    pub fn name(&self) -> &'static str {
        match self {
            Adapter::Grafana => "grafana",
        }
    }
    /// Does this response (status + first bytes of body) ask the client to refresh the session?
    pub fn detect(&self, status: u16, body_prefix: &[u8]) -> bool {
        match self {
            // Grafana answers an expired token with 401 + {"messageId":"session.token.rotate"}.
            Adapter::Grafana => status == 401 && contains(body_prefix, b"session.token.rotate"),
        }
    }
    /// Perform the refresh. Ok(true) = refreshed, caller should retry the original request once.
    pub async fn refresh<U: Upstream>(&self, _target: &Url, up: &U) -> anyhow::Result<bool> {
        match self {
            // shortcut: rotating from the proxy shares one server-side session with the browser
            // and MAY log the browser out. Needs real-world confirmation before we rely on it.
            Adapter::Grafana => {
                let (status, _body) = up
                    .request("POST", "/api/user/auth-tokens/rotate", &[], Bytes::new())
                    .await?;
                Ok(status == 200)
            }
        }
    }
}
