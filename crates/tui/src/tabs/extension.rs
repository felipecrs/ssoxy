//! **Extension**: for each browser the ssoxy extension runs in, whether it is installed here, whether
//! ssoxy's native messaging host is registered for it (and where, and which other browser reads the
//! same file), whether the extension is connected and its version, and the hosts ssoxy may use a
//! session for. `i` registers the host and `u` removes it, by running `ssoxy setup --browser` and
//! `ssoxy uninstall --browser` in a hidden child after a `y`: the code of the commands, not a copy.
//! What the extension itself has been allowed per site lives in the extension; nothing hands it to
//! the binary, so this tab shows ssoxy's own `allow` list and the hosts it turned away.
use crate::data::Env;
use crate::fmt::clean;
use crate::state::{App, Confirm, Msg, Nav};
use crate::tabs::services::Ext;
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, plan, split, window};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use std::sync::Arc;

pub const KEYS: &[(&str, &str)] = &[
    ("i", "set up"),
    ("u", "uninstall"),
    ("/", "filter"),
    ("r", "reload"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// `your user` or `every user`.
    pub who: &'static str,
    pub path: String,
    pub program: Option<String>,
    pub program_exists: bool,
    pub shared_with: Vec<String>,
    pub note: Option<String>,
    /// Whose `setup` wrote it, when this browser only reads it too.
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserRow {
    /// `chrome`: what `--browser` takes.
    pub id: String,
    /// `Google Chrome`.
    pub name: String,
    pub present: bool,
    pub manifests: Vec<Manifest>,
    pub copy: Option<String>,
    /// The other browsers that would lose the host with `u`.
    pub stranded_by_uninstall: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Data {
    pub browsers: Vec<BrowserRow>,
}

pub fn load(env: &Env) -> Data {
    let browsers = (env.browsers)()
        .into_iter()
        .map(|b| BrowserRow {
            id: b.browser.kind().id().to_owned(),
            name: b.browser.kind().name().to_owned(),
            present: b.present,
            copy: b.copy.map(|c| clean(&c)),
            stranded_by_uninstall: b
                .stranded_by_uninstall
                .iter()
                .map(|s| s.kind().name().to_owned())
                .collect(),
            manifests: b
                .manifests
                .into_iter()
                .map(|m| Manifest {
                    who: if m.system { "every user" } else { "your user" },
                    path: clean(&m.path.display().to_string()),
                    program: m.program.map(|p| clean(&p.display().to_string())),
                    program_exists: m.program_exists,
                    shared_with: m
                        .shared_with
                        .iter()
                        .map(|s| s.kind().name().to_owned())
                        .collect(),
                    note: m.note.map(str::to_owned),
                    by: m.by.map(|b| b.kind().name().to_owned()),
                })
                .collect(),
        })
        .collect();
    Data { browsers }
}

#[derive(Default)]
pub struct State {
    pub sel: usize,
    pub filter: String,
    /// Stops the `setup` or `uninstall` that is running.
    job: Option<Arc<crate::child::Job>>,
    /// What is running, for the title.
    pub running: Option<String>,
}

/// The extension in `row`'s browser that is connected now, from what the hosts answered.
fn connected<'a>(ext: &'a [Ext], row: &BrowserRow) -> Option<&'a Ext> {
    ext.iter()
        .find(|e| e.browser.as_deref() == Some(row.name.as_str()))
}

/// Whose `setup` wrote the host `row`'s browser reads, when it has none of its own.
fn borrowed(row: &BrowserRow) -> Option<&str> {
    let own = row.manifests.iter().any(|m| m.by.is_none());
    row.manifests.first().filter(|_| !own)?.by.as_deref()
}

/// How far `row` is from working, in words.
fn verdict(ext: &[Ext], row: &BrowserRow) -> &'static str {
    let own = row.manifests.iter().any(|m| m.by.is_none());
    match (connected(ext, row), own, row.present) {
        (Some(e), _, _)
            if e.speaks && ssoxy_extension::protocol::update_to(e.version.as_deref()).is_some() =>
        {
            "connected, older than this ssoxy needs: update the extension"
        }
        (Some(e), _, _) if e.speaks => "ready",
        (Some(_), _, _) => "connected, speaks another protocol: update ssoxy or the extension",
        (None, true, _) => {
            "host registered; the extension is not connected (browser closed, or no extension)"
        }
        (None, false, true) if row.manifests.is_empty() => {
            "installed, host not registered: `i` sets it up"
        }
        (None, false, true) => {
            "installed, reads another browser's host; the extension is not connected (`i` sets it up)"
        }
        (None, false, false) => "not installed here",
    }
}

