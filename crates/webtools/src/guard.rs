//! A proxy on this machine for ssoxy's own browser when it reads a page with no session, for a site
//! the extension refused (ADR 0094): the browser connects to nothing but the public internet.
//!
//! The quiet client's guard ([`crate::quiet`], `PublicOnly`) is in the client's resolver; a browser
//! resolves names itself, follows redirects and lets a page call any address. So every connection of
//! that browser goes through here: the proxy resolves the name, drops every address that is not the
//! public internet's and connects to what is left, so that a name that answers differently on a
//! second look reaches nothing. It speaks `CONNECT` only. Chrome sends a `CONNECT` for `https` and
//! for `wss` and `ws`, and a plain request for `http`, which it refuses: those pages are the quiet
//! client's, and one that needs scripts over plain `http` waits for the user's click.
//!
//! shortcut: no plain-`http` forwarding. Add it when a page that needs scripts is served over
//! plain `http` only and that matters.
//!
//! ssoxy's own browser for the user's pages (`cookies`, `capture`, `web.render`, `screenshot`) has
//! no proxy: there a host outside `allow` is checked by [`private`] on each document it asks for
//! and each redirect hop (ADR 0094).
use crate::failure::{Code, Failure};
use crate::quiet::{only_public, public};
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::{Host, Url};

/// Whether `url` is at an address of this machine or its network: written as one, `localhost`, or
/// a name that resolves to one now. For a name, `198.18.0.0/15` doesn't count: a VPN with fake-IP
/// DNS answers every name from it.
///
/// shortcut: the browser resolves the name again, so one that answers differently the second time
/// gets through. Send this browser through [`Guard`] too once it forwards plain `http` and a
/// machine's own proxy.
pub(crate) async fn private(url: &Url) -> bool {
    let name = match url.host() {
        Some(Host::Ipv4(a)) => return !public(a.into()),
        Some(Host::Ipv6(a)) => return !public(a.into()),
        Some(Host::Domain(d)) => d.trim_end_matches('.'),
        None => return false,
    };
    if name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    // A name that doesn't resolve here is the browser's to fail.
    let Ok(found) = tokio::net::lookup_host((name, 0)).await else {
        return false;
    };
    let fake = |ip: IpAddr| matches!(ip, IpAddr::V4(a) if a.octets()[0] == 198 && a.octets()[1] & 0xfe == 18);
    found.map(|a| a.ip()).any(|ip| !public(ip) && !fake(ip))
}

/// The failure of a load that would have reached this machine or its network for a host outside
/// `allow`.
pub(crate) fn not_allowed_here(url: &Url) -> anyhow::Error {
    let host = url.host_str().unwrap_or_default();
    let message = format!(
        "{host} is an address on this machine or its network, which ssoxy loads only for a host \
         in `allow`"
    );
    Failure::new(Code::SiteNotAllowed, message)
        .host(host)
        .agent("Ask the user (see `user`), or use another source.")
        .user(format!(
            "to let ssoxy load {host}, run `ssoxy allow add {host}`"
        ))
        .into()
}

/// The most of a request's head that is read.
const HEAD: usize = 16 << 10;
/// How long a connection to a site has to be made.
const CONNECT: Duration = Duration::from_secs(10);

/// The proxy, listening until it is dropped.
pub(crate) struct Guard {
    port: u16,
    /// The hosts it was asked for, refused ones included: how the browser is shown to use it.
    asked: Arc<Mutex<HashSet<String>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

impl Guard {
    /// Listens on the loopback. `reachable` names the hosts it connects to whatever their address:
    /// only a test's, whose server is on the loopback.
    pub(crate) async fn start(reachable: Vec<String>) -> Result<Guard> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("starting the proxy that guards ssoxy's own browser")?;
        let port = listener.local_addr()?.port();
        let asked: Arc<Mutex<HashSet<String>>> = Arc::default();
        let (seen, reachable) = (asked.clone(), Arc::new(reachable));
        let accept = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (seen, reachable) = (seen.clone(), reachable.clone());
                tokio::spawn(async move {
                    // A connection that fails is the browser's to report: it closes.
                    let _ = serve(client, &reachable, &seen).await;
                });
            }
        });
        Ok(Guard {
            port,
            asked,
            accept,
        })
    }

    /// The flags that send all of a Chromium browser's traffic here. `<-loopback>` takes away
    /// Chrome's implicit bypass of the loopback and the link-local ranges, which would connect
    /// straight to them
    /// (https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md#implicit-bypass-rules).
    /// WebRTC is UDP, which no proxy carries: under this policy it sends none (Chrome maps the
    /// switch to its preference in `chrome_command_line_pref_store.cc`; the content switch with
    /// `force-` in front does nothing in Chrome). WebTransport fails on its own with a proxy set
    /// (`DedicatedWebTransportHttp3Client::DoCheckProxyComplete`).
    pub(crate) fn flags(&self) -> [String; 3] {
        [
            format!("--proxy-server=127.0.0.1:{}", self.port),
            "--proxy-bypass-list=<-loopback>".to_owned(),
            "--webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        ]
    }

    /// Takes `host` off what it was asked for: a browser started later asks again.
    pub(crate) fn forget(&self, host: &str) {
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host);
    }

    /// Whether the browser asked it for `host`.
    pub(crate) fn asked_for(&self, host: &str) -> bool {
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(host)
    }
}

