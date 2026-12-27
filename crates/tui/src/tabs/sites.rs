//! **Sites**: every site of the config file, the allow list, and the hosts that were turned away
//! lately, with the keys to allow a host, take one out and set a site's method and browser. The
//! changes go through [`crate::edit`], which is the code of `ssoxy allow` and of the config's own
//! writer: comments stay, and what the config would refuse is refused first.
use crate::data::{Env, Event};
use crate::edit::{self, Key};
use crate::fmt::{ago, clean, clip};
use crate::state::{App, Confirm, Nav};
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, plan, split};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use ssoxy_core::allow;
use ssoxy_core::log::Timestamp;
use ssoxy_core::settings::{Config, Method};
use std::path::Path;
use std::sync::Arc;

pub const KEYS: &[(&str, &str)] = &[
    ("a", "allow"),
    ("x", "remove"),
    ("m", "method"),
    ("b", "browser"),
    ("/", "filter"),
    ("r", "reload"),
];

/// A site of the config file, as the tab shows it.
#[derive(Clone, Debug, Default)]
pub struct SiteRow {
    pub name: String,
    /// The site's address, as the log keeps an address: no query.
    pub url: String,
    pub host: String,
    /// The method that applies: the site's, else the config's, else the default.
    pub method: String,
    /// What the file says for the site itself, `None` when it follows the defaults.
    pub method_set: Option<String>,
    pub browser_set: Option<String>,
    pub profile: Option<String>,
    pub shim: bool,
    /// The program of its `command`, never its arguments.
    pub program: Option<String>,
    /// How many variables its `env` sets: their values may be tokens and are never read here.
    pub env_keys: usize,
    pub port: Option<u16>,
    /// The allow pattern that lets its host use your session.
    pub allowed_by: Option<String>,
}

/// A host that asked for your session and was turned away, from the log.
#[derive(Clone, Debug, Default)]
pub struct Blocked {
    pub host: String,
    pub count: usize,
    pub last: Option<Timestamp>,
}

#[derive(Clone, Default)]
pub struct Data {
    /// Why the config file can't be read, when it can't.
    pub error: Option<String>,
    pub found: bool,
    pub path: String,
    /// The keys the file has that this ssoxy does not know.
    pub warnings: Vec<String>,
    pub default_method: String,
    pub default_browser: Option<String>,
    /// How `ssoxy web` reads your session: its own `web` object, else the defaults (ADR 0050 of
    /// the config, "`ssoxy web` has its own method and browser").
    pub web_method: String,
    pub web_browser: Option<String>,
    pub allow: Vec<String>,
    pub sites: Vec<SiteRow>,
    pub blocked: Vec<Blocked>,
}

/// The program of a site's `command`, never its arguments. A whole command written as one string
/// (`["tool --token X"]`) loads too, so it is cut at its first space, unless it names a file
/// (`C:\Program Files\...`). A word with `=` may be a variable and its value: it isn't drawn.
fn program(first: &str) -> Option<String> {
    let path = Path::new(first);
    if path.is_absolute() && path.is_file() {
        return Some(clean(first));
    }
    let word = first.split_whitespace().next()?;
    (!word.contains('=')).then(|| clean(word))
}

/// How far back a turned-away host is listed.
const BLOCKED_SECONDS: i64 = 24 * 3600;