pub fn rows(app: &App) -> Vec<usize> {
    let words: Vec<String> = app
        .ext
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    app.snap
        .extension
        .browsers
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            let hay = format!("{} {}", b.id, b.name).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn resync(app: &mut App) {
    let len = rows(app).len();
    app.ext.sel = app.ext.sel.min(len.saturating_sub(1));
}

fn selected(app: &App) -> Option<&BrowserRow> {
    let all = rows(app);
    let at = *all.get(app.ext.sel.min(all.len().saturating_sub(1)))?;
    app.snap.extension.browsers.get(at)
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.ext.sel = nav.apply(app.ext.sel, rows(app).len());
        return;
    }
    match k.code {
        KeyCode::Char('r') => {
            app.reload();
            app.say("Read the files again", false);
        }
        KeyCode::Char(c @ ('i' | 'u')) => {
            let Some(b) = selected(app) else { return };
            let id = b.id.clone();
            // The browsers that read the manifest this one has: a change reaches them too.
            let mut also: Vec<String> = b
                .manifests
                .iter()
                .flat_map(|m| m.shared_with.iter().cloned())
                .collect();
            if c == 'u' {
                // Nothing of its own to remove: `uninstall` would say "Removed", and the row stay.
                if let Some(by) = borrowed(b) {
                    let why = format!("{} reads {by}'s setup: `u` on {by} removes it", b.name);
                    return app.say(why, true);
                }
                also.extend(b.stranded_by_uninstall.iter().cloned());
            }
            also.sort();
            also.dedup();
            if app.ext.running.is_some() {
                return app.say("Wait: another command is running", true);
            }
            app.confirm = Some(match c {
                'i' => Confirm::Setup { id, also },
                _ => Confirm::Uninstall { id, also },
            });
        }
        _ => {}
    }
}

/// `y` after `i` or `u`: runs the command in a hidden child.
pub fn confirmed(app: &mut App, command: &'static str, id: String) {
    let Some(exe) = app.env.exe.clone() else {
        return app.say("No ssoxy to run it with", true);
    };
    stop(app);
    let job = Arc::new(crate::child::Job::default());
    app.ext.job = Some(job.clone());
    app.ext.running = Some(format!("ssoxy {command} --browser {id}"));
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let args = [command, "--browser", id.as_str(), "--json"];
        let answer = crate::child::run(&exe, &args, &job).and_then(|out| parse(&out));
        if !job.stopped() {
            let _ = tx.send(Msg::Child(format!("{command} {id}"), answer));
        }
    });
}

