//! PROBE (temporary, never merged): records browser timings and hang diagnostics when
//! `SSOXY_PROBE_DIR` is set, for the flake probe workflow.
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn dir() -> Option<PathBuf> {
    std::env::var_os("SSOXY_PROBE_DIR").map(PathBuf::from)
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Extra browser flags: Chrome's own log, one file per start, tagged with `tag`.
pub fn args(tag: &str) -> Vec<String> {
    static N: AtomicU32 = AtomicU32::new(0);
    let Some(d) = dir() else { return vec![] };
    let n = N.fetch_add(1, Ordering::Relaxed);
    let log = d.join(format!(
        "chrome-{:.3}-{}-{n}-{tag}.log",
        now(),
        std::process::id()
    ));
    let mut args = vec![
        "--enable-logging".into(),
        format!("--log-file={}", log.display()),
        "--log-level=0".into(),
    ];
    // Per-leg switches under test, e.g. "--disable-gpu".
    if let Ok(extra) = std::env::var("SSOXY_PROBE_EXTRA") {
        args.extend(extra.split_whitespace().map(String::from));
    }
    args
}

/// One line in `events.tsv`: when, who, what, how long.
pub fn event(kind: &str, secs: f64, detail: &str) {
    let Some(d) = dir() else { return };
    let line = format!(
        "{:.3}\t{}\t{kind}\t{secs:.3}\t{detail}\n",
        now(),
        std::process::id()
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join("events.tsv"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Runs `SSOXY_PROBE_DIAG <pid> <why>` (process list and stacks) before a stuck browser is killed.
pub fn diag(pid: u32, why: &str) {
    event("diag", 0.0, &format!("pid={pid} {why}"));
    let Some(script) = std::env::var_os("SSOXY_PROBE_DIAG") else {
        return;
    };
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("pwsh");
        c.args(["-NoProfile", "-File"]).arg(script);
        c
    } else {
        let mut c = std::process::Command::new("bash");
        c.arg(script);
        c
    };
    let _ = cmd.arg(pid.to_string()).arg(why).status();
}
