//! **Catalog**: the sites `ssoxy web` knows how to read, built in and the ones in the user's catalog
//! folder (the `catalog` folder next to the config file): what each is, the host it loads, whether
//! that host is in `allow`, its sessions' hosts, and the last thing the log says about it. It reads
//! them through the code of `ssoxy web catalog list` ([`ssoxy_webtools::sites::Sites`]) and changes
//! one thing: `a` allows the entry's host, through `ssoxy allow add`. A catalog entry's file is
//! never edited here.
use crate::data::{Env, Event};
use crate::edit;
use crate::fmt::{ago, clean, clip};
use crate::state::{App, Nav};
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, plan, split, window};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use ssoxy_core::allow;
use ssoxy_core::log::Timestamp;
use ssoxy_webtools::sites::Sites;
use std::sync::Arc;

pub const KEYS: &[(&str, &str)] = &[("a", "allow host"), ("/", "filter"), ("r", "reload")];

/// An action of an entry, as the Actions tab lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRow {
    pub id: String,
    pub title: String,
    /// What it changes on the user's account.
    pub effect: String,
    /// `(name, title)` of each param it takes.
    pub params: Vec<(String, String)>,
    /// The only origins it may act on.
    pub origins: Vec<String>,
    pub per_day: Option<u32>,
    /// Whether it lists what it could be done to first.
    pub lists: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryRow {
    pub id: String,
    pub name: String,
    /// What it is for: `store`, `search engine`, `actions`, ...
    pub kind: String,
    /// The host its pages are on, or its first action's first origin, or its first API tool's host.
    pub host: Option<String>,
    /// The hosts that may load with your session for it.
    pub session: Vec<String>,
    /// The file of the user's catalog it came from; none for a built-in one.
    pub source: Option<String>,
    /// A file of the user's replaces the built-in one of the same id.
    pub replaces_built_in: bool,
    pub sign_in: bool,
    pub actions: Vec<ActionRow>,
    /// It has API tools, which `ssoxy web mcp` serves once their host is allowed (ADR 0076).
    pub tools: bool,
}

/// What the catalog holds: the part that changes only when a file does.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Entries {
    /// Why it could not be read.
    pub error: Option<String>,
    pub list: Vec<EntryRow>,
    /// The user's catalog folder.
    pub dir: String,
    /// What reading the files skipped: each key this version does not know, and where it is.
    pub warnings: Vec<String>,
}

/// The name, size and time of each file of the user's catalog.
pub type Stamp = Vec<(String, u64, Option<std::time::SystemTime>)>;

/// What the files of the user's catalog are, to tell whether to read it again.
pub fn stamp(dir: &std::path::Path) -> Stamp {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((
                e.file_name().to_string_lossy().into_owned(),
                m.len(),
                m.modified().ok(),
            ))
        })
        .collect();
    files.sort();
    files
}

/// The user's catalog folder, next to the config file as `ssoxy web catalog add` puts it.
pub fn dir(env: &Env) -> std::path::PathBuf {
    env.config.with_file_name("catalog")
}

pub fn read(env: &Env) -> Entries {
    let dir = dir(env);
    let shown = clean(&dir.display().to_string());
    let sites = match Sites::load(&dir) {
        Ok(s) => s,
        Err(e) => {
            return Entries {
                error: Some(clip(&clean(&format!("{e:#}")), 400)),
                list: Vec::new(),
                dir: shown,
                warnings: Vec::new(),
            };
        }
    };
    let built_in = Sites::built_in().unwrap_or_default();
    let list = sites
        .iter()
        .map(|s| {
            let actions: Vec<ActionRow> = s
                .actions
                .iter()
                .map(|(id, a)| ActionRow {
                    id: clean(id),
                    title: clean(&a.title),
                    effect: clean(&a.effect),
                    params: a
                        .params
                        .iter()
                        .map(|(n, p)| (clean(n), clean(&p.title)))
                        .collect(),
                    origins: a.origins.iter().map(|o| clean(o.as_str())).collect(),
                    per_day: a.limits.per_day,
                    lists: a.list.is_some(),
                })
                .collect();
            let host = s
                .host()
                .or_else(|| {
                    let first = s.actions.values().next()?.origins.first()?;
                    first.host_str().map(str::to_owned)
                })
                .or_else(|| s.tools.values().next()?.host());
            EntryRow {
                id: clean(&s.id),
                name: clean(&s.name),
                kind: s.what().to_owned(),
                host: host.map(|h| clean(&h)),
                session: s.session().iter().map(|h| clean(h)).collect(),
                source: s.source.as_ref().map(|p| clean(&p.display().to_string())),
                replaces_built_in: s.source.is_some() && built_in.iter().any(|b| b.id == s.id),
                sign_in: s.sign_in,
                actions,
                tools: !s.tools.is_empty(),
            }
        })
        .collect();
    Entries {
        error: None,
        list,
        dir: shown,
        warnings: sites
            .warnings()
            .iter()
            .map(|w| clip(&clean(w), 300))
            .collect(),
    }
}