/// Answers one connection: a `CONNECT` to a public address is relayed; anything else is refused.
async fn serve(
    mut client: TcpStream,
    reachable: &[String],
    asked: &Mutex<HashSet<String>>,
) -> Result<()> {
    let mut head = Vec::new();
    let end = loop {
        let mut piece = [0u8; 4096];
        let n = client.read(&mut piece).await?;
        if n == 0 || head.len() + n > HEAD {
            bail!("no request");
        }
        head.extend_from_slice(&piece[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let line = String::from_utf8_lossy(&head[..end]);
    let target = (line.strip_prefix("CONNECT ")).and_then(|l| l.split_once(' '));
    // A plain request says the whole URL: its host is noted, so that it counts as asked for.
    let host_port = target.map(|(t, _)| t).and_then(split);
    let Some((host, port)) = host_port else {
        return refuse(&mut client).await;
    };
    asked
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(host.to_owned());
    let Ok(mut site) = connect(host, port, reachable).await else {
        return refuse(&mut client).await;
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    site.write_all(&head[end..]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut site).await?;
    Ok(())
}

async fn refuse(client: &mut TcpStream) -> Result<()> {
    client
        .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    Ok(())
}

/// `host:port` as `CONNECT` says it, with an IPv6 address in brackets.
fn split(target: &str) -> Option<(&str, u16)> {
    let (host, port) = target.rsplit_once(':')?;
    let host = host
        .strip_prefix('[')
        .map_or(Some(host), |h| h.strip_suffix(']'))?;
    Some((host, port.parse().ok()?)).filter(|(h, _)| !h.is_empty())
}

/// A connection to `host`, at an address that is the public internet's, unless `reachable` names
/// the host. The address connected to is one of those looked at here.
async fn connect(host: &str, port: u16, reachable: &[String]) -> Result<TcpStream> {
    let found: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => {
            if !public(ip) && !reachable.iter().any(|r| r == host) {
                bail!("not a public address");
            }
            vec![SocketAddr::new(ip, port)]
        }
        Err(_) => only_public(
            tokio::net::lookup_host((host, port)).await?.collect(),
            host,
            reachable,
        ),
    };
    let mut last = None;
    for at in found {
        match tokio::time::timeout(CONNECT, TcpStream::connect(at)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last = Some(anyhow::Error::from(e)),
            Err(e) => last = Some(anyhow::Error::from(e)),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no public address")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server on the loopback that says hello to whoever connects, and counts them.
    async fn hello() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = tcp.write_all(b"hello").await;
            }
        });
        (port, hits)
    }

    /// What the proxy answers `request` with, up to what the site sends after it.
    async fn ask(guard: &Guard, request: &str) -> String {
        let mut tcp = TcpStream::connect(("127.0.0.1", guard.port)).await.unwrap();
        tcp.write_all(request.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let mut piece = [0u8; 512];
        while let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_secs(2), tcp.read(&mut piece)).await
        {
            got.extend_from_slice(&piece[..n]);
            if n == 0 || got.ends_with(b"hello") {
                break;
            }
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    #[tokio::test]
    async fn it_tunnels_to_a_reachable_host_and_refuses_every_private_one() {
        let (port, hits) = hello().await;
        let guard = Guard::start(vec!["127.0.0.1".into()]).await.unwrap();
        let said = ask(
            &guard,
            &format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n"),
        )
        .await;
        assert!(said.starts_with("HTTP/1.1 200"), "{said}");
        assert!(said.ends_with("hello"), "{said}");
        assert!(guard.asked_for("127.0.0.1"));
        // Not the host named: the loopback by its other names, a private range, the metadata
        // address, and every other spelling the quiet client's guard knows. A name that resolves
        // here reaches nothing either.
        let guard = Guard::start(Vec::new()).await.unwrap();
        for host in [
            "127.0.0.1",
            "localhost",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "10.0.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
        ] {
            let request = format!("CONNECT {host}:{port} HTTP/1.1\r\n\r\n");
            let said = ask(&guard, &request).await;
            assert!(said.starts_with("HTTP/1.1 403"), "{host}: {said}");
        }
        // A plain request, a `GET` of a private address and no `host:port` are refused too.
        for request in [
            format!("GET http://127.0.0.1:{port}/ HTTP/1.1\r\n\r\n"),
            "CONNECT nowhere HTTP/1.1\r\n\r\n".to_owned(),
            "nonsense\r\n\r\n".to_owned(),
        ] {
            let said = ask(&guard, &request).await;
            assert!(said.starts_with("HTTP/1.1 403"), "{request:?}: {said}");
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn an_address_of_this_machine_or_its_network_is_private() {
        let private = |url: &str| {
            let url = Url::parse(url).unwrap();
            async move { private(&url).await }
        };
        for url in [
            "http://127.0.0.1/",
            "http://127.1/",
            "http://[::1]/",
            "http://localhost:3000/",
            "http://app.localhost./",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/",
            "http://198.18.0.1/",
        ] {
            assert!(private(url).await, "{url}");
        }
        for url in [
            "https://93.184.216.34/",
            "https://nothing.invalid/",
            "data:,x",
        ] {
            assert!(!private(url).await, "{url}");
        }
    }

    #[test]
    fn a_connect_target_is_a_host_and_a_port() {
        assert_eq!(split("a.example:443"), Some(("a.example", 443)));
        assert_eq!(split("[2001:db8::1]:8443"), Some(("2001:db8::1", 8443)));
        for bad in ["a.example", "a.example:x", ":443", "[::1:443"] {
            assert_eq!(split(bad), None, "{bad}");
        }
    }
}
