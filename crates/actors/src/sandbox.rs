//! Runs an actor in a container. What it gets: its own image, its input, the per-run CA, and,
//! with a session, a network whose only way out is ssoxy's proxy. What it doesn't: any file of
//! yours (nothing is mounted; files go in and out with `docker cp`), root's capabilities, or the
//! cookies themselves, which ssoxy adds to requests outside the container.
use crate::actor::Actor;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Makes the NSS database Chromium reads trusted roots from, and a CA bundle with the per-run CA.
/// Debian's own image, pinned; `certutil` comes from its package.
const HELPER: &str = "ssoxy-actors-helper:1";
const HELPER_DOCKERFILE: &str = "FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libnss3-tools && rm -rf /var/lib/apt/lists/*
";
/// Passes the actor's network to ssoxy, on the host's loopback.
const RELAY: &str =
    "busybox@sha256:a46257e06c82ad85242d0d38077d0a52d9896389ca60a1a59d3463db586e5fa4";
/// A network with no route out: an actor on it reaches only the relay.
const NETWORK: &str = "ssoxy-actors";
const STORAGE: &str = "/ssoxy/storage";

/// The session, as the method that runs `ssoxy-actors` hands it over: ssoxy as an HTTPS proxy
/// with the run's token, and the CA its certificate for the site comes from.
pub struct Session {
    pub proxy: String,
    pub ca: String,
}

impl Session {
    pub fn from_env() -> Result<Option<Self>> {
        let (Ok(proxy), Ok(ca)) = (std::env::var("SSOXY_PROXY"), std::env::var("SSOXY_CA")) else {
            return Ok(None);
        };
        let ca = std::fs::read_to_string(&ca).with_context(|| format!("reading the CA at {ca}"))?;
        Ok(Some(Self { proxy, ca }))
    }

    /// The proxy's port on the host's loopback.
    fn port(&self) -> Result<&str> {
        self.proxy
            .rsplit_once(':')
            .map(|(_, port)| port.trim_end_matches('/'))
            .filter(|p| p.parse::<u16>().is_ok())
            .with_context(|| "SSOXY_PROXY is not ssoxy's {proxy}")
    }
}

/// Runs actors, sharing one relay to ssoxy between them.
pub struct Sandbox {
    session: Option<Session>,
    /// The proxy URL as the actor sees it, through the relay, once the relay runs.
    relayed: OnceLock<Result<String, String>>,
    relay_name: String,
}

impl Sandbox {
    pub fn new(session: Option<Session>) -> Self {
        Sandbox {
            session,
            relayed: OnceLock::new(),
            relay_name: format!("ssoxy-relay-{}", std::process::id()),
        }
    }