pub fn load(
    env: &Env,
    now: Timestamp,
    events: &[Arc<Event>],
    config: &anyhow::Result<Config>,
) -> Data {
    let mut data = Data {
        path: env.config.display().to_string(),
        default_method: Method::default().id().to_owned(),
        web_method: Method::default().id().to_owned(),
        ..Data::default()
    };
    match config {
        Err(e) => data.error = Some(clip(&clean(&format!("{e:#}")), 400)),
        Ok(config) => {
            data.found = config.found;
            data.warnings = config.warnings().iter().map(|w| clean(w)).collect();
            data.default_method = config
                .method
                .map_or(Method::default(), |m| m.0)
                .id()
                .to_owned();
            data.default_browser = config.browser.map(|b| b.0.id().to_owned());
            data.web_method = config.web_method().id().to_owned();
            data.web_browser = config.web_browser().map(|b| b.id().to_owned());
            data.allow = config.allow.iter().map(|a| clean(a)).collect();
            data.sites = config
                .sites
                .iter()
                .map(|(name, s)| {
                    let url = url::Url::parse(&s.url).ok();
                    let host = url
                        .as_ref()
                        .and_then(|u| u.host_str())
                        .unwrap_or_default()
                        .to_owned();
                    SiteRow {
                        name: clean(name),
                        url: clean(&ssoxy_core::log::redact_url(&s.url)),
                        method: Method::of(config, s).id().to_owned(),
                        method_set: s.method.map(|m| m.0.id().to_owned()),
                        browser_set: s.browser.map(|b| b.0.id().to_owned()),
                        profile: s.profile.as_deref().map(clean),
                        shim: s.shim,
                        program: s.command.first().and_then(|c| program(c)),
                        env_keys: s.env.len(),
                        port: s.port,
                        allowed_by: data
                            .allow
                            .iter()
                            .find(|p| allow::matches(&p.to_ascii_lowercase(), &host))
                            .cloned(),
                        host,
                    }
                })
                .collect();
        }
    }
    let mut blocked: Vec<Blocked> = Vec::new();
    for e in events {
        let Some(at) = e.at else { continue };
        if now.as_second() - at.as_second() > BLOCKED_SECONDS {
            break;
        }
        let covered = |host: &str| {
            data.allow
                .iter()
                .any(|p| allow::matches(&p.to_ascii_lowercase(), host))
        };
        if e.error != "site_not_allowed"
            || e.host.is_empty()
            || e.host.contains(", ")
            || covered(&e.host)
        {
            continue;
        }
        match blocked.iter_mut().find(|b| b.host == e.host) {
            Some(b) => b.count += 1,
            None => blocked.push(Blocked {
                host: e.host.clone(),
                count: 1,
                last: Some(at),
            }),
        }
    }
    data.blocked = blocked;
    data
}

#[derive(Default)]
pub struct State {
    /// The cursor, among the items the filter lets through.
    pub sel: usize,
    pub filter: String,
}

/// A line of the tab that the cursor can stand on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Site(usize),
    Allow(usize),
    Blocked(usize),
}

/// The items the filter lets through, in the order they are drawn.
pub fn items(app: &App) -> Vec<Item> {
    let d = &app.snap.sites;
    let words: Vec<String> = app
        .sites
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let pass = |hay: String| {
        let hay = hay.to_lowercase();
        words.iter().all(|w| hay.contains(w))
    };
    let sites = d.sites.iter().enumerate().filter(|(_, s)| {
        pass(format!(
            "{} {} {} {} {}",
            s.name,
            s.host,
            s.method,
            s.browser_set.as_deref().unwrap_or_default(),
            s.allowed_by.as_deref().unwrap_or("blocked")
        ))
    });
    let allows = d
        .allow
        .iter()
        .enumerate()
        .filter(|(_, a)| pass((*a).clone()));
    let blocked = d
        .blocked
        .iter()
        .enumerate()
        .filter(|(_, b)| pass(b.host.clone()));
    sites
        .map(|(i, _)| Item::Site(i))
        .chain(allows.map(|(i, _)| Item::Allow(i)))
        .chain(blocked.map(|(i, _)| Item::Blocked(i)))
        .collect()
}

pub fn selected(app: &App) -> Option<Item> {
    let all = items(app);
    all.get(app.sites.sel.min(all.len().saturating_sub(1)))
        .copied()
}

