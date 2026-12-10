//! Hidden diagnostic client used by the end-to-end tests (and handy manual debugging).
//! Makes one request through the proxy and prints what it saw, in a line-oriented format the
//! tests parse: `STATUS <code>`, optional `LOCATION <value>` with `LOCATION_ON_PROXY <bool>` /
//! `SETCOOKIE <value>`, a blank line, then the body.
use crate::config::ProbeArgs;
use anyhow::{Context, Result};

/// Runs `ssoxy probe ...` and exits when that is the command line: the client is no subcommand of
/// the binary, so a build without `test-hooks` has none and `--help` lists none.
pub(crate) fn serve_if_asked(args: &[std::ffi::OsString]) {
    #[derive(clap::Parser)]
    #[command(name = "ssoxy probe")]
    struct Probe {
        #[command(flatten)]
        args: ProbeArgs,
    }
    if args.get(1).is_none_or(|a| a != "probe") {
        return;
    }
    let args = <Probe as clap::Parser>::parse_from(&args[1..]).args;
    let code = crate::run::runtime()
        .and_then(|rt| rt.block_on(run(args)))
        .unwrap_or_else(|e| {
            eprintln!("ssoxy: {e:#}");
            70
        });
    std::process::exit(code.into());
}

pub async fn run(args: ProbeArgs) -> Result<u8> {
    if let Some(secs) = args.sleep_secs {
        // Used by the signal-propagation test: say we are running, then block until killed.
        println!("SLEEPING");
        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
        return Ok(args.exit_code);
    }
    if let Some(secs) = args.delay_secs {
        use std::io::Write;
        println!("WAITING");
        let _ = std::io::stdout().flush();
        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
    }

    let url = args.url.join(&args.path).context("joining probe path")?;
    let client = crate::upstream::http_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut rb = match &args.data {
        Some(body) => client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.clone()),
        None => client.get(url),
    };
    if args.accept_json {
        rb = rb.header(reqwest::header::ACCEPT, "application/json");
    }
    if args.send_origin {
        rb = rb.header(reqwest::header::ORIGIN, "https://evil.example");
    }
    if args.bad_host {
        rb = rb.header(reqwest::header::HOST, "evil.example");
    }
    if let Some(var) = &args.bearer_env
        && let Ok(secret) = std::env::var(var)
    {
        rb = rb.header(reqwest::header::AUTHORIZATION, format!("Bearer {secret}"));
    }
    if let Some(var) = &args.basic_env
        && let Ok(secret) = std::env::var(var)
    {
        rb = rb.basic_auth("ssoxy", Some(secret));
    }
    if let Some(var) = &args.headers_env {
        let json = std::env::var(var).with_context(|| format!("{var} is not set"))?;
        let headers: std::collections::HashMap<String, String> =
            serde_json::from_str(&json).with_context(|| format!("{var} is no JSON object"))?;
        for (name, value) in headers {
            rb = rb.header(name, value);
        }
    }
    if let Some(n) = args.concurrent {
        // Request `i` asks for `?i=<i>`; an answer routed to the wrong caller prints MISMATCH.
        let mut set = tokio::task::JoinSet::new();
        for i in 0..n {
            let rb = rb.try_clone().context("cloning the probe request")?;
            set.spawn(async move {
                let r = rb.query(&[("i", i)]).send().await?;
                let status = r.status().as_u16();
                let ok = r.text().await?.contains(&format!("\"query\":\"i={i}\""));
                Ok::<_, reqwest::Error>((i, status, ok))
            });
        }
        let mut answers = set
            .join_all()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        answers.sort_unstable();
        for (_, status, ok) in answers {
            println!("STATUS {status} {}", if ok { "MATCH" } else { "MISMATCH" });
        }
        return Ok(args.exit_code);
    }
    let resp = rb.send().await.context("probe request failed")?;
    println!("STATUS {}", resp.status().as_u16());
    if let Some(loc) = resp.headers().get(reqwest::header::LOCATION) {
        let loc = loc.to_str().unwrap_or("");
        println!("LOCATION {loc}");
        // `run` shows the site's URL in place of ssoxy's in what the probe prints, so the probe
        // says here whether the redirect it got stays on the proxy.
        let here = url::Url::parse(loc).is_ok_and(|l| l.origin() == args.url.origin());
        println!("LOCATION_ON_PROXY {here}");
    }
    if let Some(sc) = resp.headers().get(reqwest::header::SET_COOKIE) {
        println!("SETCOOKIE {}", sc.to_str().unwrap_or(""));
    }
    println!();
    let body = resp.text().await.unwrap_or_default();
    print!("{body}");

    Ok(args.exit_code)
}