    /// Builds the actor's image if needed, runs it on `input`, and returns its dataset's items.
    pub fn run(&self, actor: &Actor, mut input: Value) -> Result<Vec<Value>> {
        let image = actor.image();
        if !docker_ok(&["image", "inspect", &image]) {
            let (dockerfile, context) = actor.build()?;
            eprintln!("ssoxy-actors: building {image} (once per commit)");
            docker_status(&[
                "build",
                "-q",
                "-t",
                &image,
                "-f",
                path(&dockerfile)?,
                path(&context)?,
            ])?;
        }
        if !docker_ok(&["image", "inspect", HELPER]) {
            let mut build = Command::new("docker")
                .args(["build", "-q", "-t", HELPER, "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .context("running docker: install Docker or Podman")?;
            use std::io::Write;
            build
                .stdin
                .take()
                .unwrap()
                .write_all(HELPER_DOCKERFILE.as_bytes())?;
            ensure!(build.wait()?.success(), "building {HELPER} failed");
        }
        let home = docker(&[
            "run",
            "--rm",
            "--network",
            "none",
            "--entrypoint",
            "sh",
            &image,
            "-c",
            "printf %s \"$HOME\"",
        ])?;
        let home = if home.is_empty() {
            "/root".to_string()
        } else {
            home
        };

        let network = match &self.session {
            Some(_) => {
                let proxy = self.relay()?;
                input["proxyConfiguration"] =
                    json!({ "useApifyProxy": false, "proxyUrls": [proxy] });
                NETWORK.to_string()
            }
            None => {
                input["proxyConfiguration"] = json!({ "useApifyProxy": false });
                "bridge".to_string()
            }
        };

        let files = tempfile::tempdir()?;
        std::fs::write(files.path().join("in.json"), serde_json::to_vec(&input)?)?;
        let helper = Container(docker(&[
            "create",
            "--network",
            "none",
            HELPER,
            "sh",
            "-c",
            PREPARE,
        ])?);
        docker_status(&[
            "cp",
            path(&files.path().join("in.json"))?,
            &format!("{}:/in.json", helper.0),
        ])?;
        if let Some(session) = &self.session {
            std::fs::write(files.path().join("ca.pem"), &session.ca)?;
            docker_status(&[
                "cp",
                path(&files.path().join("ca.pem"))?,
                &format!("{}:/ca.pem", helper.0),
            ])?;
        }
        docker_status(&["start", "-a", &helper.0])?;

        let mut args = vec![
            "create".to_string(),
            "--network".into(),
            network,
            // Nothing a crawler needs takes root's powers; Chromium runs without its own sandbox
            // in Apify's images.
            "--cap-drop".into(),
            "ALL".into(),
            "--security-opt".into(),
            "no-new-privileges".into(),
            "--pids-limit".into(),
            "2048".into(),
            "--memory".into(),
            "4g".into(),
            "--shm-size".into(),
            "1g".into(),
        ];
        let mut env = vec![
            format!("CRAWLEE_STORAGE_DIR={STORAGE}"),
            format!("APIFY_LOCAL_STORAGE_DIR={STORAGE}"),
            "APIFY_HEADLESS=1".into(),
            "CRAWLEE_HEADLESS=1".into(),
            // Apify sets it; some actors look themselves up by it.
            format!("ACTOR_FULL_NAME={}", actor.name),
        ];
        if self.session.is_some() {
            env.extend([
                "NODE_EXTRA_CA_CERTS=/ssoxy/ca.pem".into(),
                "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt".into(),
                "REQUESTS_CA_BUNDLE=/etc/ssl/certs/ca-certificates.crt".into(),
            ]);
        }
        for e in env {
            args.extend(["-e".into(), e]);
        }
        args.push(image);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let actor_box = Container(docker(&args)?);

        copy(&helper.0, "/out/ssoxy", &actor_box.0, "/")?;
        if self.session.is_some() {
            copy(&helper.0, "/out/home/.pki", &actor_box.0, &home)?;
            copy(&helper.0, "/out/etc/ssl/certs", &actor_box.0, "/etc/ssl")?;
        }

        eprintln!(
            "ssoxy-actors: running {} at {}",
            actor.name,
            &actor.commit[..12]
        );
        let status = Command::new("docker")
            .args(["start", "-a", &actor_box.0])
            .stdout(Stdio::from(std::io::stderr()))
            .status()?;

        let out = tempfile::tempdir()?;
        // No dataset directory: the actor pushed nothing.
        let items = if docker_ok(&[
            "cp",
            &format!("{}:{STORAGE}/datasets/default", actor_box.0),
            path(out.path())?,
        ]) {
            read_dataset(&out.path().join("default"))?
        } else {
            vec![]
        };
        if !status.success() && items.is_empty() {
            bail!(
                "{} failed ({status}) with no items: its log is above",
                actor.name
            );
        }
        Ok(items)
    }

    /// The relay to ssoxy, started on first use: a container on the host's network that listens
    /// on the actor network's gateway and connects to ssoxy on loopback.
    fn relay(&self) -> Result<String> {
        self.relayed
            .get_or_init(|| self.start_relay().map_err(|e| format!("{e:#}")))
            .clone()
            .map_err(anyhow::Error::msg)
    }

    fn start_relay(&self) -> Result<String> {
        let session = self.session.as_ref().context("no session")?;
        let port = session.port()?;
        if !docker_ok(&["network", "inspect", NETWORK]) {
            docker(&["network", "create", "--internal", NETWORK])?;
        }
        let gateway = docker(&[
            "network",
            "inspect",
            "-f",
            "{{(index .IPAM.Config 0).Gateway}}",
            NETWORK,
        ])?;
        let _ = docker(&["rm", "-f", &self.relay_name]);
        // Its own port, not ssoxy's: WSL's mirrored networking shares ports with Windows, where
        // ssoxy already holds that one.
        let listen = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port()
            .to_string();
        docker(&[
            "run",
            "-d",
            "--name",
            &self.relay_name,
            "--network",
            "host",
            "--cap-drop",
            "ALL",
            RELAY,
            "tcpsvd",
            &gateway,
            &listen,
            "nc",
            "127.0.0.1",
            port,
        ])?;
        std::thread::sleep(std::time::Duration::from_millis(500));
        if docker(&["inspect", "-f", "{{.State.Running}}", &self.relay_name])? != "true" {
            let log = docker(&["logs", &self.relay_name]).unwrap_or_default();
            bail!("the relay to ssoxy stopped: {log}");
        }
        let (scheme_auth, _) = session
            .proxy
            .rsplit_once('@')
            .context("SSOXY_PROXY has no token")?;
        Ok(format!("{scheme_auth}@{gateway}:{listen}"))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if self.relayed.get().is_some() {
            let _ = docker(&["rm", "-f", &self.relay_name]);
        }
    }
}

/// What the helper puts in `/out`, for `docker cp` to copy into the actor's container, all
/// writable by the actor's own user.
const PREPARE: &str = r#"set -e
mkdir -p /out/ssoxy/storage/key_value_stores/default /out/home/.pki/nssdb /out/etc/ssl/certs
cp /in.json /out/ssoxy/storage/key_value_stores/default/INPUT.json
if [ -f /ca.pem ]; then
  cp /ca.pem /out/ssoxy/ca.pem
  certutil -N -d sql:/out/home/.pki/nssdb --empty-password
  certutil -A -d sql:/out/home/.pki/nssdb -n ssoxy -t C,, -i /ca.pem
  cat /etc/ssl/certs/ca-certificates.crt /ca.pem > /out/etc/ssl/certs/ca-certificates.crt
fi
chmod -R a+rwX /out
"#;

/// A container, removed when dropped.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = docker(&["rm", "-f", &self.0]);
    }
}

