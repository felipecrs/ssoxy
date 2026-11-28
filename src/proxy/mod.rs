//! Loopback reverse proxy. OWNER: proxy worker.
use crate::{config::RunArgs, jar::Jar};
use std::sync::{Arc, Mutex};

pub struct Proxy {
    pub port: u16,
    pub secret: String,
    pub jar: Arc<Mutex<Jar>>,
}

/// Bind 127.0.0.1:args.port, spawn the accept loop on the current runtime, return immediately.
pub async fn start(_args: &RunArgs) -> anyhow::Result<Proxy> {
    anyhow::bail!("proxy::start not implemented yet")
}