/// Keeps the cursor inside the list after a new snapshot.
pub fn resync(app: &mut App) {
    let len = items(app).len();
    app.sites.sel = app.sites.sel.min(len.saturating_sub(1));
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.sites.sel = nav.apply(app.sites.sel, items(app).len());
        return;
    }
    match (k.code, selected(app)) {
        (KeyCode::Char('r'), _) => {
            app.reload();
            app.say("Read the files again", false);
        }
        (KeyCode::Char('a'), item) => {
            let host = match item {
                Some(Item::Blocked(i)) => app.snap.sites.blocked[i].host.clone(),
                _ => String::new(),
            };
            app.ask_host(&host);
        }
        (KeyCode::Char('x') | KeyCode::Delete, Some(Item::Allow(i))) => {
            let pattern = app.snap.sites.allow[i].clone();
            app.confirm = Some(Confirm::RemoveHost(pattern));
        }
        (KeyCode::Char('x') | KeyCode::Delete, _) => {
            app.say("Move to a line of the allow list to remove it", true);
        }
        (KeyCode::Char('m'), Some(Item::Site(i))) => cycle(app, i, Key::Method),
        (KeyCode::Char('b'), Some(Item::Site(i))) => cycle(app, i, Key::Browser),
        (KeyCode::Char('m' | 'b'), _) => app.say("Move to a site to change it", true),
        _ => {}
    }
}

/// Lists the values of the site's `key`; Enter on one writes it, and a value the config refuses
/// (Firefox without `cookies`, a `profile` without it) says why and leaves the file as it was.
fn cycle(app: &mut App, site: usize, key: Key) {
    let row = &app.snap.sites.sites[site];
    let name = row.name.clone();
    let current = match key {
        Key::Method => row.method_set.clone(),
        Key::Browser => row.browser_set.clone(),
    }
    .map(Value::String);
    let values = key
        .values()
        .into_iter()
        .map(|v| Value::String(v.to_owned()))
        .collect();
    super::settings::open_pick(
        app,
        edit::Scope::Site(name),
        vec![key.name().to_owned()],
        false,
        values,
        current.as_ref(),
    );
}

/// `host` typed in the prompt: allowed through the code of `ssoxy allow add`.
pub fn add_host(app: &mut App, host: &str) {
    let host = host.trim();
    if host.is_empty() {
        return;
    }
    match edit::allow_add(&app.env, host) {
        Ok((pattern, changed)) => {
            let said = match changed {
                true => format!("Allowed {pattern}"),
                false => format!("{pattern} was already allowed"),
            };
            app.say(said, false);
            app.reload();
        }
        Err(e) => app.say(clean(&format!("{e:#}")), true),
    }
}

pub fn remove_host(app: &mut App, pattern: &str) {
    match edit::allow_remove(&app.env, pattern) {
        Ok(pattern) => {
            app.say(format!("Removed {pattern} from allow"), false);
            app.reload();
        }
        Err(e) => app.say(clean(&format!("{e:#}")), true),
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let d = &app.snap.sites;
    if let Some(e) = &d.error {
        let lines = vec![
            Line::styled(
                "The config file does not parse, so nothing here can change it.",
                t.err(),
            ),
            Line::raw(""),
            Line::raw(e.clone()),
            Line::raw(""),
            Line::styled(d.path.clone(), t.faint()),
        ];
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Sites ")),
            area,
        );
        return;
    }
    let (list, detail) = split(area);
    let all = items(app);
    if all.is_empty() {
        let text = match (app.sites.filter.is_empty(), d.found) {
            (false, _) => "Nothing matches the filter.",
            (true, false) => "No config file yet. `a` allows a host, which writes one.",
            (true, true) => "No site and no allowed host. `a` allows a host.",
        };
        return empty(f, area, " Sites ", text, t);
    }
    let sel = app.sites.sel.min(all.len() - 1);
    // One line per item, and a header line where a section begins.
    let mut lines: Vec<Line> = Vec::new();
    let mut line_items: Vec<Option<usize>> = Vec::new();
    let mut at = 0;
    let mut last: Option<std::mem::Discriminant<Item>> = None;
    for (n, item) in all.iter().enumerate() {
        let kind = std::mem::discriminant(item);
        if last != Some(kind) {
            let title = match item {
                Item::Site(_) => "Sites in the config file",
                Item::Allow(_) => "Allowed hosts (`allow`)",
                Item::Blocked(_) => "Turned away in the last 24 hours (`a` allows one)",
            };
            lines.push(Line::styled(
                title,
                t.accent().add_modifier(ratatui::style::Modifier::BOLD),
            ));
            line_items.push(None);
            last = Some(kind);
        }
        if n == sel {
            at = lines.len();
        }
        lines.push(row_line(item, d, n == sel, t, list.width.saturating_sub(2)));
        line_items.push(Some(n));
    }
    crate::view::list(
        f,
        list,
        app,
        Listing {
            title: " Sites ".into(),
            lines,
            at,
            items: line_items,
            sel,
            total: all.len(),
        },
        t,
    );
    if let Some(detail) = detail {
        let lines = detail_lines(all[sel], d, app.snap.at.unwrap_or(Timestamp::UNIX_EPOCH), t);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(t.block(" Detail ")),
            detail,
        );
    }
}

