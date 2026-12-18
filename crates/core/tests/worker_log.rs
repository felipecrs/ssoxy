//! The lines a worker of the relay (ADR 0084) writes for a wait of its own (ADR 0059): the relay's
//! `pid` and `at`, so that the dashboard keeps one entry for the server the host started, and
//! takes the lines of a second worker, hours later, for that process's. A test binary of its own:
//! it makes the process a worker for as long as it lives.
use ssoxy_core::log::{self, WaitFor};
use ssoxy_core::reload::{RELAY_AT_ENV, RELAY_ENV, WORKER_ENV};
use ssoxy_core::settings::Paths;

#[test]
fn a_worker_writes_its_waits_as_the_relay_that_started_it() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: the only test in this binary, so no other thread reads the environment.
    unsafe {
        std::env::set_var("SSOXY_HOME", dir.path());
        std::env::set_var(WORKER_ENV, "1");
        std::env::set_var(RELAY_ENV, "4242421");
        std::env::set_var(RELAY_AT_ENV, "2026-12-10T08:30:00Z");
    }
    assert!(ssoxy_core::reload::is_worker());
    let at = ssoxy_core::reload::relay_at().expect("the relay's at");
    log::began(at, "web mcp", None);
    let wait = log::wait(WaitFor::Allow, "wiki.example.com");
    drop(wait);
    let text = std::fs::read_to_string(log::path(&Paths::get().unwrap())).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let said: Vec<_> = lines
        .iter()
        .map(|l| l["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(said, ["waiting", "running"], "{text}");
    for l in &lines {
        assert_eq!(l["pid"], 4242421, "{text}");
        assert_eq!(l["at"], "2026-12-10T08:30:00Z", "{text}");
        assert_eq!(l["command"], "web mcp", "{text}");
    }
    // The wait began when it did, which is the worker's own time.
    assert_ne!(lines[0]["since"], lines[0]["at"], "{text}");
}