/// The envelope of `setup --browser` or `uninstall --browser`: what it tells the person to do, or
/// why it failed.
pub fn parse(stdout: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(stdout).map_err(|e| format!("it answered no JSON: {e}"))?;
    if v["ok"].as_bool() == Some(true) || v["data"].is_object() && v["error"].is_null() {
        // `setup` answers what registering said under `registered`, and `uninstall` at the top.
        let data = &v["data"];
        let said = [
            &v["warnings"],
            &data["registered"]["messages"],
            &data["messages"],
            &data["missing"],
            &data["next"],
        ];
        let lines = said.into_iter().filter_map(Value::as_array).flatten();
        return Ok(lines
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"));
    }
    Err(v["error"]["message"]
        .as_str()
        .unwrap_or("it failed")
        .to_owned())
}

/// Kills the command that is running, if one is: when another starts, and when the dashboard closes.
pub fn stop(app: &mut App) {
    if let Some(job) = app.ext.job.take() {
        job.stop();
    }
}

/// The command ended.
pub fn done(app: &mut App, what: &str, result: Result<String, String>) {
    app.ext.running = None;
    app.ext.job = None;
    let (outcome, error, answer) = match result {
        Ok(messages) => ("done", false, messages),
        Err(e) => ("failed", true, e),
    };
    let said = format!("ssoxy {what}: {outcome}");
    app.say(said.clone(), error);
    // The next steps and the warnings are long and come last: they stay until a key closes them.
    if !answer.is_empty() {
        app.notice = Some((said, answer));
        app.help = true;
        app.help_scroll = 0;
    }
    app.reload();
    // `setup` looks at the files this changed.
    super::health::rerun(app);
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let all = rows(app);
    let title = match &app.ext.running {
        Some(c) => format!(" Extension: running `{c}` "),
        None => " Extension ".to_owned(),
    };
    if all.is_empty() {
        let text = match app.ext.filter.is_empty() {
            true => "No browser is known to run the ssoxy extension on this system.",
            false => "Nothing matches the filter.",
        };
        return empty(f, area, &title, text, t);
    }
    // The list is one line per browser; what is known of the one under the cursor goes below it,
    // or beside it on a wide screen.
    let (list, detail) = match area.width >= 140 {
        true => {
            let (l, d) = split(area);
            (l, d)
        }
        false => {
            let rows = (all.len() as u16 + 2).min(area.height);
            let [a, b] = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Length(rows),
                ratatui::layout::Constraint::Min(0),
            ])
            .areas(area);
            (a, (b.height >= 6).then_some(b))
        }
    };
    let sel = app.ext.sel.min(all.len() - 1);
    let ext = &app.snap.services.ext;
    let cols = [
        col("BROWSER", 10, 6, 9),
        col("INSTALLED", 14, 13, 5),
        col("HOST", 34, 16, 4),
        col("EXTENSION", 24, 13, 8),
    ];
    let plan = plan(&cols, usize::from(list.width.saturating_sub(2)));
    let height = usize::from(list.height.saturating_sub(2));
    let from = window(sel, all.len(), height);
    let mut lines: Vec<Line> = Vec::new();
    let mut items: Vec<Option<usize>> = Vec::new();
    for (n, i) in all.iter().enumerate().skip(from).take(height) {
        let b = &app.snap.extension.browsers[*i];
        let up = connected(ext, b);
        let version = match up {
            Some(e) => format!(
                "connected {}",
                e.version.as_deref().unwrap_or("(no version)")
            ),
            None => "not connected".to_owned(),
        };
        let host = match borrowed(b) {
            Some(by) => format!("registered by {by}'s setup"),
            None if b.manifests.is_empty() => "host not registered".to_owned(),
            None => format!(
                "host registered ({})",
                b.manifests
                    .iter()
                    .filter(|m| m.by.is_none())
                    .map(|m| m.who)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let on = n == sel;
        let style = |own| if on { t.selected() } else { own };
        let texts = vec![
            (b.id.to_string(), style(t.bold())),
            (
                if b.present {
                    "installed"
                } else {
                    "not installed"
                }
                .to_owned(),
                style(Style::new()),
            ),
            (host, style(Style::new())),
            (
                version,
                style(if up.is_some() { t.ok() } else { t.faint() }),
            ),
        ];
        let line = Line::from(cells(&cols, &plan, texts));
        lines.push(if on { line.style(t.selected()) } else { line });
        items.push(Some(n));
    }
    crate::view::list(
        f,
        list,
        app,
        Listing {
            title,
            lines,
            at: 0,
            items,
            sel,
            total: all.len(),
        },
        t,
    );
    if let Some(detail) = detail {
        let lines = detail_lines(app, t);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Detail ")),
            detail,
        );
    }
}

