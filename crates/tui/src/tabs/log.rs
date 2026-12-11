//! **Log**: the audit. Every line of `log.jsonl` (ADR 0042, 0044), newest first, with a filter by
//! word, by kind and by how it ended, a follow mode, and a detail pane with the line itself. The
//! line shown is the one the log holds, with anything that looks like a secret taken out again
//! ([`crate::data::scrub`]): the log is written without them, and the dashboard does not trust it.
use crate::data::Event;
use crate::fmt::{clock, stamp, took};
use crate::state::{App, Nav};
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, heads, plan, split, window};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ssoxy_core::log::Timestamp;

pub const KEYS: &[(&str, &str)] = &[
    ("Enter", "detail"),
    ("e", "errors only"),
    ("t", "type of line"),
    ("f", "follow/pause"),
    ("/", "filter"),
];

/// What identifies a line between two reads of the log: when it was and what it says, and which of
/// the lines that say the same at the same moment it is. Nothing of where it is in the files: a
/// rotation or a prune reads them again from the start and numbers the lines anew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineKey {
    at: Option<Timestamp>,
    text: String,
    nth: usize,
}

pub struct State {
    /// The cursor among the lines the filters let through, newest first.
    pub sel: usize,
    /// Stay on the newest line as new ones arrive. Off, the cursor stays on its line and the new
    /// ones collect above it: the log is paused.
    pub follow: bool,
    pub errors: bool,
    pub kind: Option<String>,
    pub filter: String,
    pub detail: bool,
    /// What the cursor is on, to find it again when lines are added above it.
    pub sel_key: Option<LineKey>,
    /// The newest line when the log was paused, to count the lines that came after it.
    pub mark: Option<LineKey>,
    /// How many lines came after `mark`: worked out when the lines or the filters change, not at
    /// every frame.
    pub new: usize,
}

impl Default for State {
    fn default() -> State {
        State {
            sel: 0,
            follow: true,
            errors: false,
            kind: None,
            filter: String::new(),
            detail: false,
            sel_key: None,
            mark: None,
            new: 0,
        }
    }
}

/// What a line says, apart from when.
fn content(e: &Event) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{:?}",
        e.kind, e.what, e.host, e.client, e.outcome, e.error, e.took_ms
    )
}

/// The key of line `i` of `list`.
fn key_of(list: &[&Event], i: usize) -> LineKey {
    let e = list[i];
    let text = content(e);
    let nth = list[..i]
        .iter()
        .rev()
        .take_while(|o| o.at == e.at)
        .filter(|o| content(o) == text)
        .count();
    LineKey {
        at: e.at,
        text,
        nth,
    }
}

/// Where the line `key` is in `list`: the very line, or the last of those that say the same at the
/// same moment when fewer are left.
fn find(list: &[&Event], key: &LineKey) -> Option<usize> {
    let same: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, e)| e.at == key.at && content(e) == key.text)
        .map(|(i, _)| i)
        .collect();
    same.get(key.nth).or(same.last()).copied()
}

/// The lines the filters let through, newest first.
pub fn shown(app: &App) -> Vec<&Event> {
    let s = &app.log;
    let words: Vec<String> = s
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    app.snap
        .events
        .iter()
        .filter(|e| !s.errors || e.is_problem())
        .filter(|e| s.kind.as_ref().is_none_or(|k| &e.kind == k))
        .filter(|e| words.iter().all(|w| e.hay.contains(w)))
        .map(|e| &**e)
        .collect()
}

/// The kinds of line the log has, for the `t` key.
fn kinds(app: &App) -> Vec<String> {
    let mut kinds: Vec<String> = app.snap.events.iter().map(|e| e.kind.clone()).collect();
    kinds.sort();
    kinds.dedup();
    kinds
}

/// Puts the cursor back where it was after the lines changed, and counts what arrived while the
/// log is paused.
pub fn resync(app: &mut App) {
    let list = shown(app);
    let sel = match (&app.log.sel_key, app.log.follow) {
        (_, true) | (None, _) => 0,
        (Some(key), false) => {
            find(&list, key).unwrap_or(app.log.sel.min(list.len().saturating_sub(1)))
        }
    };
    let key = (!list.is_empty()).then(|| key_of(&list, sel));
    let new = match (&app.log.mark, app.log.follow) {
        (Some(mark), false) => find(&list, mark).unwrap_or(0),
        _ => 0,
    };
    app.log.sel = sel;
    app.log.sel_key = key;
    app.log.new = new;
}

