//! **Health**: is ssoxy set up to work. The quick checks read files (the config file, the allow
//! list, the log, the browsers' profile folders); the slow one is `ssoxy setup --json`, which asks
//! each browser's host whether the extension is connected and may read your sites. It runs in a
//! hidden child, once when the tab is first opened and again on `r`, so the dashboard adds no
//! second implementation of the check (ADR 0051). It only reads; registering a browser stays
//! `ssoxy setup --browser`.
use crate::data::{Env, Event};
use crate::fmt::{clean, clip};
use crate::state::{App, Msg, Nav};
use crate::tabs::sites;
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use ssoxy_core::config::BrowserKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const KEYS: &[(&str, &str)] = &[("r", "run the check again"), ("↑↓", "scroll")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ok,
    Info,
    Warn,
    Bad,
}

/// A check that read a file.
#[derive(Clone, Debug)]
pub struct Check {
    pub status: Status,
    pub name: &'static str,
    pub detail: String,
}

fn check(status: Status, name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        status,
        name,
        detail: clip(&clean(&detail.into()), 300),
    }
}

/// The checks that only read files, from what the snapshot already holds and the log's size.
pub fn quick(env: &Env, sites: &sites::Data, events: &[Event], unreadable: usize) -> Vec<Check> {
    let mut out = Vec::new();
    match (&sites.error, sites.found) {
        (Some(e), _) => out.push(check(
            Status::Bad,
            "Config file",
            format!("{} does not parse: {e}", sites.path),
        )),
        (None, false) => out.push(check(
            Status::Info,
            "Config file",
            format!(
                "{} is not there yet: the defaults apply, and the first allowed host writes it",
                sites.path
            ),
        )),
        (None, true) => out.push(check(
            Status::Ok,
            "Config file",
            format!(
                "{}: {} site(s), {} allowed host(s)",
                sites.path,
                sites.sites.len(),
                sites.allow.len()
            ),
        )),
    }
    for w in &sites.warnings {
        out.push(check(Status::Warn, "Config file", w.clone()));
    }
    if sites.error.is_none() {
        if sites.allow.is_empty() {
            // What to do first is `ssoxy setup`'s `Next:`, shown below: one text for it.
            out.push(check(
                Status::Info,
                "Allow list",
                "No host is allowed yet: the check below says what to do first. Sites: `a` allows one.",
            ));
        } else if sites.allow.iter().any(|a| a == "*") {
            out.push(check(
                Status::Warn,
                "Allow list",
                "`*` is in `allow`: every site may use your session.",
            ));
        } else {
            out.push(check(
                Status::Ok,
                "Allow list",
                format!("{} host pattern(s)", sites.allow.len()),
            ));
        }
        let unlisted: Vec<&str> = sites
            .sites
            .iter()
            .filter(|s| s.allowed_by.is_none())
            .map(|s| s.name.as_str())
            .collect();
        if !unlisted.is_empty() {
            out.push(check(
                Status::Warn,
                "Sites",
                format!("not in `allow`, so they fail: {}", unlisted.join(", ")),
            ));
        }
    }
    let size = std::fs::metadata(env.log()).map_or(0, |m| m.len());
    out.push(check(
        Status::Ok,
        "Log",
        format!(
            "{} line(s), {} KiB in {}{}",
            events.len(),
            size / 1024,
            env.data.display(),
            if unreadable > 0 {
                format!(", {unreadable} line(s) unreadable")
            } else {
                String::new()
            }
        ),
    ));
    // The `cookies` method needs the browser's profile folder.
    let found: Vec<&str> = [
        BrowserKind::Chrome,
        BrowserKind::Edge,
        BrowserKind::Brave,
        BrowserKind::Chromium,
        BrowserKind::Vivaldi,
    ]
    .into_iter()
    .filter(|b| ssoxy_core::browser::default_user_data_dir(*b).is_some_and(|d| d.is_dir()))
    .map(BrowserKind::name)
    .collect();
    out.push(match found.is_empty() {
        true => check(
            Status::Info,
            "Cookies method",
            "no Chromium browser's profile folder found (Firefox is read by profile, not here)",
        ),
        false => check(
            Status::Ok,
            "Cookies method",
            format!("profile folder found for {}", found.join(", ")),
        ),
    });
    out
}