/// Copies `from`'s `src` into `to`'s `dest` directory as a tar stream, which keeps its modes.
fn copy(from: &str, src: &str, to: &str, dest: &str) -> Result<()> {
    let mut out = Command::new("docker")
        .args(["cp", &format!("{from}:{src}"), "-"])
        .stdout(Stdio::piped())
        .spawn()?;
    let into = Command::new("docker")
        .args(["cp", "-", &format!("{to}:{dest}")])
        .stdin(out.stdout.take().unwrap())
        .status()?;
    ensure!(
        out.wait()?.success() && into.success(),
        "copying {src} into the actor's container failed"
    );
    Ok(())
}

/// The dataset's items, in the order the actor pushed them: one file each, numbered.
fn read_dataset(dir: &std::path::Path) -> Result<Vec<Value>> {
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("__"))
        })
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| Ok(serde_json::from_slice(&std::fs::read(p)?)?))
        .collect()
}

fn path(p: &std::path::Path) -> Result<&str> {
    p.to_str().context("a path is not UTF-8")
}

fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker")
        .args(args)
        .output()
        .context("running docker: install Docker or Podman")?;
    ensure!(
        out.status.success(),
        "docker {} failed: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn docker_status(args: &[&str]) -> Result<()> {
    let status = Command::new("docker")
        .args(args)
        .stdout(Stdio::null())
        .status()
        .context("running docker: install Docker or Podman")?;
    ensure!(status.success(), "docker {} failed", args[0]);
    Ok(())
}

fn docker_ok(args: &[&str]) -> bool {
    Command::new("docker")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dataset_comes_back_in_push_order_without_metadata() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("000000002.json", r#"{"n":2}"#),
            ("000000001.json", r#"{"n":1}"#),
            ("__metadata__.json", r#"{"id":"x"}"#),
        ] {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        assert_eq!(
            read_dataset(dir.path()).unwrap(),
            vec![json!({"n":1}), json!({"n":2})]
        );
    }

    #[test]
    fn the_relay_port_comes_from_the_proxy_url() {
        let session = |proxy: &str| Session {
            proxy: proxy.into(),
            ca: String::new(),
        };
        assert_eq!(
            session("http://ssoxy:s3cret@127.0.0.1:18701")
                .port()
                .unwrap(),
            "18701"
        );
        assert!(session("http://ssoxy:s3cret@127.0.0.1").port().is_err());
    }
}
