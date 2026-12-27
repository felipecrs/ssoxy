//! **Actions**: what ssoxy can do for you on a site (`ssoxy web actions`), from the catalog: each
//! action's title, what it changes on your account, its params, the origins it may act on, its daily
//! limit and its last runs in the log. Nothing is run from here. An action clicks on a real site and
//! has its own confirmation (ADR 0019), so the tab shows the exact command to run in a shell, where
//! the confirmation is asked, and changes nothing.
use crate::data::Event;
use crate::fmt::{ago, clean};
use crate::state::{App, Nav};
use crate::tabs::catalog::{ActionRow, EntryRow};
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, plan, split, window};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use ssoxy_core::log::Timestamp;
use std::sync::Arc;

pub const KEYS: &[(&str, &str)] = &[("/", "filter"), ("r", "reload")];

#[derive(Default)]
pub struct State {
    pub sel: usize,
    pub filter: String,
}

/// One action of one entry.
pub struct Row<'a> {
    pub entry: &'a EntryRow,
    pub action: &'a ActionRow,
}

pub fn all(app: &App) -> Vec<Row<'_>> {
    app.snap
        .catalog
        .entries
        .list
        .iter()
        .flat_map(|entry| {
            entry
                .actions
                .iter()
                .map(move |action| Row { entry, action })
        })
        .collect()
}

