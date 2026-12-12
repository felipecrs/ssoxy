//! **Settings**: every key of the config file, from its JSON Schema ([`crate::fields`]), at the top
//! of the file and for each site: what the file holds, what is in effect and where that comes from.
//! A value is changed through [`crate::edit::set_field`], which is `settings::update`: comments stay,
//! the result is checked on a copy before the file is written, and a refusal leaves it as it was.
use crate::data::{Env, Snapshot};
use crate::edit::{self, Scope};
use crate::fields::{self, Field, Kind};
use crate::fmt::{clean, clip};
use crate::state::{App, Nav, Prompt};
use crate::theme::Theme;
use crate::view::{Listing, cells, col, empty, plan, split};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use ssoxy_core::settings::{Config, Method, WebFrom};

pub const KEYS: &[(&str, &str)] = &[
    ("Enter", "change"),
    ("d", "unset"),
    ("s", "scope"),
    ("/", "filter"),
];

/// The environment variable that overrides a key of the file, for the keys that have one: the
/// flag of `run` with that name reads it, and it beats the file, a site's and the top level's
/// alike. The commands' own parser says which, so no list is kept here.
/// Every key of `run` that has one, by the key's name: asked of the parser once for all the rows of
/// a load, not once for each.
fn env_vars(env: &Env) -> std::collections::HashMap<String, String> {
    let cli = (env.cli)();
    let Some(run) = cli.find_subcommand("run") else {
        return Default::default();
    };
    run.get_arguments()
        .filter_map(|a| {
            Some((
                a.get_long()?.to_owned(),
                a.get_env()?.to_string_lossy().into_owned(),
            ))
        })
        .collect()
}

/// The keys a site takes from the top level of the file when it has none of its own.
const INHERITED: &[&str] = &["method", "browser", "ask", "notify", "quiet"];

#[derive(Clone, Debug)]
pub struct Row {
    pub field: &'static Field,
    /// What the file holds there.
    pub file: Option<Value>,
    /// What is in effect, as text.
    pub effective: String,
    /// Where it comes from: the file, the site, the top level, an environment variable, the default.
    pub source: String,
    /// Why a change may be refused, or that the key does nothing here.
    pub note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ScopeData {
    pub scope: Scope,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Default)]
pub struct Data {
    pub path: String,
    pub found: bool,
    /// Why the file can't be read, when it can't.
    pub error: Option<String>,
    /// The top of the file first, then each site.
    pub scopes: Vec<ScopeData>,
    /// The keys this version skipped reading the file, as sentences.
    pub skipped: Vec<String>,
}

/// What a value of the file looks like in a row.
fn show(field: &Field, v: &Value) -> String {
    match v {
        Value::Null => "not set".to_owned(),
        // An address may carry a password or a token: only what `ssoxy log` keeps of it is drawn.
        Value::String(s) => clip(&clean(&ssoxy_core::log::redact_urls(s)), 60),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => format!(
            "{} {}",
            a.len(),
            if a.len() == 1 { "entry" } else { "entries" }
        ),
        Value::Object(o) => match field.kind {
            Kind::Summary => format!(
                "{} {}",
                o.len(),
                if o.len() == 1 { "entry" } else { "entries" }
            ),
            _ => format!("{} keys", o.len()),
        },
    }
}

/// The value in effect for `field` in `scope`, and where it comes from. The file's own precedence
/// code answers: [`Method::of`], [`Config::web_method`], [`Config::web_browser`] and the settings a
/// run gets ([`Config::settings`], the site's over the defaults); an environment variable beats
/// them all, as a flag's own default does.
fn effective(
    env: &Env,
    vars: &std::collections::HashMap<String, String>,
    config: &Config,
    scope: &Scope,
    field: &Field,
    file: &Option<Value>,
) -> (String, String) {
    let name = field.name();
    if let Some(var) = vars.get(&name)
        && let Some(v) = (env.var)(var)
    {
        // Set but empty counts as set, as `settings::expand` has it.
        let shown = if v.is_empty() {
            "(empty)".to_owned()
        } else {
            clip(&clean(&v), 60)
        };
        return (shown, format!("env {var}"));
    }
    let site = match scope {
        Scope::Site(n) => config.site(n).map(|(_, s)| s),
        Scope::Global => None,
    };
    if let Some(v) = file {
        let from = if site.is_some() { "site" } else { "file" };
        return (show(field, v), from.to_owned());
    }
    // Not in the file at this level: what it inherits.
    match (name.as_str(), site) {
        ("web.method", None) => {
            let (method, from) = config.web_method_from();
            return (method.id().to_owned(), web_from(from, "method"));
        }
        ("web.browser", None) => {
            let (browser, from) = config.web_browser_from();
            let b = browser.map_or("not set".to_owned(), |b| b.id().to_owned());
            return (b, web_from(from, "browser"));
        }
        ("method", Some(s)) => {
            let from = if config.method.is_some() {
                "top-level"
            } else {
                "default"
            };
            return (Method::of(config, s).id().to_owned(), from.to_owned());
        }
        (key, Some(_)) if INHERITED.contains(&key) => {
            if let Some(v) = config.settings(None).get(key) {
                return (show(field, v), "top-level".to_owned());
            }
        }
        _ => {}
    }
    let default = match name.as_str() {
        "method" => Some(Method::default().id().to_owned()),
        "ask" | "notify" => Some("auto".to_owned()),
        "quiet" => Some("false".to_owned()),
        _ => field.default_in_doc(),
    };
    match default {
        Some(d) => (d, "default".to_owned()),
        None => ("not set".to_owned(), "default".to_owned()),
    }
}