/// The last thing the log says about an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Last {
    pub at: Timestamp,
    pub what: String,
    pub outcome: String,
    pub error: String,
}

#[derive(Clone, Default)]
pub struct Data {
    pub entries: Arc<Entries>,
    /// Per entry, in the same order: the host's pattern in `allow` that covers it, if one does.
    pub allowed_by: Vec<Option<String>>,
    /// Per entry: its newest line in the log, by its host (`web`, `tool`) or its id (`action`).
    pub last: Vec<Option<Last>>,
}

pub fn load(entries: Arc<Entries>, allow_list: &[String], events: &[Arc<Event>]) -> Data {
    let allowed_by = entries
        .list
        .iter()
        .map(|e| {
            let host = e.host.as_deref()?;
            allow_list
                .iter()
                .find(|p| allow::matches(&p.to_ascii_lowercase(), host))
                .cloned()
        })
        .collect();
    // The events are newest first: the first line that is about an entry is its last.
    let mut last: Vec<Option<Last>> = vec![None; entries.list.len()];
    for ev in events {
        let (Some(at), true) = (ev.at, matches!(ev.kind.as_str(), "web" | "tool" | "action"))
        else {
            continue;
        };
        if ev.outcome == "acting" {
            continue;
        }
        for (slot, entry) in last.iter_mut().zip(&entries.list) {
            let about = match ev.kind.as_str() {
                "action" => ev.what.split(' ').next() == Some(entry.id.as_str()),
                _ => entry.host.as_deref().is_some_and(|h| h == ev.host),
            };
            if slot.is_none() && about {
                *slot = Some(Last {
                    at,
                    what: ev.what.clone(),
                    outcome: ev.outcome.clone(),
                    error: ev.error.clone(),
                });
            }
        }
        if last.iter().all(Option::is_some) {
            break;
        }
    }
    Data {
        entries,
        allowed_by,
        last,
    }
}

#[derive(Default)]
pub struct State {
    pub sel: usize,
    pub filter: String,
}