/// Pauses at the line the cursor is on; the newest is the one the new ones are counted from.
fn pause(app: &mut App) {
    if app.log.follow {
        let list = shown(app);
        let newest = (!list.is_empty()).then(|| key_of(&list, 0));
        app.log.follow = false;
        app.log.mark = newest;
        app.log.new = 0;
    }
}

/// Goes to the newest line and follows it.
pub fn follow(app: &mut App) {
    let list = shown(app);
    let key = (!list.is_empty()).then(|| key_of(&list, 0));
    app.log.follow = true;
    app.log.mark = None;
    app.log.new = 0;
    app.log.sel = 0;
    app.log.sel_key = key;
}

/// Puts the cursor on line `at`: a click on it.
pub fn select(app: &mut App, at: usize) {
    app.log.sel = at;
    moved(app);
}

fn moved(app: &mut App) {
    let list = shown(app);
    let sel = app.log.sel.min(list.len().saturating_sub(1));
    let key = (!list.is_empty()).then(|| key_of(&list, sel));
    app.log.sel = sel;
    app.log.sel_key = key;
    // On the newest line the log follows again; off it, it waits there.
    match sel {
        0 => follow(app),
        _ => pause(app),
    }
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.log.sel = nav.apply(app.log.sel, shown(app).len());
        return moved(app);
    }
    match k.code {
        KeyCode::Enter => app.log.detail = !app.log.detail,
        KeyCode::Esc => app.log.detail = false,
        KeyCode::Char('e') => {
            app.log.errors = !app.log.errors;
            follow(app);
        }
        // Follow the newest line, or stop where the cursor is while lines go on arriving.
        KeyCode::Char('f' | ' ') => match app.log.follow {
            true => pause(app),
            false => follow(app),
        },
        KeyCode::Char('t') => {
            let all = kinds(app);
            app.log.kind = match &app.log.kind {
                None => all.first().cloned(),
                Some(k) => all
                    .iter()
                    .position(|x| x == k)
                    .and_then(|i| all.get(i + 1))
                    .cloned(),
            };
            follow(app);
        }
        KeyCode::Char('r') => {
            app.reload();
            app.say("Read the log again", false);
        }
        _ => {}
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let s = &app.log;
    let list = shown(app);
    let mut title = format!(" Log: {} of {} lines", list.len(), app.snap.events.len());
    if app.snap.services.log_off {
        title.push_str(", the log is off");
    }
    if s.errors {
        title.push_str(", errors only");
    }
    if let Some(k) = &s.kind {
        title.push_str(&format!(", kind {k}"));
    }
    match (s.follow, s.new) {
        (true, _) => title.push_str(", following"),
        (false, 0) => title.push_str(", paused"),
        (false, n) => title.push_str(&format!(", paused, {n} new")),
    }
    if app.snap.unreadable > 0 {
        title.push_str(&format!(", {} unreadable", app.snap.unreadable));
    }
    if app.snap.log_cut > 0 {
        title.push_str(&format!(
            ", the oldest {} MiB of the file are not read",
            app.snap.log_cut.div_ceil(1024 * 1024)
        ));
    }
    title.push(' ');
    if list.is_empty() {
        let text = match (
            app.snap.events.is_empty(),
            s.errors || s.kind.is_some() || !s.filter.is_empty(),
        ) {
            (true, _) => "The log is empty: nothing has used ssoxy yet, or the log was deleted.",
            (false, _) => {
                "No line matches the filters. `/` changes the word, `e` and `t` the rest."
            }
        };
        return empty(f, area, &title, text, t);
    }
    let sel = s.sel.min(list.len() - 1);
    let (main, side) = match s.detail {
        true => match split(area) {
            (main, Some(side)) => (main, Some(side)),
            // No room beside the list: the line takes the whole area until Esc.
            (_, None) => (Rect::default(), Some(area)),
        },
        false => (area, None),
    };
    // The columns the screen has room for; the heads are a line of the list.
    let cols = [
        col("TIME", 8, 8, 5),
        col("KIND", 8, 4, 3),
        col("WHAT", 22, 6, 7),
        col("HOST", 28, 6, 6),
        col("RESULT", 30, 10, 9),
        col("TOOK", 6, 4, 2).right(),
    ];
    let plan = plan(&cols, usize::from(main.width.saturating_sub(2)));
    let height = usize::from(main.height.saturating_sub(3));
    let from = window(sel, list.len(), height);
    let mut lines = vec![heads(&cols, &plan, t)];
    let mut items = vec![None];
    for (i, e) in list.iter().enumerate().skip(from).take(height) {
        let result = match e.error.is_empty() {
            true => e.outcome.clone(),
            false => format!("{} ({})", e.outcome, e.error),
        };
        let time = e.at.map_or_else(|| "?".to_owned(), clock);
        let ms = e.took_ms.map(took).unwrap_or_default();
        let on = i == sel;
        let style = |own| if on { t.selected() } else { own };
        let texts = vec![
            (time, style(t.faint())),
            (e.kind.clone(), style(Style::new())),
            (e.what.clone(), style(Style::new())),
            (e.host.clone(), style(Style::new())),
            (result, style(t.outcome(&e.outcome))),
            (ms, style(t.faint())),
        ];
        let line = Line::from(cells(&cols, &plan, texts));
        lines.push(if on { line.style(t.selected()) } else { line });
        items.push(Some(i));
    }
    if main.width > 0 {
        crate::view::list(
            f,
            main,
            app,
            Listing {
                title,
                at: 0,
                lines,
                items,
                sel,
                total: list.len(),
            },
            t,
        );
    }
    if let Some(side) = side {
        let e = list[sel];
        let mut lines = vec![Line::styled(
            e.at.map_or_else(String::new, stamp) + " UTC",
            t.bold(),
        )];
        match e.text.is_empty() {
            true => lines.push(Line::styled(
                "Older than the newest lines: the detail is not kept.",
                t.faint(),
            )),
            false => lines.extend(e.text.lines().map(|l| Line::raw(l.to_owned()))),
        }
        f.render_widget(Paragraph::new(lines).block(t.block(" Line ")), side);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;

    fn log_tab() -> (tempfile::TempDir, App) {
        let (d, mut a) = app();
        a.key(press(KeyCode::Char('3')));
        (d, a)
    }

    #[test]
    fn lines_are_newest_first_and_the_cursor_follows_the_newest() {
        let (_d, a) = log_tab();
        let list = shown(&a);
        assert_eq!(list.len(), 8);
        assert_eq!(list[0].kind, "action");
        assert!(a.log.follow && a.log.sel == 0);
    }

    #[test]
    fn errors_only_and_kind_and_words_narrow_the_list() {
        let (_d, mut a) = log_tab();
        a.key(press(KeyCode::Char('e')));
        let bad = shown(&a);
        assert!(bad.iter().all(|e| e.is_problem()));
        assert_eq!(
            bad.len(),
            3,
            "{:?}",
            bad.iter()
                .map(|e| (&e.kind, &e.outcome))
                .collect::<Vec<_>>()
        );
        a.key(press(KeyCode::Char('e')));
        a.key(press(KeyCode::Char('t')));
        // The kinds sort: action, mcp, run, tool, web.
        assert_eq!(a.log.kind.as_deref(), Some("action"));
        assert_eq!(shown(&a).len(), 1);
        a.key(press(KeyCode::Char('t')));
        assert_eq!(a.log.kind.as_deref(), Some("mcp"));
        for _ in 0..4 {
            a.key(press(KeyCode::Char('t')));
        }
        assert_eq!(a.log.kind, None);
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "needs_user nope");
        assert_eq!(shown(&a).len(), 1);
    }

    #[test]
    fn moving_off_the_newest_stops_following_and_the_cursor_stays_on_its_line() {
        let (dir, mut a) = log_tab();
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Down));
        assert!(!a.log.follow && a.log.sel == 2);
        let before = key_of(&shown(&a), 2);
        // Two lines arrive: the cursor stays on the same line, two further down.
        let mut text = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        for at in ["12:00:01", "12:00:02"] {
            text.push_str(&format!(
                "{{\"event\":\"run\",\"at\":\"2026-12-10T{at}Z\",\"command\":\"run\",\"host\":\"new.example\",\"outcome\":\"done\"}}\n"
            ));
        }
        std::fs::write(dir.path().join("log.jsonl"), text).unwrap();
        a.reload();
        assert_eq!(a.log.sel, 4);
        assert_eq!(key_of(&shown(&a), 4), before);
        // `f` goes back to the newest and follows it.
        a.key(press(KeyCode::Char('f')));
        assert!(a.log.follow && a.log.sel == 0);
    }

    /// Appends `n` lines of `host` to the log, one second apart from second `from` of the minute after
    /// the fixture's last, and reads the files again.
    fn arrive(dir: &tempfile::TempDir, a: &mut App, host: &str, from: u32, n: u32) {
        let path = dir.path().join("log.jsonl");
        let mut text = std::fs::read_to_string(&path).unwrap();
        for i in 0..n {
            text.push_str(&format!(
                "{{\"event\":\"run\",\"at\":\"2026-12-10T12:01:{:02}Z\",\"command\":\"run\",\"host\":\"{host}\",\"outcome\":\"done\"}}\n",
                from + i
            ));
        }
        std::fs::write(&path, text).unwrap();
        a.reload();
    }

    fn title(a: &App) -> String {
        let screen = crate::view::screen(a, 120, 30, &crate::theme::Theme::new(true, true));
        screen
            .lines()
            .find(|l| l.contains("Log:"))
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_paused_log_stays_on_its_line_counts_what_arrived_and_follows_again_on_f_or_space() {
        let (dir, mut a) = log_tab();
        assert!(title(&a).contains("following"));
        // New lines show at the top while following, and the cursor stays on the newest.
        arrive(&dir, &mut a, "one.example", 0, 2);
        assert!(a.log.follow && a.log.sel == 0);
        assert_eq!(shown(&a)[0].host, "one.example");
        // `f` pauses on the line the cursor is on, which is the newest at that moment.
        a.key(press(KeyCode::Char('f')));
        assert!(
            !a.log.follow && title(&a).contains("paused"),
            "{}",
            title(&a)
        );
        assert!(!title(&a).contains(" new"), "{}", title(&a));
        let line = key_of(&shown(&a), a.log.sel);
        // Three lines arrive: the cursor is on the same line, three further down, and says so.
        arrive(&dir, &mut a, "two.example", 10, 3);
        assert_eq!(a.log.sel, 3);
        assert_eq!(key_of(&shown(&a), a.log.sel), line);
        assert!(title(&a).contains("paused, 3 new"), "{}", title(&a));
        // Lines the filter hides are not counted as new.
        a.log.filter = "one.example".into();
        resync(&mut a);
        assert!(!title(&a).contains(" new"), "{}", title(&a));
        a.log.filter.clear();
        resync(&mut a);
        // Moving on while paused keeps pausing; Space resumes: newest line, following.
        a.key(press(KeyCode::Down));
        assert!(!a.log.follow);
        a.key(press(KeyCode::Char(' ')));
        assert!(a.log.follow && a.log.sel == 0);
        assert_eq!(shown(&a)[0].host, "two.example");
        assert!(title(&a).contains("following"));
        // Going to the top with `g` follows too.
        a.key(press(KeyCode::Char('j')));
        assert!(!a.log.follow);
        a.key(press(KeyCode::Char('g')));
        assert!(a.log.follow);
    }

    #[test]
    fn a_paused_cursor_stays_on_its_line_when_the_files_are_read_again_from_the_start() {
        let (dir, mut a) = log_tab();
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Down));
        assert!(!a.log.follow);
        let (at, host) = {
            let e = shown(&a)[a.log.sel];
            (e.at, e.host.clone())
        };
        // The oldest line is pruned: the files are read again and every line is numbered anew.
        let path = dir.path().join("log.jsonl");
        let text = std::fs::read_to_string(&path).unwrap();
        let (_, rest) = text.split_once('\n').unwrap();
        std::fs::write(&path, rest).unwrap();
        a.reload();
        let e = shown(&a)[a.log.sel];
        assert_eq!((e.at, &e.host), (at, &host));
        // Lines of one moment that say the same keep their own places.
        let twin = r#"{"event":"run","at":"2026-12-10T12:00:30Z","command":"run","host":"twin.example","outcome":"done"}"#;
        std::fs::write(&path, format!("{rest}{twin}\n{twin}\n{twin}\n")).unwrap();
        a.reload();
        follow(&mut a);
        a.key(press(KeyCode::Char('j')));
        a.key(press(KeyCode::Char('j')));
        assert_eq!(a.log.sel, 2);
        let before = a.log.sel_key.clone();
        std::fs::write(
            &path,
            format!(
                "{}\n{twin}\n{twin}\n{twin}\n",
                rest.lines().skip(1).collect::<Vec<_>>().join("\n")
            ),
        )
        .unwrap();
        a.reload();
        assert_eq!(a.log.sel, 2);
        assert_eq!(a.log.sel_key, before);
    }

    #[test]
    fn the_detail_shows_the_line_without_what_looked_like_a_secret() {
        let (_d, mut a) = log_tab();
        a.key(press(KeyCode::Char('e')));
        // The newest problem is the failed fetch with the cookie-looking field.
        let e = shown(&a)[0];
        assert!(
            e.text.contains("\"cookie\": \"…\"") && !e.text.contains("hunter2"),
            "{}",
            e.text
        );
        a.key(press(KeyCode::Enter));
        assert!(a.log.detail);
        a.key(press(KeyCode::Esc));
        assert!(!a.log.detail);
    }
}