/// Where a value of `ssoxy web` comes from, in words.
fn web_from(from: WebFrom, key: &str) -> String {
    match from {
        WebFrom::Web => "file".to_owned(),
        WebFrom::Top => format!("top-level `{key}`"),
        WebFrom::Default => "default".to_owned(),
    }
}

/// Why `field` would do nothing for `site`, or what its edit is refused for.
fn note(config: &Config, scope: &Scope, field: &Field) -> Option<String> {
    let Scope::Site(name) = scope else {
        // The quiet fetch is a tier of ssoxy's own browser: the extension loads pages in yours.
        return (field.name() == "web.quiet" && config.web_method() == Method::Extension).then(
            || "no effect under the extension method: pages always load in your browser".to_owned(),
        );
    };
    let (_, site) = config.site(name)?;
    let method = Method::of(config, site);
    let key = match field.path.as_slice() {
        [first, ..] if first == "capture" => "attach",
        [only] => only.as_str(),
        _ => return None,
    };
    (!method.takes(key)).then(|| {
        format!(
            "only the {} method takes it",
            match key {
                "profile" => "cookies",
                _ => "capture",
            }
        )
    })
}

fn rows(
    env: &Env,
    vars: &std::collections::HashMap<String, String>,
    config: &Config,
    raw: &Option<Value>,
    scope: &Scope,
    fields: &'static [Field],
) -> Vec<Row> {
    let file_has = |f: &Field| edit::current_in(raw.as_ref(), scope, &f.path);
    fields
        .iter()
        .map(|field| {
            let file = file_has(field);
            let (effective, source) = match field.kind {
                Kind::Hidden => ("(never shown)".to_owned(), "file".to_owned()),
                _ => effective(env, vars, config, scope, field, &file),
            };
            Row {
                field,
                file,
                effective,
                source,
                note: note(config, scope, field),
            }
        })
        .collect()
}

pub fn load(env: &Env, config: &anyhow::Result<Config>) -> Data {
    let mut data = Data {
        path: env.config.display().to_string(),
        ..Data::default()
    };
    match config {
        Err(e) => data.error = Some(clip(&clean(&format!("{e:#}")), 400)),
        Ok(config) => {
            data.found = config.found;
            data.skipped = config.warnings().iter().map(|w| clean(w)).collect();
            // The file is parsed and the parser asked once, not once for each of the rows.
            let raw = config.raw();
            let vars = env_vars(env);
            data.scopes.push(ScopeData {
                scope: Scope::Global,
                rows: rows(env, &vars, config, &raw, &Scope::Global, fields::global()),
            });
            for name in config.sites.keys() {
                let scope = Scope::Site(name.clone());
                data.scopes.push(ScopeData {
                    rows: rows(env, &vars, config, &raw, &scope, fields::site()),
                    scope,
                });
            }
        }
    }
    data
}

#[derive(Default)]
pub struct State {
    /// The scope shown: an index into [`Data::scopes`].
    pub scope: usize,
    /// The cursor, among the rows the filter lets through.
    pub sel: usize,
    pub filter: String,
    /// The key a prompt is typing a value for.
    pub editing: Option<(Scope, Vec<String>)>,
}

/// A line of the tab that the cursor can stand on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Row(usize),
    Skipped(usize),
}

pub fn scope_of<'a>(snap: &'a Snapshot, st: &State) -> Option<&'a ScopeData> {
    snap.settings
        .scopes
        .get(st.scope.min(snap.settings.scopes.len().saturating_sub(1)))
}

pub fn items(app: &App) -> Vec<Item> {
    let Some(sc) = scope_of(&app.snap, &app.settings) else {
        return Vec::new();
    };
    let words: Vec<String> = app
        .settings
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let pass = |hay: String| {
        let hay = hay.to_lowercase();
        words.iter().all(|w| hay.contains(w))
    };
    let rows = sc
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| pass(format!("{} {} {}", r.field.name(), r.effective, r.source)))
        .map(|(i, _)| Item::Row(i));
    let skipped = app
        .snap
        .settings
        .skipped
        .iter()
        .enumerate()
        .filter(|(_, s)| sc.scope == Scope::Global && pass((*s).clone()))
        .map(|(i, _)| Item::Skipped(i));
    rows.chain(skipped).collect()
}