pub fn rows(app: &App) -> Vec<Row<'_>> {
    let words: Vec<String> = app
        .actions
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    all(app)
        .into_iter()
        .filter(|r| {
            let hay = format!(
                "{} {} {} {}",
                r.entry.id, r.entry.name, r.action.id, r.action.title
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

pub fn resync(app: &mut App) {
    let len = rows(app).len();
    app.actions.sel = app.actions.sel.min(len.saturating_sub(1));
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.actions.sel = nav.apply(app.actions.sel, rows(app).len());
        return;
    }
    if k.code == KeyCode::Char('r') {
        app.reload();
        app.say("Read the files again", false);
    }
}

/// The command that runs `row` in a shell, with a placeholder for each param it takes. The shell is
/// where ssoxy asks for the confirmation.
pub fn command(row: &Row<'_>) -> String {
    command_for(row, cfg!(windows))
}

fn command_for(row: &Row<'_>, windows: bool) -> String {
    let q = |s: &str| quote(s, windows);
    let mut c = format!(
        "ssoxy web actions run {} {}",
        q(&row.entry.id),
        q(&row.action.id)
    );
    for (name, _) in &row.action.params {
        c.push_str(&format!(" --param {}", q(&format!("{name}=<VALUE>"))));
    }
    c
}

/// `text` as one argument of a shell, so that what a catalog file holds in an id or a param name
/// (which may be a file the person did not write) is never more than that argument: single quotes
/// in PowerShell on Windows and in a POSIX shell elsewhere, around anything but plain characters.
/// Control characters are escaped first, as everywhere on the screen.
fn quote(text: &str, windows: bool) -> String {
    let text = clean(text);
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+,".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text;
    }
    let mut out = String::from("'");
    for c in text.chars() {
        match (windows, c) {
            // PowerShell also reads the curly single quotes as quotes; a doubled one is a literal.
            (true, '\'' | '\u{2018}'..='\u{201b}') => out.extend([c, c]),
            (false, '\'') => out.push_str(r"'\''"),
            (_, c) => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The command that lists what `row` could be done to now. It loads the site's page.
pub fn list_command(row: &Row<'_>) -> String {
    let q = |s: &str| quote(s, cfg!(windows));
    format!(
        "ssoxy web actions list {} {}",
        q(&row.entry.id),
        q(&row.action.id)
    )
}

/// The newest `n` lines of the log about `row`'s action: `done`, `failed`, `needs_user` and the like.
fn runs<'a>(events: &'a [Arc<Event>], row: &Row<'_>, n: usize) -> Vec<&'a Event> {
    let what = format!("{} {}", row.entry.id, row.action.id);
    events
        .iter()
        .filter(|e| e.kind == "action" && e.what == what && e.outcome != "acting")
        .take(n)
        .map(|e| &**e)
        .collect()
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let rows = rows(app);
    if let Some(e) = &app.snap.catalog.entries.error {
        return empty(
            f,
            area,
            " Actions ",
            &format!("The catalog could not be read: {e}"),
            t,
        );
    }
    if rows.is_empty() {
        let text = match app.actions.filter.is_empty() {
            true => "No catalog entry has actions.",
            false => "Nothing matches the filter.",
        };
        return empty(f, area, " Actions ", text, t);
    }
    let (list, detail) = split(area);
    let sel = app.actions.sel.min(rows.len() - 1);
    let now = app.snap.at.unwrap_or(Timestamp::UNIX_EPOCH);
    let cols = [
        col("ENTRY", 12, 6, 8),
        col("ACTION", 24, 10, 9),
        col("LAST", 24, 10, 7),
    ];
    let plan = plan(&cols, usize::from(list.width.saturating_sub(2)));
    let height = usize::from(list.height.saturating_sub(2));
    let from = window(sel, rows.len(), height);
    let mut lines: Vec<Line> = Vec::new();
    let mut items: Vec<Option<usize>> = Vec::new();
    // Only the rows on the screen look their last run up in the log.
    for (n, r) in rows.iter().enumerate().skip(from).take(height) {
        let last = runs(&app.snap.events, r, 1);
        let (last, last_style) = match last.first() {
            Some(e) => (
                format!(
                    "{} {} ago",
                    e.outcome,
                    e.at.map_or(String::new(), |at| ago(now, at))
                ),
                t.outcome(&e.outcome),
            ),
            None => ("never run".to_owned(), t.faint()),
        };
        let on = n == sel;
        let style = |own| if on { t.selected() } else { own };
        let texts = vec![
            (r.entry.id.clone(), style(Style::new())),
            (r.action.id.clone(), style(Style::new())),
            (last, style(last_style)),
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
            title: format!(" Actions: {} ", rows.len()),
            lines,
            at: 0,
            items,
            sel,
            total: rows.len(),
        },
        t,
    );
    if let Some(detail) = detail {
        let lines = detail_lines(app, &rows[sel], now, t);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Detail ")),
            detail,
        );
    }
}

fn detail_lines<'a>(app: &'a App, r: &Row<'_>, now: Timestamp, t: &Theme) -> Vec<Line<'a>> {
    let mut lines = vec![
        Line::styled(r.action.title.clone(), t.bold()),
        Line::raw(format!("On {} ({})", r.entry.name, r.entry.id)),
        Line::raw(""),
        Line::styled("What it changes", t.accent()),
        Line::raw(r.action.effect.clone()),
        Line::raw(""),
        Line::raw(format!("Acts only on {}", r.action.origins.join(", "))),
    ];
    if let Some(n) = r.action.per_day {
        lines.push(Line::raw(format!("At most {n} a day")));
    }
    if !r.action.params.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Params", t.accent()));
        for (name, title) in &r.action.params {
            lines.push(Line::raw(format!("  {name}: {title}")));
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "To run it, in a shell (ssoxy asks you there)",
        t.accent(),
    ));
    lines.push(Line::raw(command(r)));
    if r.action.lists {
        lines.push(Line::styled(
            "To see what it would act on (loads the page):",
            t.faint(),
        ));
        lines.push(Line::raw(list_command(r)));
    }
    lines.push(Line::raw(""));
    let history = runs(&app.snap.events, r, 5);
    match history.is_empty() {
        true => lines.push(Line::styled(
            "Never run, as far as the log says.",
            t.faint(),
        )),
        false => {
            lines.push(Line::styled("Last runs", t.accent()));
            for e in history {
                let error = if e.error.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", clean(&e.error))
                };
                lines.push(Line::styled(
                    format!(
                        "{} ago: {}{error}",
                        e.at.map_or(String::new(), |at| ago(now, at)),
                        e.outcome
                    ),
                    t.outcome(&e.outcome),
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use crate::tabs::Tab;

    fn open() -> (tempfile::TempDir, App) {
        let (d, mut a) = app();
        a.tab = Tab::Actions;
        (d, a)
    }

    /// An id or a param name comes from a catalog file, possibly one the person did not write: in
    /// the command to copy it is one quoted argument whatever it holds, for either shell.
    #[test]
    fn a_hostile_id_or_param_is_one_quoted_argument() {
        let entry = |id: &str| EntryRow {
            id: id.to_owned(),
            name: String::new(),
            kind: String::new(),
            host: None,
            session: Vec::new(),
            source: None,
            replaces_built_in: false,
            sign_in: false,
            actions: Vec::new(),
            tools: false,
        };
        let action = |id: &str, param: &str| ActionRow {
            id: id.to_owned(),
            title: String::new(),
            effect: String::new(),
            params: vec![(param.to_owned(), String::new())],
            origins: Vec::new(),
            per_day: None,
            lists: false,
        };
        let (e, a) = (entry("x; rm -rf ~ #"), action("$(calc)", "a b`c'd"));
        let row = Row {
            entry: &e,
            action: &a,
        };
        assert_eq!(
            command_for(&row, false),
            r#"ssoxy web actions run 'x; rm -rf ~ #' '$(calc)' --param 'a b`c'\''d=<VALUE>'"#
        );
        assert_eq!(
            command_for(&row, true),
            r#"ssoxy web actions run 'x; rm -rf ~ #' '$(calc)' --param 'a b`c''d=<VALUE>'"#
        );
        // PowerShell reads curly single quotes as quotes; a control character is escaped, not run.
        assert_eq!(quote("a\u{2019}; calc", true), "'a\u{2019}\u{2019}; calc'");
        assert!(!quote("a\u{1b}[31m\nb", false).contains(['\u{1b}', '\n']));
        // Plain ids stay plain, so the usual case reads as a command.
        let (e, a) = (entry("meliuz"), action("activate_cashback", "n"));
        let row = Row {
            entry: &e,
            action: &a,
        };
        assert_eq!(
            command_for(&row, false),
            "ssoxy web actions run meliuz activate_cashback --param 'n=<VALUE>'"
        );
    }

    #[test]
    fn every_action_of_the_catalog_is_a_row_with_the_command_to_run_it() {
        let (_d, a) = open();
        let rows = rows(&a);
        assert!(rows.len() >= 2, "{}", rows.len());
        let meliuz = rows.iter().find(|r| r.entry.id == "meliuz").unwrap();
        assert!(
            command(meliuz).starts_with("ssoxy web actions run meliuz "),
            "{}",
            command(meliuz)
        );
        assert!(!meliuz.action.effect.is_empty() && !meliuz.action.origins.is_empty());
        // A param is a placeholder in the command, never a value.
        if let Some(r) = rows.iter().find(|r| !r.action.params.is_empty()) {
            assert!(command(r).contains("--param "), "{}", command(r));
        }
    }

    #[test]
    fn the_last_runs_come_from_the_log() {
        let (_d, a) = open();
        let rows = rows(&a);
        let meliuz = rows
            .iter()
            .find(|r| r.entry.id == "meliuz" && r.action.id == "activate_cashback")
            .unwrap();
        let history = runs(&a.snap.events, meliuz, 5);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].outcome, "done");
    }

    #[test]
    fn no_key_runs_anything_and_none_changes_a_file() {
        let (_d, mut a) = open();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        for c in ['x', 'a', 'y', 'm', 'b', 'i', 'u', 'd'] {
            a.key(press(KeyCode::Char(c)));
        }
        a.key(press(KeyCode::Enter));
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        assert!(a.confirm.is_none() && a.input.is_none());
    }
}