/// What `ssoxy setup --json` answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// What is missing, in the order to fix it. Empty when everything works.
    pub missing: Vec<String>,
    /// The check as a person reads it.
    pub report: String,
}

/// The `setup --json` envelope in `stdout`: its `data`, even when the check found something
/// missing (it exits 1 then), or the error it gave.
pub fn parse(stdout: &str) -> Result<Report, String> {
    let v: Value =
        serde_json::from_str(stdout).map_err(|e| format!("setup answered no JSON: {e}"))?;
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    match v.get("data") {
        Some(d) if d.is_object() => Ok(Report {
            missing: strings(&d["missing"]),
            report: d["report"].as_str().unwrap_or_default().to_owned(),
        }),
        _ => Err(v["error"]["message"]
            .as_str()
            .unwrap_or("setup failed")
            .to_owned()),
    }
}

/// How long the slow check may take before it is stopped.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Runs `exe setup --json` and reads its answer. No window opens for it, nothing may ask, and it is
/// killed when it takes longer than [`TIMEOUT`] or `cancel` is set.
fn run_child(exe: &std::path::Path, cancel: &AtomicBool) -> Result<Report, String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["setup", "--json"])
        .env("SSOXY_ASK", "never")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_NO_OPEN", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console child of a console app shares its window anyway; this keeps
        // it from ever making one of its own.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run {}: {e}", exe.display()))?;
    let mut stdout = child.stdout.take().ok_or("no output to read")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        text
    });
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(e) => return Err(format!("could not wait for setup: {e}")),
        }
        let why = match (cancel.load(Ordering::Relaxed), began.elapsed() > TIMEOUT) {
            (true, _) => "stopped",
            (_, true) => "stopped: it took more than 30 seconds",
            _ => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("`ssoxy setup` was {why}"));
    }
    parse(&reader.join().unwrap_or_default())
}

#[derive(Default)]
pub struct State {
    pub running: bool,
    /// Whether the check ran at least once.
    pub ran: bool,
    pub report: Option<Result<Report, String>>,
    pub scroll: usize,
    /// Stops the check that is running.
    cancel: Option<Arc<AtomicBool>>,
}

/// The tab was opened: the slow check runs the first time.
pub fn opened(app: &mut App) {
    if !app.health.ran {
        start(app);
    }
}

fn start(app: &mut App) {
    // `r` while it runs starts it again: the one that runs is killed.
    stop(app);
    app.health.ran = true;
    let Some(exe) = app.env.exe.clone() else {
        app.health.running = false;
        app.health.report = Some(Err("no ssoxy to run the check with".into()));
        return;
    };
    app.health.running = true;
    let cancel = Arc::new(AtomicBool::new(false));
    app.health.cancel = Some(cancel.clone());
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let answer = run_child(&exe, &cancel);
        if !cancel.load(Ordering::Relaxed) {
            let _ = tx.send(Msg::Health(answer));
        }
    });
}