pub fn selected(app: &App) -> Option<Item> {
    let all = items(app);
    all.get(app.settings.sel.min(all.len().saturating_sub(1)))
        .copied()
}

pub fn resync(app: &mut App) {
    let len = items(app).len();
    app.settings.sel = app.settings.sel.min(len.saturating_sub(1));
    let scopes = app.snap.settings.scopes.len();
    app.settings.scope = app.settings.scope.min(scopes.saturating_sub(1));
}

fn row_of(app: &App, item: Item) -> Option<&Row> {
    match item {
        Item::Row(i) => scope_of(&app.snap, &app.settings)?.rows.get(i),
        Item::Skipped(_) => None,
    }
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.settings.sel = nav.apply(app.settings.sel, items(app).len());
        return;
    }
    let item = selected(app);
    match k.code {
        KeyCode::Char('r') => {
            app.reload();
            app.say("Read the files again", false);
        }
        KeyCode::Char(c @ ('s' | 'S')) => {
            let n = app.snap.settings.scopes.len();
            if n > 1 {
                let at = app.settings.scope;
                app.settings.scope = if c == 's' {
                    (at + 1) % n
                } else {
                    (at + n - 1) % n
                };
                app.settings.sel = 0;
                app.settings.filter.clear();
            }
        }
        KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ') => {
            if let Some(row) = item.and_then(|i| row_of(app, i)).cloned() {
                change(app, &row);
            }
        }
        KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => {
            if let Some(row) = item.and_then(|i| row_of(app, i)).cloned() {
                match row.field.kind {
                    // A list, a map or a secret is not taken out by a key.
                    Kind::Summary | Kind::Hidden => change(app, &row),
                    _ if row.field.required => {
                        app.say(
                            format!("{} is needed: it cannot be taken out", row.field.name()),
                            true,
                        );
                    }
                    _ => apply(app, &row.field.path, None),
                }
            }
        }
        _ => {}
    }
}

fn scope_now(app: &App) -> Scope {
    scope_of(&app.snap, &app.settings).map_or(Scope::Global, |s| s.scope.clone())
}

/// The key on a row: the next value of a choice or a switch, or a prompt for text.
fn change(app: &mut App, row: &Row) {
    let field = row.field;
    let current = row.file.as_ref();
    match &field.kind {
        Kind::Bool => {
            let values = vec![Value::Bool(true), Value::Bool(false)];
            pick(app, field, values, current);
        }
        Kind::Choice(values) => {
            let values = values.iter().cloned().map(Value::String).collect();
            pick(app, field, values, current);
        }
        Kind::Text | Kind::Int { .. } => {
            // Nothing typed in yet: the current value may be an address with a password, which is
            // never drawn.
            app.settings.editing = Some((scope_now(app), field.path.clone()));
            app.input = Some(crate::state::Input {
                prompt: Prompt::Setting,
                text: String::new(),
            });
        }
        Kind::Summary => {
            let tab = field.edited_in().unwrap_or("the file");
            app.say(
                format!("{} is a list: change it in {tab}", field.name()),
                true,
            );
        }
        Kind::Hidden => app.say(
            format!("{} is never shown or changed here", field.name()),
            true,
        ),
    }
}

/// Lists `values` and, unless the key is needed, "not set", with the cursor on what the file holds.
/// Nothing is written until Enter is pressed on a line ([`Pick`]).
pub fn pick(app: &mut App, field: &Field, values: Vec<Value>, current: Option<&Value>) {
    open_pick(
        app,
        scope_now(app),
        field.path.clone(),
        field.required,
        values,
        current,
    );
}

/// As [`pick`], for the key at `path` of `scope`.
pub fn open_pick(
    app: &mut App,
    scope: Scope,
    path: Vec<String>,
    required: bool,
    values: Vec<Value>,
    current: Option<&Value>,
) {
    let mut options: Vec<Option<Value>> = values.into_iter().map(Some).collect();
    if !required {
        options.push(None);
    }
    let sel = options
        .iter()
        .position(|o| o.as_ref() == current)
        .unwrap_or(0);
    app.pick = Some(crate::state::Pick {
        clicked: None,
        title: path.join("."),
        scope,
        path,
        options,
        sel,
    });
}

/// Writes `value` at `path` in the scope now showing and says what happened.
fn apply(app: &mut App, path: &[String], value: Option<Value>) {
    let scope = scope_now(app);
    set(app, &scope, path, value);
}

pub fn set(app: &mut App, scope: &Scope, path: &[String], value: Option<Value>) {
    let name = path.join(".");
    let unset = value.is_none();
    match edit::set_field(&app.env, scope, path, value) {
        Ok(true) => {
            app.reload();
            let text = match unset {
                true => format!("{name} is not set now (the default applies)"),
                false => format!("{name} changed"),
            };
            app.say(text, false);
        }
        Ok(false) => app.say(format!("{name} already is that"), false),
        Err(e) => app.say(clean(&format!("{e:#}")), true),
    }
}