fn row_line<'a>(item: &Item, d: &'a Data, on: bool, t: &Theme, width: u16) -> Line<'a> {
    let width = usize::from(width);
    let (text, style) = match *item {
        Item::Site(i) => {
            let s = &d.sites[i];
            let mark = if s.allowed_by.is_some() { "✓" } else { "✗" };
            let browser = s
                .browser_set
                .as_deref()
                .or(d.default_browser.as_deref())
                .unwrap_or("auto");
            let cols = [
                col("", 1, 1, 9),
                col("", 14, 6, 8),
                col("", 10, 9, 6),
                col("", 8, 5, 3),
                col("", 40, 10, 7),
            ];
            let plan = plan(&cols, width);
            let own = if on {
                t.selected()
            } else if s.allowed_by.is_some() {
                t.bold()
            } else {
                t.warn()
            };
            let texts = [mark, &s.name, &s.method, browser, &s.host]
                .map(|text| (text.to_owned(), own))
                .to_vec();
            let line = Line::from(cells(&cols, &plan, texts));
            return if on { line.style(t.selected()) } else { line };
        }
        Item::Allow(i) => (
            format!("  {}", d.allow[i]),
            if d.allow[i] == "*" { t.err() } else { t.bold() },
        ),
        Item::Blocked(i) => {
            let b = &d.blocked[i];
            (
                format!("  {:<40} {}×", clip(&b.host, 40), b.count),
                t.faint(),
            )
        }
    };
    let text = clip(&text, width.max(8));
    if on {
        Line::from(Span::styled(text, t.selected()))
    } else {
        Line::from(Span::styled(text, style))
    }
}