/// Kills the check that is running, if one is: when `r` starts another, and when the dashboard
/// closes.
pub fn stop(app: &mut App) {
    if let Some(cancel) = app.health.cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// The slow check answered.
pub fn done(app: &mut App, r: Result<Report, String>) {
    app.health.running = false;
    app.health.cancel = None;
    app.health.report = Some(r);
    app.health.scroll = 0;
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        let len = app.health.report.as_ref().map_or(0, |r| match r {
            Ok(r) => r.report.lines().count(),
            Err(_) => 0,
        });
        app.health.scroll = nav.apply(app.health.scroll, len);
        return;
    }
    if k.code == KeyCode::Char('r') {
        app.reload();
        start(app);
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let checks = &app.snap.checks;
    let [top, bottom] = Layout::vertical([
        Constraint::Length((checks.len().min(10) + 2) as u16),
        Constraint::Min(4),
    ])
    .areas(area);
    let lines: Vec<Line> = checks
        .iter()
        .map(|c| {
            let (mark, style) = match c.status {
                Status::Ok => ("✓", t.ok()),
                Status::Info => ("·", t.faint()),
                Status::Warn => ("!", t.warn()),
                Status::Bad => ("✗", t.err()),
            };
            Line::from(vec![
                Span::styled(format!("{mark} "), style),
                Span::styled(format!("{:<15}", c.name), t.bold()),
                Span::raw(c.detail.clone()),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines).block(t.block(" Files ")), top);
    let title = " ssoxy setup: the extension and the sites it may read ";
    let body: Vec<Line> = match (&app.health.report, app.health.running) {
        (_, true) => vec![Line::styled("Running `ssoxy setup --json` …", t.accent())],
        (None, false) => vec![Line::styled("Not run yet. `r` runs it.", t.faint())],
        (Some(Err(e)), false) => vec![Line::styled(clean(e), t.err())],
        (Some(Ok(r)), false) => {
            let mut v = Vec::new();
            match r.missing.is_empty() {
                true => v.push(Line::styled("✓ Everything is in place.", t.ok())),
                false => {
                    v.push(Line::styled("Missing, in the order to fix it:", t.warn()));
                    v.extend(
                        r.missing
                            .iter()
                            .enumerate()
                            .map(|(i, m)| Line::raw(format!("  {}. {}", i + 1, clean(m)))),
                    );
                }
            }
            v.push(Line::raw(""));
            v.extend(
                r.report
                    .lines()
                    .skip(app.health.scroll)
                    .map(|l| Line::styled(clean(l), t.faint())),
            );
            v
        }
    };
    f.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .block(t.block(title)),
        bottom,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;

    #[test]
    fn the_envelope_of_a_check_that_found_something_missing_is_a_report() {
        let r = parse(r#"{"ok":false,"data":{"missing":["Install the extension in Brave."],"report":"Brave: no\n"},"warnings":[]}"#).unwrap();
        assert_eq!(r.missing, ["Install the extension in Brave."]);
        assert_eq!(r.report, "Brave: no\n");
        let e = parse(r#"{"ok":false,"error":{"code":"other","message":"no home directory"}}"#)
            .unwrap_err();
        assert_eq!(e, "no home directory");
        assert!(parse("not json").unwrap_err().contains("no JSON"));
    }

    #[test]
    fn the_quick_checks_say_what_the_files_hold() {
        let (_d, a) = app();
        let names: Vec<_> = a.snap.checks.iter().map(|c| (c.name, c.status)).collect();
        assert!(names.contains(&("Config file", Status::Ok)), "{names:?}");
        // `wiki` is not allowed.
        let sites = a.snap.checks.iter().find(|c| c.name == "Sites").unwrap();
        assert_eq!(sites.status, Status::Warn);
        assert!(sites.detail.contains("wiki"));
        assert!(
            a.snap
                .checks
                .iter()
                .any(|c| c.name == "Log" && c.detail.contains("8 line(s)"))
        );
    }

    #[test]
    fn a_config_that_does_not_parse_is_bad_news_and_an_empty_allow_list_points_at_setup() {
        let (_d, a) = app_with("{ \"allow\": [", "");
        let c = a
            .snap
            .checks
            .iter()
            .find(|c| c.name == "Config file")
            .unwrap();
        assert_eq!(c.status, Status::Bad);
        let (_d, a) = app_with("{}", "");
        let c = a
            .snap
            .checks
            .iter()
            .find(|c| c.name == "Allow list")
            .unwrap();
        assert_eq!(c.status, Status::Info);
        assert!(c.detail.contains("the check below says"), "{}", c.detail);
    }

    #[test]
    fn opening_the_tab_runs_the_check_once_and_the_answer_lands() {
        let (_d, mut a) = app();
        // The test env has no `ssoxy` to run: it says so, and does not start anything.
        a.key(press(KeyCode::Char('4')));
        assert!(a.health.ran && !a.health.running);
        assert!(matches!(a.health.report, Some(Err(_))));
        a.msg(Msg::Health(Ok(Report {
            missing: vec![],
            report: "all good".into(),
        })));
        assert!(matches!(&a.health.report, Some(Ok(r)) if r.missing.is_empty()));
    }
}