/// A value typed in the prompt and confirmed with Enter. Empty takes the key out.
pub fn submitted(app: &mut App, text: &str) {
    let Some((scope, path)) = app.settings.editing.take() else {
        return;
    };
    let field = match scope {
        Scope::Global => fields::global(),
        Scope::Site(_) => fields::site(),
    }
    .iter()
    .find(|f| f.path == path);
    let Some(field) = field else { return };
    let text = text.trim();
    let value = match (text.is_empty(), &field.kind) {
        // Nothing typed is no change: `d` takes a key out.
        (true, _) => return,
        (false, Kind::Int { min, max }) => match text.parse::<u64>() {
            Ok(n) if (*min..=*max).contains(&n) => Some(Value::from(n)),
            _ => {
                return app.say(
                    format!("{} is a whole number from {min} to {max}", field.name()),
                    true,
                );
            }
        },
        (false, _) => Some(Value::String(text.to_owned())),
    };
    set(app, &scope, &path, value);
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let d = &app.snap.settings;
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
                .block(t.block(" Settings ")),
            area,
        );
        return;
    }
    let Some(sc) = scope_of(&app.snap, &app.settings) else {
        return empty(f, area, " Settings ", "No settings were read.", t);
    };
    let title = match &sc.scope {
        Scope::Global if area.width < 60 => " Settings: the file's top ".to_owned(),
        Scope::Global => " Settings: the top of the file (`s` for a site) ".to_owned(),
        Scope::Site(n) if area.width < 60 => format!(" Settings: {} ", clip(&clean(n), 20)),
        Scope::Site(n) => format!(" Settings: site {} (`s` for the next) ", clean(n)),
    };
    let all = items(app);
    if all.is_empty() {
        return empty(f, area, &title, "Nothing matches the filter.", t);
    }
    let (list, detail) = split(area);
    // No room beside the list: the key's description goes in a box under it.
    let (list, detail) = match (detail, area.height >= 16) {
        (None, true) => {
            let [a, b] = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Min(6),
                ratatui::layout::Constraint::Length(7),
            ])
            .areas(area);
            (a, Some(b))
        }
        (d, _) => (list, d),
    };
    let sel = app.settings.sel.min(all.len() - 1);
    let cols = [
        col("KEY", 20, 12, 9),
        col("VALUE", 24, 8, 8),
        col("FROM", 22, 6, 3),
    ];
    let plan = plan(&cols, usize::from(list.width.saturating_sub(2)));
    let mut lines: Vec<Line> = Vec::new();
    let mut line_items: Vec<Option<usize>> = Vec::new();
    if !d.found {
        lines.push(Line::styled(
            "No config file yet: a change writes one.",
            t.faint(),
        ));
        line_items.push(None);
    }
    let skip = lines.len();
    for (n, item) in all.iter().enumerate() {
        let on = n == sel;
        let line = match item {
            Item::Row(i) => {
                let r = &sc.rows[*i];
                let set = r.file.is_some();
                let style = |own| if on { t.selected() } else { own };
                let texts = vec![
                    (r.field.name(), style(Style::new())),
                    (
                        r.effective.clone(),
                        style(if set { t.bold() } else { t.faint() }),
                    ),
                    (r.source.clone(), style(t.faint())),
                ];
                Line::from(cells(&cols, &plan, texts))
            }
            Item::Skipped(i) => Line::styled(
                clip(&d.skipped[*i], usize::from(list.width.saturating_sub(4))),
                t.warn(),
            ),
        };
        lines.push(if on { line.style(t.selected()) } else { line });
        line_items.push(Some(n));
    }
    crate::view::list(
        f,
        list,
        app,
        Listing {
            title,
            lines,
            at: sel + skip,
            items: line_items,
            sel,
            total: all.len(),
        },
        t,
    );
    if let Some(detail) = detail {
        f.render_widget(
            Paragraph::new(detail_lines(app, all[sel], t))
                .wrap(Wrap { trim: false })
                .block(t.block(" Detail ")),
            detail,
        );
    }
}