fn detail_lines<'a>(item: Item, d: &'a Data, now: Timestamp, t: &Theme) -> Vec<Line<'a>> {
    let kv = |k: &str, v: String| {
        Line::from(vec![
            Span::styled(format!("{k:<10}"), t.faint()),
            Span::raw(v),
        ])
    };
    match item {
        Item::Site(i) => {
            let s = &d.sites[i];
            let set = |v: &Option<String>, default: String| match v {
                Some(v) => v.clone(),
                None => format!("{default} (the default)"),
            };
            let mut out = vec![
                Line::styled(s.name.clone(), t.bold()),
                kv("url", s.url.clone()),
                kv("method", set(&s.method_set, s.method.clone())),
                kv(
                    "browser",
                    set(
                        &s.browser_set,
                        d.default_browser.clone().unwrap_or_else(|| "auto".into()),
                    ),
                ),
            ];
            if let Some(p) = &s.profile {
                out.push(kv("profile", p.clone()));
            }
            if let Some(p) = &s.program {
                out.push(kv("command", format!("{p} …")));
            }
            if let Some(p) = s.port {
                out.push(kv("port", p.to_string()));
            }
            if s.env_keys > 0 {
                out.push(kv(
                    "env",
                    format!("{} variable(s), values not shown", s.env_keys),
                ));
            }
            if s.shim {
                out.push(kv("shim", "yes".into()));
            }
            out.push(Line::raw(""));
            out.push(match &s.allowed_by {
                Some(p) => Line::styled(format!("{} may use your session: `{p}` allows it.", s.host), t.ok()),
                None => Line::styled(
                    format!("{} is not in `allow`: every command fails with site_not_allowed. `a` allows it.", s.host),
                    t.warn(),
                ),
            });
            out
        }
        Item::Allow(i) => {
            let pattern = &d.allow[i];
            let mut out = vec![Line::styled(pattern.clone(), t.bold())];
            if pattern == "*" {
                out.push(Line::styled(
                    "Every host may use your session, for every command and every page an agent opens.",
                    t.err(),
                ));
            }
            let lower = pattern.to_ascii_lowercase();
            let covered: Vec<&str> = d
                .sites
                .iter()
                .filter(|s| allow::matches(&lower, &s.host))
                .map(|s| s.name.as_str())
                .collect();
            out.push(kv(
                "sites",
                if covered.is_empty() {
                    "none of the sites above".into()
                } else {
                    covered.join(", ")
                },
            ));
            out.push(Line::raw(""));
            out.push(Line::styled("`x` takes it out of the list.", t.faint()));
            out
        }
        Item::Blocked(i) => {
            let b = &d.blocked[i];
            vec![
                Line::styled(b.host.clone(), t.bold()),
                kv("turned away", format!("{}× in 24 hours", b.count)),
                kv(
                    "last",
                    b.last
                        .map_or_else(String::new, |l| format!("{} ago", ago(now, l))),
                ),
                Line::raw(""),
                Line::styled(
                    "It asked for your session and is not in `allow`. `a` opens the prompt with it typed in; Enter allows it.",
                    t.faint(),
                ),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use ratatui::crossterm::event::KeyCode;

    #[test]
    fn the_tab_lists_sites_the_allow_list_and_the_hosts_turned_away() {
        let (_dir, a) = app();
        let d = &a.snap.sites;
        assert_eq!(d.default_method, "extension");
        assert_eq!(d.allow, ["grafana.example.com", "*.example.org"]);
        let grafana = d.sites.iter().find(|s| s.name == "grafana").unwrap();
        assert_eq!(
            (grafana.method.as_str(), grafana.browser_set.as_deref()),
            ("cookies", Some("brave"))
        );
        assert_eq!(grafana.allowed_by.as_deref(), Some("grafana.example.com"));
        let wiki = d.sites.iter().find(|s| s.name == "wiki").unwrap();
        assert_eq!(wiki.method, "extension");
        assert!(wiki.method_set.is_none() && wiki.allowed_by.is_none());
        // `nope.example` was turned away once and is not allowed; `old.example.com` ended another way.
        assert_eq!(d.blocked.len(), 1);
        assert_eq!(
            (d.blocked[0].host.as_str(), d.blocked[0].count),
            ("nope.example", 1)
        );
    }

    #[test]
    fn a_host_is_allowed_from_the_prompt_and_taken_out_with_a_yes() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        a.key(press(KeyCode::Char('a')));
        typed(&mut a, "wiki.example.com");
        a.key(press(KeyCode::Enter));
        assert!(
            a.snap.sites.allow.contains(&"wiki.example.com".to_owned()),
            "{:?}",
            a.toast().map(|t| &t.text)
        );
        assert!(a.snap.sites.sites.iter().all(|s| s.allowed_by.is_some()));
        // Move to the allow list and take the first out: nothing happens until `y`.
        let all = items(&a);
        let first_allow = all
            .iter()
            .position(|i| matches!(i, Item::Allow(_)))
            .unwrap();
        a.sites.sel = first_allow;
        a.key(press(KeyCode::Char('x')));
        assert!(matches!(a.confirm, Some(Confirm::RemoveHost(_))));
        a.key(press(KeyCode::Char('n')));
        assert_eq!(a.snap.sites.allow.len(), 3);
        a.key(press(KeyCode::Char('x')));
        a.key(press(KeyCode::Char('y')));
        assert_eq!(
            a.snap.sites.allow.len(),
            2,
            "{:?}",
            a.toast().map(|t| &t.text)
        );
    }

    #[test]
    fn a_refused_host_says_why_and_changes_nothing() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        a.key(press(KeyCode::Char('a')));
        typed(&mut a, "*");
        a.key(press(KeyCode::Enter));
        let t = a.toast().expect("a toast");
        assert!(t.error && t.text.contains('*'), "{}", t.text);
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }

    #[test]
    fn a_turned_away_host_is_typed_into_the_prompt_for_you() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        let at = items(&a)
            .iter()
            .position(|i| matches!(i, Item::Blocked(_)))
            .unwrap();
        a.sites.sel = at;
        a.key(press(KeyCode::Char('a')));
        assert_eq!(
            a.input.as_ref().map(|i| i.text.as_str()),
            Some("nope.example")
        );
    }

    #[test]
    fn m_and_b_walk_a_sites_values_and_the_site_follows_the_file() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        // The first item is the first site, `grafana` (cookies, brave).
        assert_eq!(selected(&a), Some(Item::Site(0)));
        a.key(press(KeyCode::Char('m')));
        // The list opens on `cookies`, what the file holds; Down is `extension`.
        assert!(a.pick.is_some());
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Enter));
        assert_eq!(
            a.snap.sites.sites[0].method_set.as_deref(),
            Some("extension"),
            "{:?}",
            a.toast().map(|t| &t.text)
        );
        a.key(press(KeyCode::Char('b')));
        crate::tabs::settings::tests::choose(&mut a, Some("chromium"));
        assert_eq!(
            a.snap.sites.sites[0].browser_set.as_deref(),
            Some("chromium")
        );
        a.sites.sel = items(&a)
            .iter()
            .position(|i| matches!(i, Item::Allow(_)))
            .unwrap();
        a.key(press(KeyCode::Char('m')));
        assert!(a.toast().unwrap().error);
    }

    /// `["tool --token X"]` loads, and the whole command is then its "program".
    #[test]
    fn a_command_written_as_one_string_is_not_drawn_past_its_program() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("my tool");
        std::fs::write(&spaced, "").unwrap();
        let spaced = spaced.to_str().unwrap();
        let config = serde_json::json!({"sites": {
            "a": {"url": "https://a.example", "command": ["tool --token hunter2"]},
            "b": {"url": "https://b.example", "command": ["TOKEN=hunter2 tool"]},
            "c": {"url": "https://c.example", "command": [spaced]},
        }});
        let (_dir, mut a) = app_with(&config.to_string(), "");
        a.key(press(KeyCode::Char('2')));
        for _ in 0..3 {
            let shown = crate::view::screen(&a, 200, 40, &Theme::new(true, true));
            assert!(!shown.contains("hunter2"), "{shown}");
            a.key(press(KeyCode::Down));
        }
        let programs: Vec<_> = a
            .snap
            .sites
            .sites
            .iter()
            .map(|s| s.program.as_deref())
            .collect();
        assert_eq!(programs, [Some("tool"), None, Some(spaced)]);
    }

    #[test]
    fn the_filter_narrows_the_list() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        let all = items(&a).len();
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "wiki");
        assert_eq!(items(&a), vec![Item::Site(1)]);
        assert!(all > 1);
    }

    #[test]
    fn a_value_the_config_refuses_says_why_and_the_file_stays_as_it_was() {
        let config = r#"{ "allow": ["w.example"], "sites": { "w": { "url": "https://w.example", "method": "cookies", "browser": "vivaldi" } } }"#;
        let (_dir, mut a) = app_with(config, "");
        a.key(press(KeyCode::Char('2')));
        // The extension runs in neither Vivaldi nor Firefox.
        a.key(press(KeyCode::Char('m')));
        crate::tabs::settings::tests::choose(&mut a, Some("extension"));
        let t = a.toast().unwrap();
        assert!(t.error && t.text.contains("vivaldi"), "{}", t.text);
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), config);
        // Firefox is for `cookies`, which this site has.
        a.key(press(KeyCode::Char('b')));
        crate::tabs::settings::tests::choose(&mut a, Some("firefox"));
        assert_eq!(
            a.snap.sites.sites[0].browser_set.as_deref(),
            Some("firefox")
        );
    }

    #[test]
    fn keys_with_control_or_alt_do_nothing() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        for code in ['b', 'm', 'a', 'q'] {
            let mut k = press(KeyCode::Char(code));
            k.modifiers = ratatui::crossterm::event::KeyModifiers::CONTROL;
            a.key(k);
            k.modifiers = ratatui::crossterm::event::KeyModifiers::ALT;
            a.key(k);
        }
        assert!(a.input.is_none() && !a.quit);
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }
}