fn detail_lines<'a>(app: &'a App, t: &Theme) -> Vec<Line<'a>> {
    let Some(b) = selected(app) else {
        return Vec::new();
    };
    let mut lines = vec![
        Line::styled(b.name.clone(), t.bold()),
        Line::raw(verdict(&app.snap.services.ext, b)),
        Line::raw(match &b.copy {
            Some(c) => format!("Extension copy: {c}"),
            None => {
                "Extension copy: none seen (add it from the store, or `ssoxy setup --unpacked`)"
                    .to_owned()
            }
        }),
    ];
    for m in &b.manifests {
        lines.push(Line::raw(""));
        let by = m.by.as_ref().map(|b| format!(" by {b}'s setup"));
        lines.push(Line::styled(
            format!("Host registered for {}{}", m.who, by.unwrap_or_default()),
            t.accent(),
        ));
        lines.push(Line::raw(m.path.clone()));
        if let Some(p) = &m.program {
            lines.push(Line::styled(
                format!(
                    "starts {p}{}",
                    if m.program_exists { "" } else { " (not there)" }
                ),
                if m.program_exists { t.faint() } else { t.err() },
            ));
        }
        if !m.shared_with.is_empty() {
            lines.push(Line::raw(format!(
                "also read by {}",
                m.shared_with.join(", ")
            )));
        }
        if let Some(n) = &m.note {
            lines.push(Line::styled(n.clone(), t.faint()));
        }
    }
    let sites = &app.snap.sites;
    lines.push(Line::raw(""));
    lines.push(Line::styled("What ssoxy may use a session for", t.accent()));
    lines.push(Line::raw(format!(
        "{} hosts in `allow` (the Sites tab edits it)",
        sites.allow.len()
    )));
    for blocked in sites.blocked.iter().take(3) {
        lines.push(Line::styled(
            format!("turned away {}x: {}", blocked.count, blocked.host),
            t.warn(),
        ));
    }
    lines.push(Line::styled(
        "Which sites the extension itself allows is kept in the extension.",
        t.faint(),
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use crate::tabs::Tab;

    fn open() -> (tempfile::TempDir, App) {
        let (d, mut a) = app();
        a.tab = Tab::Extension;
        (d, a)
    }

    #[test]
    fn a_row_per_browser_with_where_the_host_is_and_what_shares_it() {
        let (_d, a) = open();
        let b = &a.snap.extension.browsers;
        assert_eq!(
            b.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            ["chrome", "edge", "brave", "chromium"]
        );
        let chrome = &b[0];
        assert!(chrome.present && chrome.manifests.len() == 1);
        assert_eq!(chrome.manifests[0].who, "your user");
        assert_eq!(chrome.manifests[0].shared_with, ["Brave"]);
        assert!(!b[1].present && b[1].manifests.is_empty());
    }

    #[test]
    fn the_verdict_follows_the_registration_and_the_connection() {
        let (_d, a) = open();
        let b = &a.snap.extension.browsers;
        let ext = [Ext {
            browser: Some(b[0].name.clone()),
            version: Some(ssoxy_extension::MIN_EXTENSION.into()),
            speaks: true,
        }];
        assert_eq!(verdict(&ext, &b[0]), "ready");
        let old = [Ext {
            version: Some("0.0.2".into()),
            ..ext[0].clone()
        }];
        assert!(verdict(&old, &b[0]).contains("older than this ssoxy needs"));
        assert!(verdict(&[], &b[0]).contains("not connected"));
        assert!(verdict(&[], &b[1]).contains("not installed"));
        assert!(verdict(&[], &b[3]).contains("`i` sets it up"));
    }

    /// Windows: a browser that reads another's registry key is shown as that, not as set up, and
    /// `u` on the writer names it.
    #[test]
    fn a_borrowed_host_is_shown_as_its_writer_s() {
        let (_d, mut a) = open();
        let browsers = &mut a.snap.extension.browsers;
        let theirs = Manifest {
            by: Some("Chrome".into()),
            shared_with: Vec::new(),
            ..browsers[0].manifests[0].clone()
        };
        browsers[1].manifests = vec![theirs.clone()];
        browsers[3].manifests = vec![theirs];
        browsers[0].stranded_by_uninstall = vec!["Chromium".into()];
        assert_eq!(verdict(&[], &browsers[1]), "not installed here");
        assert!(verdict(&[], &browsers[3]).contains("`i` sets it up"));
        let screen = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, false));
        assert!(screen.contains("registered by Chrome's setup"), "{screen}");
        a.key(press(KeyCode::Char('u')));
        assert_eq!(
            a.confirm,
            Some(Confirm::Uninstall {
                id: "chrome".into(),
                also: vec!["Brave".into(), "Chromium".into()]
            })
        );
        a.key(press(KeyCode::Char('n')));
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Char('u')));
        assert!(a.confirm.is_none());
        let said = &a.toast().unwrap().text;
        assert!(said.contains("`u` on Chrome removes it"), "{said}");
    }

    #[test]
    fn i_and_u_ask_first_and_a_no_does_nothing() {
        let (_d, mut a) = open();
        a.key(press(KeyCode::Char('i')));
        assert_eq!(
            a.confirm,
            Some(Confirm::Setup {
                id: "chrome".into(),
                also: vec!["Brave".into()]
            })
        );
        // The question says what the command writes, where, and who else reads it, whole at 60x12.
        let q = a.confirm.as_ref().unwrap().question();
        assert!(
            q.contains("ssoxy setup --browser chrome")
                && q.contains("outside ssoxy's folders")
                && q.contains("Brave use the same file"),
            "{q}"
        );
        let screen = crate::view::screen(&a, 60, 12, &crate::theme::Theme::new(true, false));
        assert!(
            screen.contains("Brave use the same") && screen.contains("Confirm"),
            "{screen}"
        );
        a.key(press(KeyCode::Char('n')));
        assert!(a.confirm.is_none() && a.ext.running.is_none());
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Char('u')));
        assert_eq!(
            a.confirm,
            Some(Confirm::Uninstall {
                id: "edge".into(),
                also: vec![]
            })
        );
        // With no ssoxy to run (as in every test), a yes only says so: nothing is started.
        a.key(press(KeyCode::Char('y')));
        assert!(a.toast().unwrap().error && a.ext.running.is_none());
    }

    #[test]
    fn the_answer_of_setup_is_read_from_its_envelope() {
        let ok = r#"{"ok":true,"data":{"browser":"brave","messages":["Reload the extension.","Done."]},"warnings":[]}"#;
        assert_eq!(parse(ok).unwrap(), "Reload the extension.\nDone.");
        let bad =
            r#"{"ok":false,"error":{"code":"usage","message":"no such browser"},"warnings":[]}"#;
        assert_eq!(parse(bad).unwrap_err(), "no such browser");
        assert!(parse("not json").is_err());
    }

    #[test]
    fn a_finished_command_says_what_it_did_and_reads_the_files_again() {
        let (_d, mut a) = open();
        a.ext.running = Some("ssoxy setup --browser chrome".into());
        done(&mut a, "setup chrome", Ok("Reload it.".into()));
        assert!(a.ext.running.is_none());
        let t = a.toast().unwrap();
        assert!(
            !t.error && t.text == "ssoxy setup chrome: done",
            "{}",
            t.text
        );
        assert_eq!(a.notice.as_ref().unwrap().1, "Reload it.");
        done(&mut a, "setup chrome", Err("no".into()));
        assert!(a.toast().unwrap().error);
    }

    /// The answers as the commands give them, from the golden files their tests keep equal to
    /// what they answer: a change of shape fails here.
    fn golden(name: &str) -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ssoxy/tests/golden");
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn what_setup_and_uninstall_say_is_read_from_the_answers_they_give() {
        for (name, says) in [
            (
                "setup_browser.json",
                "Load the extension: chrome://extensions, Load unpacked.\n\
                 Try a site you allowed: `ssoxy run https://<host> -- <command>`.",
            ),
            // The one golden file with something `missing`; `setup --browser` answers the same.
            ("setup.json", "Allow the site in the extension's popup."),
            (
                "uninstall.json",
                "Remove the extension in chrome://extensions.",
            ),
        ] {
            assert_eq!(parse(&golden(name)).as_deref(), Ok(says), "{name}");
        }
    }

    /// `setup` says what is left to do at the end of a long answer, which the footer can't hold.
    #[test]
    fn what_setup_says_stays_on_screen_whole_until_a_key_closes_it() {
        let (_d, mut a) = open();
        let mut answer: Value = serde_json::from_str(&golden("setup_browser.json")).unwrap();
        answer["warnings"] = serde_json::json!(["Registered from a packaged app."]);
        answer["data"]["registered"]["messages"][0] =
            "Registered the ssoxy native messaging host. "
                .repeat(10)
                .into();
        done(&mut a, "setup chrome", parse(&answer.to_string()));
        a.toast = None; // what its few seconds do
        let theme = crate::theme::Theme::new(true, false);
        let screen = crate::view::screen(&a, 80, 30, &theme);
        assert!(
            screen.contains("Registered from a packaged app."),
            "{screen}"
        );
        assert!(screen.contains("Try a site you allowed"), "{screen}");
        a.key(press(KeyCode::Esc));
        let screen = crate::view::screen(&a, 80, 30, &theme);
        assert!(!screen.contains("Try a site you allowed"), "{screen}");
    }

    /// `setup` is what the Health tab's report is about: after a registration it runs again, if it
    /// ran before, and not if the person never opened the tab.
    #[test]
    fn a_registration_makes_the_health_report_run_again_if_it_ran() {
        let (_d, mut a) = open();
        done(&mut a, "setup chrome", Ok(String::new()));
        assert!(!a.health.ran && a.health.report.is_none());
        a.health.ran = true;
        done(&mut a, "setup chrome", Ok(String::new()));
        // No ssoxy to run it with in a test: it says so, which is that it tried.
        assert!(matches!(a.health.report, Some(Err(_))));
    }
}