fn detail_lines<'a>(app: &'a App, item: Item, t: &Theme) -> Vec<Line<'a>> {
    let Some(r) = row_of(app, item) else {
        let Item::Skipped(i) = item else {
            return Vec::new();
        };
        return vec![
            Line::styled("Skipped by this version of ssoxy", t.warn()),
            Line::raw(app.snap.settings.skipped[i].clone()),
            Line::raw(""),
            Line::styled(
                "Read only: edit the file to rename or remove it.",
                t.faint(),
            ),
        ];
    };
    let mut lines = vec![
        Line::styled(r.field.name(), t.bold()),
        Line::raw(clean(&r.field.doc)),
        Line::raw(""),
        Line::raw(format!("In effect: {} ({})", r.effective, r.source)),
        Line::raw(match &r.file {
            Some(v) => format!("In the file: {}", show(r.field, v)),
            None => "In the file: not set".to_owned(),
        }),
    ];
    match &r.field.kind {
        Kind::Choice(v) => lines.push(Line::raw(format!("Values: {}", v.join(", ")))),
        Kind::Int { min, max } => lines.push(Line::raw(format!("A number from {min} to {max}"))),
        _ => {}
    }
    if let Some(n) = &r.note {
        lines.push(Line::styled(n.clone(), t.warn()));
    }
    lines
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use ratatui::crossterm::event::KeyCode;

    fn on(app: &mut App, name: &str) {
        let at = items(app)
            .iter()
            .position(|i| matches!(i, Item::Row(r) if scope_of(&app.snap, &app.settings).unwrap().rows[*r].field.name() == name))
            .unwrap_or_else(|| panic!("no row {name}"));
        app.settings.sel = at;
    }

    fn row<'a>(app: &'a App, name: &str) -> &'a Row {
        scope_of(&app.snap, &app.settings)
            .unwrap()
            .rows
            .iter()
            .find(|r| r.field.name() == name)
            .unwrap()
    }

    /// Enter on the row opens the list; the cursor goes down to `want` (`None` is "not set") and
    /// Enter writes it. Nothing is written by the walk itself.
    pub fn choose(app: &mut App, want: Option<&str>) {
        if app.pick.is_none() {
            app.key(press(KeyCode::Enter));
        }
        assert!(app.pick.is_some(), "no list of values opened");
        app.key(press(KeyCode::Home));
        for _ in 0..30 {
            let p = app.pick.as_ref().unwrap();
            let here = match &p.options[p.sel] {
                None => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(v) => Some(v.to_string()),
            };
            if here.as_deref() == want {
                break;
            }
            app.key(press(KeyCode::Down));
        }
        app.key(press(KeyCode::Enter));
        assert!(app.pick.is_none());
    }

    fn open() -> (tempfile::TempDir, App) {
        let (d, mut a) = app();
        a.tab = crate::tabs::Tab::Settings;
        (d, a)
    }

    #[test]
    fn every_field_of_the_schema_is_a_row_at_the_top_and_in_each_site() {
        let (_d, a) = open();
        let d = &a.snap.settings;
        assert_eq!(d.scopes.len(), 3, "the top, grafana and wiki");
        // One row for each field of the schema, at the top and in each site, and no other.
        assert_eq!(d.scopes[0].rows.len(), fields::global().len());
        assert!(fields::global().len() >= 12);
        for s in &d.scopes[1..] {
            assert_eq!(s.rows.len(), fields::site().len());
        }
        assert!(fields::site().len() >= 21);
        let names: Vec<String> = d.scopes[0].rows.iter().map(|r| r.field.name()).collect();
        for want in [
            "method",
            "browser",
            "web.method",
            "web.browser",
            "ask",
            "notify",
            "quiet",
            "allow",
            "hook.fetch",
            "hook.search",
            "lang",
            "points-value",
        ] {
            assert!(names.contains(&want.to_owned()), "{want} in {names:?}");
        }
        let site: Vec<String> = d.scopes[1].rows.iter().map(|r| r.field.name()).collect();
        for want in [
            "url",
            "method",
            "profile",
            "port",
            "capture.attach",
            "env",
            "command",
            "shim",
        ] {
            assert!(site.contains(&want.to_owned()), "{want} in {site:?}");
        }
    }

    #[test]
    fn the_value_in_effect_says_where_it_comes_from() {
        let (_d, mut a) = open();
        // `method` is in the file; `web.method` follows it; `ask` is the default.
        assert_eq!(
            (
                row(&a, "method").effective.as_str(),
                row(&a, "method").source.as_str()
            ),
            ("extension", "file")
        );
        assert_eq!(row(&a, "web.method").source, "top-level `method`");
        assert_eq!(
            (
                row(&a, "ask").effective.as_str(),
                row(&a, "ask").source.as_str()
            ),
            ("auto", "default")
        );
        assert_eq!(row(&a, "hook.fetch").effective, "true");
        // The site `grafana` has its own method and browser; `wiki` follows the top.
        a.key(press(KeyCode::Char('s')));
        assert_eq!(
            (
                row(&a, "method").effective.as_str(),
                row(&a, "method").source.as_str()
            ),
            ("cookies", "site")
        );
        a.key(press(KeyCode::Char('s')));
        assert_eq!(
            (
                row(&a, "method").effective.as_str(),
                row(&a, "method").source.as_str()
            ),
            ("extension", "top-level")
        );
        assert_eq!(row(&a, "ask").source, "default");
    }

    /// `ssoxy web`'s method and browser, and where each comes from, in every combination of the
    /// top-level key and `web`'s own: the value is what the commands use, and the label is from the
    /// same function as the value.
    #[test]
    fn the_source_of_a_web_key_follows_the_commands_in_every_combination() {
        let cases = [
            ("{}", "extension", "default", "not set", "default"),
            (
                r#"{"method":"cookies","browser":"edge"}"#,
                "cookies",
                "top-level `method`",
                "edge",
                "top-level `browser`",
            ),
            (
                r#"{"method":"cookies","browser":"edge","web":{"method":"capture","browser":"brave"}}"#,
                "capture",
                "file",
                "brave",
                "file",
            ),
            (
                r#"{"method":"cookies","web":{"browser":"brave"}}"#,
                "cookies",
                "top-level `method`",
                "brave",
                "file",
            ),
            (
                r#"{"web":{"method":"capture"}}"#,
                "capture",
                "file",
                "not set",
                "default",
            ),
        ];
        for (config, method, from, browser, browser_from) in cases {
            let (_d, mut a) = app_with(config, "");
            a.tab = crate::tabs::Tab::Settings;
            let (m, b) = (row(&a, "web.method"), row(&a, "web.browser"));
            assert_eq!(
                (m.effective.as_str(), m.source.as_str()),
                (method, from),
                "{config}"
            );
            assert_eq!(
                (b.effective.as_str(), b.source.as_str()),
                (browser, browser_from),
                "{config}"
            );
            // And it is what the commands' own function says.
            let parsed = Config::load(&a.env.config).unwrap();
            assert_eq!(parsed.web_method().id(), method, "{config}");
            assert_eq!(
                parsed.web_browser().map_or("not set", |b| b.id()),
                browser,
                "{config}"
            );
        }
    }

    #[test]
    fn an_environment_variable_beats_the_file() {
        let (_d, mut a) = open();
        a.env.var = |k| (k == "SSOXY_ASK").then(|| "never".to_owned());
        a.reload();
        assert_eq!(
            (
                row(&a, "ask").effective.as_str(),
                row(&a, "ask").source.as_str()
            ),
            ("never", "env SSOXY_ASK")
        );
    }

    #[test]
    fn the_variables_come_from_the_commands_parser_and_the_descriptions_name_them() {
        let (_d, a) = open();
        let mut found = Vec::new();
        for f in fields::global() {
            if let Some(var) = env_vars(&a.env).remove(&f.name()) {
                assert!(f.doc.contains(&var), "{}: {}", f.name(), f.doc);
                found.push(f.name());
            }
        }
        found.sort();
        found.dedup();
        assert_eq!(found, ["ask", "notify", "quiet"]);
    }

    #[test]
    fn an_empty_variable_counts_as_set_as_the_commands_have_it() {
        let (_d, mut a) = open();
        a.env.var = |k| (k == "SSOXY_ASK").then(String::new);
        a.reload();
        assert_eq!(
            (
                row(&a, "ask").effective.as_str(),
                row(&a, "ask").source.as_str()
            ),
            ("(empty)", "env SSOXY_ASK")
        );
    }

    #[test]
    fn enter_walks_a_choice_and_d_takes_it_out_with_the_comments_kept() {
        let (_d, mut a) = open();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        on(&mut a, "ask");
        choose(&mut a, Some("auto"));
        assert_eq!(row(&a, "ask").file, Some(Value::String("auto".into())));
        choose(&mut a, Some("always"));
        assert_eq!(row(&a, "ask").file, Some(Value::String("always".into())));
        a.key(press(KeyCode::Char('d')));
        assert_eq!(row(&a, "ask").file, None);
        assert_eq!(
            std::fs::read_to_string(&a.env.config).unwrap(),
            before,
            "back to what it was"
        );
    }

    #[test]
    fn a_nested_key_is_created_and_the_empty_object_goes_with_it() {
        let (_d, mut a) = open();
        on(&mut a, "web.browser");
        choose(&mut a, Some("chrome"));
        let text = std::fs::read_to_string(&a.env.config).unwrap();
        assert!(
            text.contains("\"web\"") && text.contains("\"browser\": \"chrome\""),
            "{text}"
        );
        a.key(press(KeyCode::Char('d')));
        let text = std::fs::read_to_string(&a.env.config).unwrap();
        assert!(!text.contains("web"), "{text}");
    }

    #[test]
    fn a_switch_walks_true_false_and_not_set() {
        let (_d, mut a) = open();
        on(&mut a, "quiet");
        for (want, label) in [
            (Some(true), Some("true")),
            (Some(false), Some("false")),
            (None, None),
        ] {
            choose(&mut a, label);
            assert_eq!(
                row(&a, "quiet").file.as_ref().and_then(Value::as_bool),
                want
            );
        }
    }

    /// The structs leave a `false` out when they write the config back, so the tab reads the file's
    /// own text: an explicit `false` shows as one, and the list can take it out again.
    #[test]
    fn a_false_in_the_file_shows_as_false_and_can_be_taken_out() {
        let (_d, mut a) = app_with(
            r#"{ "quiet": false, "sites": { "a": { "url": "https://a.test", "allow-anonymous": false } } }"#,
            "",
        );
        a.tab = crate::tabs::Tab::Settings;
        assert_eq!(row(&a, "quiet").file, Some(Value::Bool(false)));
        assert_eq!(row(&a, "quiet").effective, "false");
        assert_eq!(row(&a, "quiet").source, "file");
        on(&mut a, "quiet");
        a.key(press(KeyCode::Enter));
        // The list opens on what the file holds.
        let p = a.pick.as_ref().unwrap();
        assert_eq!(p.options[p.sel], Some(Value::Bool(false)));
        a.key(press(KeyCode::Esc));
        choose(&mut a, None);
        assert!(
            !std::fs::read_to_string(&a.env.config)
                .unwrap()
                .contains("quiet")
        );
        a.key(press(KeyCode::Char('s')));
        assert_eq!(row(&a, "allow-anonymous").file, Some(Value::Bool(false)));
    }

    /// A running shim reads the file whenever it starts: a value passed on the way to another must
    /// never be in it.
    #[test]
    fn walking_the_list_writes_nothing_until_enter_and_esc_writes_nothing() {
        let (d, mut a) = open();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        on(&mut a, "ask");
        a.key(press(KeyCode::Enter));
        for _ in 0..3 {
            a.key(press(KeyCode::Down));
            assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        }
        a.key(press(KeyCode::Esc));
        assert!(a.pick.is_none());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        assert!(
            !d.path().join("log.jsonl").exists()
                || !std::fs::read_to_string(d.path().join("log.jsonl"))
                    .unwrap()
                    .contains("tui")
        );
        // `never` is reached with one write.
        choose(&mut a, Some("never"));
        let after = std::fs::read_to_string(&a.env.config).unwrap();
        assert!(
            after.contains("\"ask\": \"never\"") && !after.contains("always"),
            "{after}"
        );
        let log = std::fs::read_to_string(d.path().join("log.jsonl")).unwrap();
        assert_eq!(log.matches("\"event\":\"tui\"").count(), 1, "{log}");
    }

    #[test]
    fn text_and_numbers_go_through_a_prompt_that_validates() {
        let (_d, mut a) = open();
        on(&mut a, "lang");
        a.key(press(KeyCode::Enter));
        assert!(a.input.is_some());
        typed(&mut a, "pt-BR");
        a.key(press(KeyCode::Enter));
        assert_eq!(row(&a, "lang").file, Some(Value::String("pt-BR".into())));
        // A site's port: a number in range.
        a.key(press(KeyCode::Char('s')));
        on(&mut a, "port");
        a.key(press(KeyCode::Enter));
        typed(&mut a, "99999");
        a.key(press(KeyCode::Enter));
        assert!(
            a.toast().unwrap().text.contains("whole number"),
            "{:?}",
            a.toast().map(|t| &t.text)
        );
        assert_eq!(row(&a, "port").file, None);
        a.key(press(KeyCode::Enter));
        typed(&mut a, "8080");
        a.key(press(KeyCode::Enter));
        assert_eq!(
            row(&a, "port").file.as_ref().and_then(Value::as_u64),
            Some(8080)
        );
    }

    #[test]
    fn a_value_the_config_refuses_leaves_the_file_alone_and_says_why() {
        let (_d, mut a) = open();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        // `grafana` reads the cookie store; give it a profile, then ask for a method that ignores it.
        a.key(press(KeyCode::Char('s')));
        on(&mut a, "profile");
        a.key(press(KeyCode::Enter));
        typed(&mut a, "Default");
        a.key(press(KeyCode::Enter));
        let with_profile = std::fs::read_to_string(&a.env.config).unwrap();
        assert!(
            with_profile.contains("\"profile\": \"Default\""),
            "{with_profile}"
        );
        on(&mut a, "method");
        choose(&mut a, Some("extension")); // the profile needs cookies
        assert!(a.toast().unwrap().error, "{:?}", a.toast().map(|t| &t.text));
        assert!(a.toast().unwrap().text.contains("profile"));
        assert_eq!(
            std::fs::read_to_string(&a.env.config).unwrap(),
            with_profile
        );
        assert_ne!(with_profile, before);
    }

    #[test]
    fn lists_and_hidden_keys_are_read_only_and_unknown_keys_are_listed() {
        let (_d, mut a) = app_with(
            "{ \"allow\": [\"a.example\"], \"futurekey\": 1, \"sites\": { \"a\": { \"url\": \"https://a.example\", \"env\": { \"TOKEN\": \"ENVSECRET\" } } } }",
            "",
        );
        a.tab = crate::tabs::Tab::Settings;
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        on(&mut a, "allow");
        a.key(press(KeyCode::Enter));
        assert!(a.toast().unwrap().text.contains("Sites tab"));
        a.key(press(KeyCode::Char('s')));
        on(&mut a, "env");
        a.key(press(KeyCode::Enter));
        a.key(press(KeyCode::Char('d')));
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        assert_eq!(row(&a, "env").effective, "(never shown)");
        a.key(press(KeyCode::Char('s')));
        assert!(
            a.snap
                .settings
                .skipped
                .iter()
                .any(|s| s.contains("futurekey"))
        );
        assert!(items(&a).iter().any(|i| matches!(i, Item::Skipped(_))));
    }

    #[test]
    fn every_row_answers_enter_and_a_read_only_one_says_where_it_is_changed() {
        let (_d, mut a) = open();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        for scope in 0..a.snap.settings.scopes.len() {
            a.settings.scope = scope;
            a.settings.filter.clear();
            let rows: Vec<(String, Option<&str>)> = scope_of(&a.snap, &a.settings)
                .unwrap()
                .rows
                .iter()
                .map(|r| (r.field.name(), r.field.edited_in()))
                .collect();
            assert!(rows.len() >= 12, "{scope}: {rows:?}");
            for (name, read_only) in rows {
                on(&mut a, &name);
                (a.pick, a.input, a.toast) = (None, None, None);
                a.key(press(KeyCode::Enter));
                match read_only {
                    Some(place) => {
                        let said = a.toast().unwrap_or_else(|| panic!("{name} said nothing"));
                        assert!(
                            said.error && said.text.contains(&name),
                            "{name}: {}",
                            said.text
                        );
                        // `env` and `command` are never shown, so they don't say where either.
                        if !matches!(row(&a, &name).field.kind, Kind::Hidden) {
                            assert!(said.text.contains(place), "{name}: {}", said.text);
                        }
                        assert!(a.pick.is_none() && a.input.is_none(), "{name}");
                    }
                    None => assert!(
                        a.pick.is_some() || a.input.is_some(),
                        "Enter on {name} opened nothing"
                    ),
                }
            }
        }
        (a.pick, a.input, a.settings.editing) = (None, None, None);
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }

    #[test]
    fn the_quiet_fetch_and_the_overlay_are_rows_in_the_words_of_the_docs() {
        let (_d, a) = open();
        // `web.quiet` is on unless the file says no, and does nothing under the extension.
        let q = row(&a, "web.quiet");
        assert_eq!(
            (q.effective.as_str(), q.source.as_str()),
            ("true", "default")
        );
        assert!(q.note.as_deref().unwrap().contains("extension method"));
        assert!(matches!(q.field.kind, Kind::Bool));
        let n = row(&a, "notify");
        assert_eq!(
            (n.effective.as_str(), n.source.as_str()),
            ("auto", "default")
        );
        // The key keeps its name; what it switches is the overlay card, as the schema says.
        assert!(n.field.doc.contains("overlay card"), "{}", n.field.doc);
        assert!(!n.field.doc.to_lowercase().contains("toast"));
        for site in &a.snap.settings.scopes[1..] {
            let n = site
                .rows
                .iter()
                .find(|r| r.field.name() == "notify")
                .unwrap();
            assert!(n.field.doc.contains("overlay card"), "{}", n.field.doc);
        }
        // Under a method that uses ssoxy's browser it is a plain switch.
        for (config, effective, source, note) in [
            (r#"{"method":"cookies"}"#, "true", "default", false),
            (
                r#"{"web":{"method":"cookies","quiet":false}}"#,
                "false",
                "file",
                false,
            ),
            (r#"{"web":{"quiet":false}}"#, "false", "file", true),
        ] {
            let (_d, mut a) = app_with(config, "");
            a.tab = crate::tabs::Tab::Settings;
            let q = row(&a, "web.quiet");
            assert_eq!(
                (q.effective.as_str(), q.source.as_str()),
                (effective, source),
                "{config}"
            );
            assert_eq!(q.note.is_some(), note, "{config}");
        }
        // And the key walks true, false and not set like any switch, writing the nested key.
        let (_d, mut a) = open();
        on(&mut a, "web.quiet");
        choose(&mut a, Some("false"));
        assert_eq!(row(&a, "web.quiet").file, Some(Value::Bool(false)));
        let text = std::fs::read_to_string(&a.env.config).unwrap();
        assert!(
            text.contains(r#""quiet": false"#) && text.contains(r#""web""#),
            "{text}"
        );
    }

    #[test]
    fn a_change_is_logged_by_its_key_and_a_no_op_is_not() {
        let (d, mut a) = open();
        on(&mut a, "notify");
        choose(&mut a, Some("never"));
        a.key(press(KeyCode::Char('d')));
        a.key(press(KeyCode::Char('d')));
        let log = std::fs::read_to_string(d.path().join("log.jsonl")).unwrap();
        let tui: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("\"event\":\"tui\""))
            .collect();
        assert_eq!(tui.len(), 2, "{log}");
        assert!(tui[0].contains("\"command\":\"tui set notify\""), "{log}");
        assert!(!log.contains("\"auto\""), "{log}");
    }
}