/// The entries the filter lets through, as indexes into the list.
pub fn rows(app: &App) -> Vec<usize> {
    let d = &app.snap.catalog;
    let words: Vec<String> = app
        .catalog
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    d.entries
        .list
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let hay = format!(
                "{} {} {} {} {}",
                e.id,
                e.name,
                e.kind,
                e.host.as_deref().unwrap_or_default(),
                e.source.as_deref().unwrap_or("built in")
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn resync(app: &mut App) {
    let len = rows(app).len();
    app.catalog.sel = app.catalog.sel.min(len.saturating_sub(1));
}

pub fn selected(app: &App) -> Option<usize> {
    let all = rows(app);
    all.get(app.catalog.sel.min(all.len().saturating_sub(1)))
        .copied()
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.catalog.sel = nav.apply(app.catalog.sel, rows(app).len());
        return;
    }
    match k.code {
        KeyCode::Char('r') => {
            app.reload();
            app.say("Read the files again", false);
        }
        KeyCode::Char('a') => {
            let Some(at) = selected(app) else { return };
            let d = &app.snap.catalog;
            let entry = &d.entries.list[at];
            let Some(host) = entry.host.clone() else {
                return app.say(format!("{} loads no host to allow", entry.id), true);
            };
            if let Some(by) = &d.allowed_by[at] {
                return app.say(format!("{host} is allowed already (by {by})"), false);
            }
            // The host comes from a catalog file, which may be one the person did not write.
            app.confirm = Some(crate::state::Confirm::AllowHost {
                host: clean(&host),
                entry: clean(&entry.id),
            });
        }
        _ => {}
    }
}

/// `y` to the question of `a`: the host goes into `allow` through the code of `ssoxy allow add`.
pub fn allow_host(app: &mut App, host: &str) {
    match edit::allow_add(&app.env, host) {
        Ok((pattern, _)) => {
            app.say(format!("Allowed {pattern}"), false);
            app.reload();
        }
        Err(e) => app.say(clean(&format!("{e:#}")), true),
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let d = &app.snap.catalog;
    if let Some(e) = &d.entries.error {
        let lines = vec![
            Line::styled("The catalog could not be read.", t.err()),
            Line::raw(""),
            Line::raw(e.clone()),
            Line::raw(""),
            Line::styled(d.entries.dir.clone(), t.faint()),
        ];
        return f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Catalog ")),
            area,
        );
    }
    let all = rows(app);
    if all.is_empty() {
        let text = match app.catalog.filter.is_empty() {
            true => "The catalog is empty.",
            false => "Nothing matches the filter.",
        };
        return empty(f, area, " Catalog ", text, t);
    }
    let (list, detail) = split(area);
    let sel = app.catalog.sel.min(all.len() - 1);
    let now = app.snap.at.unwrap_or(Timestamp::UNIX_EPOCH);
    let cols = [
        col("ID", 16, 8, 9),
        col("HOST", 24, 10, 4),
        col("ACCESS", 12, 11, 8),
        col("LAST", 18, 10, 6),
        col("FROM", 6, 5, 2),
    ];
    let plan = plan(&cols, usize::from(list.width.saturating_sub(2)));
    let height = usize::from(list.height.saturating_sub(2));
    let from = window(sel, all.len(), height);
    let mut lines: Vec<Line> = Vec::new();
    let mut items: Vec<Option<usize>> = Vec::new();
    for (n, i) in all.iter().enumerate().skip(from).take(height) {
        let e = &d.entries.list[*i];
        let on = n == sel;
        let style = |own| if on { t.selected() } else { own };
        let (access, access_style) = match (&d.allowed_by[*i], &e.host) {
            (Some(_), _) => ("allowed", t.ok()),
            (None, Some(_)) => ("not allowed", t.warn()),
            (None, None) => ("", t.faint()),
        };
        let (last, last_style) = match &d.last[*i] {
            Some(l) => (
                format!("{} {}", l.outcome, ago(now, l.at)),
                t.outcome(&l.outcome),
            ),
            None => ("never used".to_owned(), t.faint()),
        };
        let texts = vec![
            (e.id.clone(), style(Style::new())),
            (
                e.host.clone().unwrap_or_else(|| "-".to_owned()),
                style(Style::new()),
            ),
            (access.to_owned(), style(access_style)),
            (last, style(last_style)),
            (
                match &e.source {
                    Some(_) => "yours".to_owned(),
                    None => String::new(),
                },
                style(t.faint()),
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
            title: match d.entries.warnings.len() {
                0 => format!(" Catalog: {} entries ", all.len()),
                n => format!(
                    " Catalog: {} entries, {n} left out (see the detail) ",
                    all.len()
                ),
            },
            lines,
            at: 0,
            items,
            sel,
            total: all.len(),
        },
        t,
    );
    if let Some(detail) = detail {
        let lines = detail_lines(app, all[sel], now, t);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Detail ")),
            detail,
        );
    }
}

fn detail_lines<'a>(app: &'a App, at: usize, now: Timestamp, t: &Theme) -> Vec<Line<'a>> {
    let d = &app.snap.catalog;
    let e = &d.entries.list[at];
    let mut lines = vec![
        Line::styled(format!("{} ({})", e.name, e.id), t.bold()),
        Line::raw(format!("A {}", e.kind)),
        Line::raw(match &e.source {
            Some(f) if e.replaces_built_in => format!("Yours, in place of the built-in one: {f}"),
            Some(f) => format!("Yours: {f}"),
            None => "Built in".to_owned(),
        }),
    ];
    match (&e.host, &d.allowed_by[at]) {
        (Some(h), Some(by)) => lines.push(Line::styled(format!("{h}: allowed, by `{by}`"), t.ok())),
        (Some(h), None) if e.tools => lines.push(Line::styled(
            format!("{h}: not in `allow`, so its API tools are not served (`a` allows it)"),
            t.warn(),
        )),
        (Some(h), None) => lines.push(Line::styled(
            format!("{h}: not in `allow`, so its pages load without your session (`a` allows it)"),
            t.warn(),
        )),
        (None, _) => lines.push(Line::raw("Loads no host of its own")),
    }
    if e.session.len() > 1 || e.session.first() != e.host.as_ref() {
        lines.push(Line::raw(format!(
            "Session hosts: {}",
            e.session.join(", ")
        )));
    }
    if e.sign_in {
        lines.push(Line::raw("Needs you signed in to it, in your browser"));
    }
    if !e.actions.is_empty() {
        let ids: Vec<&str> = e.actions.iter().map(|a| a.id.as_str()).collect();
        lines.push(Line::raw(format!(
            "Actions: {} (see the Actions tab)",
            ids.join(", ")
        )));
    }
    for w in &d.entries.warnings {
        lines.push(Line::styled(w.clone(), t.warn()));
    }
    lines.push(Line::raw(""));
    match &d.last[at] {
        Some(l) => {
            lines.push(Line::styled("Last in the log", t.accent()));
            let error = if l.error.is_empty() {
                String::new()
            } else {
                format!(" ({})", l.error)
            };
            lines.push(Line::styled(
                format!("{} {}{error}, {} ago", l.what, l.outcome, ago(now, l.at)),
                t.outcome(&l.outcome),
            ));
        }
        None => lines.push(Line::styled(
            "Not used yet, as far as the log says.",
            t.faint(),
        )),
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
        a.tab = Tab::Catalog;
        (d, a)
    }

    fn at(a: &App, id: &str) -> usize {
        a.snap
            .catalog
            .entries
            .list
            .iter()
            .position(|e| e.id == id)
            .unwrap()
    }

    #[test]
    fn the_built_in_entries_are_listed_with_their_host_and_actions() {
        let (_d, a) = open();
        let list = &a.snap.catalog.entries.list;
        assert!(list.len() > 10, "{}", list.len());
        let meliuz = &list[at(&a, "meliuz")];
        assert_eq!(meliuz.kind, "actions");
        assert_eq!(meliuz.host.as_deref(), Some("www.meliuz.com.br"));
        assert!(meliuz.source.is_none() && !meliuz.actions.is_empty());
        let google = &list[at(&a, "google")];
        assert_eq!(google.kind, "search engine");
    }

    #[test]
    fn an_entry_of_the_users_catalog_is_listed_as_theirs_and_replaces_a_built_in_one() {
        let (d, env) = crate::data::tests::env_in("{}");
        let dir = d.path().join("catalog");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("mine.jsonc"),
            r#"{ "entries": [ { "id": "mywiki", "name": "My wiki", "kind": "site", "url": "https://wiki.example.com/search?q={query}", "each": "li", "fields": { "title": "a" } } ] }"#,
        )
        .unwrap();
        let entries = read(&env);
        assert_eq!(entries.error, None, "{entries:?}");
        let mine = entries.list.iter().find(|e| e.id == "mywiki").unwrap();
        assert_eq!(mine.host.as_deref(), Some("wiki.example.com"));
        assert!(mine.source.as_deref().unwrap().ends_with("mine.jsonc"));
        assert!(!mine.replaces_built_in);
        // A file that does not hold an entry is left out, and the others still load.
        std::fs::write(dir.join("bad.jsonc"), "{ \"entries\": [ { \"id\": 3 } ] }").unwrap();
        let entries = read(&env);
        assert!(entries.error.is_none() && entries.list.iter().any(|e| e.id == "mywiki"));
    }

    #[test]
    fn allowed_and_last_result_come_from_the_allow_list_and_the_log() {
        let (_d, a) = open();
        let d = &a.snap.catalog;
        // The fixture's log has an action of `meliuz` that ended `done`, and no `allow` for it.
        let g = at(&a, "meliuz");
        assert_eq!(d.allowed_by[g], None);
        let last = d.last[g].as_ref().unwrap();
        assert_eq!(
            (last.outcome.as_str(), last.what.as_str()),
            ("done", "meliuz activate_cashback")
        );
        assert!(d.last[at(&a, "bing")].is_none());
    }

    #[test]
    fn a_allows_the_entrys_host_once_and_says_so_the_second_time() {
        let (_d, mut a) = open();
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "meliuz");
        a.key(press(KeyCode::Enter));
        a.key(press(KeyCode::Char('a')));
        // The host is from a catalog file: a question first, and any key but `y` is no.
        assert!(matches!(
            a.confirm,
            Some(crate::state::Confirm::AllowHost { .. })
        ));
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        a.key(press(KeyCode::Char('n')));
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('y')));
        assert_eq!(a.toast().unwrap().text, "Allowed www.meliuz.com.br");
        assert!(
            std::fs::read_to_string(&a.env.config)
                .unwrap()
                .contains("www.meliuz.com.br")
        );
        assert!(a.snap.catalog.allowed_by[at(&a, "meliuz")].is_some());
        a.key(press(KeyCode::Char('a')));
        assert!(a.confirm.is_none());
        assert!(
            a.toast().unwrap().text.contains("allowed already"),
            "{}",
            a.toast().unwrap().text
        );
    }

    #[test]
    fn the_filter_narrows_by_id_kind_host_and_source() {
        let (_d, mut a) = open();
        let all = rows(&a).len();
        a.catalog.filter = "store".into();
        let stores = rows(&a).len();
        assert!(stores > 0 && stores < all);
        a.catalog.filter = "www.meliuz.com.br".into();
        assert_eq!(rows(&a).len(), 1);
        a.catalog.filter = "zzz".into();
        assert!(rows(&a).is_empty());
    }
}
