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
pub fn quick(
    env: &Env,
    sites: &sites::Data,
    events: &[Arc<Event>],
    unreadable: usize,
) -> Vec<Check> {
    let mut out = Vec::new();
    match (&sites.error, sites.found) {
        // The error names the file already.
        (Some(e), _) => out.push(check(Status::Bad, "Config file", e.clone())),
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
        BrowserKind::BraveOrigin,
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
    /// The envelope's `warnings`, such as a packaged app's: said even when nothing is missing.
    pub warnings: Vec<String>,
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
            warnings: strings(&v["warnings"]),
            missing: strings(&d["missing"]),
            report: d["report"].as_str().unwrap_or_default().to_owned(),
        }),
        _ => Err(v["error"]["message"]
            .as_str()
            .unwrap_or("setup failed")
            .to_owned()),
    }
}

/// Runs `exe setup --json` and reads its answer.
fn run_child(exe: &std::path::Path, job: &crate::child::Job) -> Result<Report, String> {
    parse(&crate::child::run(exe, &["setup", "--json"], job)?)
}

#[derive(Default)]
pub struct State {
    pub running: bool,
    /// Whether the check ran at least once.
    pub ran: bool,
    pub report: Option<Result<Report, String>>,
    pub scroll: usize,
    pub filter: String,
    /// Stops the check that is running.
    job: Option<Arc<crate::child::Job>>,
}

/// The tab was opened: the slow check runs the first time.
pub fn opened(app: &mut App) {
    if !app.health.ran {
        start(app);
    }
}

/// What the check said is stale after a change the check looks at: it runs again, if it ran before.
pub fn rerun(app: &mut App) {
    if app.health.ran {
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
    let job = Arc::new(crate::child::Job::default());
    app.health.job = Some(job.clone());
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let answer = run_child(&exe, &job);
        if !job.stopped() {
            let _ = tx.send(Msg::Health(answer));
        }
    });
}

/// Kills the check that is running, if one is: when `r` starts another, and when the dashboard
/// closes.
pub fn stop(app: &mut App) {
    if let Some(job) = app.health.job.take() {
        job.stop();
    }
}

/// The slow check answered.
pub fn done(app: &mut App, r: Result<Report, String>) {
    app.health.running = false;
    app.health.job = None;
    app.health.report = Some(r);
    app.health.scroll = 0;
}

/// The words the filter wants in a line, in lowercase.
fn words(app: &App) -> Vec<String> {
    app.health
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn passes(words: &[String], text: &str) -> bool {
    let text = text.to_lowercase();
    words.iter().all(|w| text.contains(w))
}

/// The quick checks the filter lets through.
pub fn checks(app: &App) -> Vec<&Check> {
    let words = words(app);
    app.snap
        .checks
        .iter()
        .filter(|c| passes(&words, &format!("{} {}", c.name, c.detail)))
        .collect()
}

/// Of what `ssoxy setup` answered, what the filter lets through: its warnings, what it says is
/// missing, and the lines of its report.
fn report_lines(app: &App) -> [Vec<&str>; 3] {
    let words = words(app);
    let pass = |l: &&str| passes(&words, l);
    match &app.health.report {
        Some(Ok(r)) => [
            r.warnings.iter().map(String::as_str).filter(pass).collect(),
            r.missing.iter().map(String::as_str).filter(pass).collect(),
            r.report.lines().filter(pass).collect(),
        ],
        _ => Default::default(),
    }
}

/// How many lines of the checks and the report the filter lets through, and how many there are.
pub fn counts(app: &App) -> (usize, usize) {
    let shown: usize = report_lines(app).iter().map(Vec::len).sum();
    let all = match &app.health.report {
        Some(Ok(r)) => r.warnings.len() + r.missing.len() + r.report.lines().count(),
        _ => 0,
    };
    (checks(app).len() + shown, app.snap.checks.len() + all)
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        let [_, _, report] = report_lines(app);
        let len = report.len();
        app.health.scroll = nav.apply(app.health.scroll, len);
        return;
    }
    if k.code == KeyCode::Char('r') {
        app.reload();
        start(app);
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let checks = checks(app);
    // Where there is room the checks have their own lines, up to ten; where not, half of what is.
    let inner = usize::from(area.height.saturating_sub(4));
    let rows = match area.height >= 24 {
        true => checks.len().min(10),
        false => checks.len().min(inner.div_ceil(2)),
    };
    let [top, bottom] = Layout::vertical([
        Constraint::Length(rows.max(1) as u16 + 2),
        Constraint::Min(3),
    ])
    .areas(area);
    let width = usize::from(top.width.saturating_sub(4));
    let mut lines: Vec<Line> = checks
        .iter()
        .take(rows)
        .map(|c| {
            let (mark, style) = match c.status {
                Status::Ok => ("✓", t.ok()),
                Status::Info => ("·", t.faint()),
                Status::Warn => ("!", t.warn()),
                Status::Bad => ("✗", t.err()),
            };
            // The name takes less of a narrow screen, so that what the check found shows.
            let name_w = 15.min(width / 3);
            Line::from(vec![
                Span::styled(format!("{mark} "), style),
                Span::styled(format!("{:<name_w$} ", clip(c.name, name_w)), t.bold()),
                Span::raw(clip(&c.detail, width.saturating_sub(name_w + 3))),
            ])
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::styled("No check matches the filter.", t.faint()));
    }
    let hidden = checks.len().saturating_sub(rows);
    let files = match hidden {
        0 => " Files ".to_owned(),
        n => format!(" Files: {n} more not shown "),
    };
    f.render_widget(Paragraph::new(lines).block(t.block(files)), top);
    let title = " ssoxy setup: the extension and the sites it may read ";
    let [warnings, missing, report] = report_lines(app);
    let body: Vec<Line> = match (&app.health.report, app.health.running) {
        (_, true) => vec![Line::styled("Running `ssoxy setup --json` …", t.accent())],
        (None, false) => vec![Line::styled("Not run yet. `r` runs it.", t.faint())],
        (Some(Err(e)), false) => vec![Line::styled(clean(e), t.err())],
        (Some(Ok(r)), false) => {
            let mut v: Vec<Line> = warnings
                .iter()
                .map(|w| Line::styled(format!("! {}", clean(w)), t.warn()))
                .collect();
            match (r.missing.is_empty(), missing.is_empty()) {
                (true, _) => v.push(Line::styled("✓ Everything is in place.", t.ok())),
                (false, true) => {}
                (false, false) => {
                    v.push(Line::styled("Missing, in the order to fix it:", t.warn()));
                    v.extend(
                        missing
                            .iter()
                            .enumerate()
                            .map(|(i, m)| Line::raw(format!("  {}. {}", i + 1, clean(m)))),
                    );
                }
            }
            v.push(Line::raw(""));
            v.extend(
                report
                    .iter()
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

    /// Such as `setup`'s warning inside a packaged app, which reads that app's own copies.
    #[test]
    fn the_warnings_of_the_check_are_shown() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('4')));
        a.msg(Msg::Health(parse(
            r#"{"ok":true,"data":{"missing":[],"report":"Brave: yes\n"},"warnings":["ssoxy is running inside a packaged app."]}"#,
        )));
        let shown = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true));
        assert!(shown.contains("inside a packaged app"), "{shown}");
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
            warnings: vec![],
            missing: vec![],
            report: "all good".into(),
        })));
        assert!(matches!(&a.health.report, Some(Ok(r)) if r.missing.is_empty()));
    }
}
