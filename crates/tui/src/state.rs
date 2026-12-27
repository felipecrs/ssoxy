//! What the dashboard remembers between frames and what each key does. No drawing in here.
//! The keys that every tab shares are handled by [`App::key`]; the rest go to the tab
//! ([`crate::tabs`]).
use crate::data::{Env, Loader, Snapshot};
use crate::edit::Scope;
use crate::tabs::{self, Tab, actions, catalog, extension, health, log, services, settings, sites};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use serde_json::Value;
use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What a worker thread sends back.
pub enum Msg {
    Snapshot(Box<Snapshot>),
    /// The answer of the Health tab's slow check, or why it gave none.
    Health(Result<health::Report, String>),
    /// A `setup` or `uninstall` of the Extension tab ended: what it was, and what it said.
    Child(String, Result<String, String>),
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    at: Instant,
}

/// What a line of text typed in the footer is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prompt {
    /// Narrows the list of the tab, live.
    Filter,
    /// A host for the allow list.
    AllowHost,
    /// A value for a key of the config file (the Settings tab).
    Setting,
}

pub struct Input {
    pub prompt: Prompt,
    pub text: String,
}

/// The values a key can have, listed when Enter is pressed on its row. Moving in the list writes
/// nothing: a value goes to the file only on Enter, so that a command that reads the file at that
/// moment never sees a value the person walked past on the way to another.
#[derive(Clone, Debug)]
pub struct Pick {
    pub title: String,
    /// The line a click chose last: a click on it again writes it. The line the cursor starts on
    /// is not chosen by that: a click on it chooses it first, so a double click never writes a
    /// value the person did not point at (a key that is not set starts on its first line).
    pub clicked: Option<usize>,
    pub scope: Scope,
    pub path: Vec<String>,
    /// What each line writes; `None` takes the key out of the file.
    pub options: Vec<Option<Value>>,
    pub sel: usize,
}

impl Pick {
    pub fn label(option: &Option<Value>) -> String {
        match option {
            None => "not set (the default applies)".to_owned(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        }
    }
}

/// A change waiting for `y`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Confirm {
    /// Take this pattern out of the allow list.
    RemoveHost(String),
    /// Allow this host, the one a catalog entry loads (`entry` says which, and it may be a file the
    /// person wrote or got from someone).
    AllowHost { host: String, entry: String },
    /// Register the native messaging host for this browser (`ssoxy setup --browser`). `also` names
    /// the other browsers that read the same manifest file.
    Setup { id: String, also: Vec<String> },
    /// Remove it (`ssoxy uninstall --browser`).
    Uninstall { id: String, also: Vec<String> },
}

impl Confirm {
    /// The question the footer asks.
    pub fn question(&self) -> String {
        match self {
            Confirm::RemoveHost(host) => format!("Take {host} out of `allow`? "),
            Confirm::AllowHost { host, entry } => format!(
                "Allow {host}, the host of catalog entry {entry}? Commands may then use your session there. "
            ),
            Confirm::Setup { id, also } => format!(
                "Run `ssoxy setup --browser {id}`? It writes the native messaging host's manifest (and on Windows a registry key) outside ssoxy's folders{}",
                shared(also, "which they read as well")
            ),
            Confirm::Uninstall { id, also } => format!(
                "Run `ssoxy uninstall --browser {id}`? It deletes the native messaging host's manifest (and on Windows its registry key) outside ssoxy's folders{}",
                shared(also, "so they lose the host too")
            ),
        }
    }
}

/// ", and the file is the one that X read too" for the browsers that share a manifest, then `?`.
fn shared(also: &[String], what: &str) -> String {
    match also.is_empty() {
        true => "? ".to_owned(),
        false => format!(": {} use the same file, {what}? ", also.join(", ")),
    }
}

/// Where the last frame put what the mouse can reach. The drawing fills it as it goes (it draws
/// from `&App`, so it is a `RefCell`), and a click is looked up in it: what is under the pointer
/// is what the person saw, with no second layout to keep in step.
#[derive(Default, Clone, Debug)]
pub struct Hits {
    /// Each tab's label in the bar.
    pub tabs: Vec<(Rect, Tab)>,
    /// Each key shown in the footer, which a click presses.
    pub keys: Vec<(Rect, KeyCode)>,
    /// The rows of the list of the open tab, with the item each is.
    pub rows: Vec<(Rect, usize)>,
    /// The box of a list of values or of the help, when one is open.
    pub popup: Option<Rect>,
    /// The lines of the list of values.
    pub pick_rows: Vec<(Rect, usize)>,
    /// How far the help can scroll, and how many lines it shows at once.
    pub help_max: usize,
    pub help_height: usize,
}

pub struct App {
    pub env: Env,
    pub snap: Snapshot,
    pub tab: Tab,
    pub help: bool,
    /// The first line of the help that shows.
    pub help_scroll: usize,
    /// What the help's box shows instead of the help, with its title: the answer of `ssoxy setup`
    /// or `uninstall`, which the footer can't hold.
    pub notice: Option<(String, String)>,
    pub quit: bool,
    /// Whether the mouse is the dashboard's (it is by default); off, the terminal selects text.
    pub mouse: bool,
    pub hits: RefCell<Hits>,
    pub input: Option<Input>,
    pub pick: Option<Pick>,
    pub confirm: Option<Confirm>,
    pub toast: Option<Toast>,
    pub services: services::State,
    pub sites: sites::State,
    pub log: log::State,
    pub health: health::State,
    pub settings: settings::State,
    pub ext: extension::State,
    pub catalog: catalog::State,
    pub actions: actions::State,
    pub tx: Sender<Msg>,
    /// Reads again right after a change, so that the screen shows what the file now holds.
    /// Shared with the worker that reads every second, so the log is in memory once.
    loader: Arc<Mutex<Loader>>,
}

/// How a key moves a cursor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl Nav {
    pub fn of(k: &KeyEvent) -> Option<Nav> {
        Some(match k.code {
            KeyCode::Up | KeyCode::Char('k') => Nav::Up,
            KeyCode::Down | KeyCode::Char('j') => Nav::Down,
            KeyCode::PageUp => Nav::PageUp,
            KeyCode::PageDown => Nav::PageDown,
            KeyCode::Home | KeyCode::Char('g') => Nav::Top,
            KeyCode::End | KeyCode::Char('G') => Nav::Bottom,
            _ => return None,
        })
    }

    /// Where a cursor at `at` in a list of `len` goes.
    pub fn apply(self, at: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        let to = match self {
            Nav::Up => at.saturating_sub(1),
            Nav::Down => at.saturating_add(1),
            Nav::PageUp => at.saturating_sub(10),
            Nav::PageDown => at.saturating_add(10),
            Nav::Top => 0,
            Nav::Bottom => last,
        };
        to.min(last)
    }
}

/// The loader, whether or not a thread panicked holding it: what it keeps is only a cache.
pub fn lock(loader: &Mutex<Loader>) -> MutexGuard<'_, Loader> {
    loader.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    pub fn new(env: Env, snap: Snapshot, tx: Sender<Msg>) -> App {
        App {
            env,
            snap,
            tab: Tab::Services,
            help: false,
            help_scroll: 0,
            notice: None,
            quit: false,
            mouse: true,
            hits: RefCell::default(),
            input: None,
            pick: None,
            confirm: None,
            toast: None,
            services: services::State::default(),
            sites: sites::State::default(),
            log: log::State::default(),
            health: health::State::default(),
            settings: settings::State::default(),
            ext: extension::State::default(),
            catalog: catalog::State::default(),
            actions: actions::State::default(),
            tx,
            loader: Arc::new(Mutex::new(Loader::quiet())),
        }
    }

    /// Reads with `loader`, which the worker reads with too.
    pub fn share(&mut self, loader: Arc<Mutex<Loader>>) {
        self.loader = loader;
    }

    pub fn say(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: crate::fmt::clean(&text.into()),
            error,
            at: Instant::now(),
        });
    }

    pub fn toast(&self) -> Option<&Toast> {
        self.toast
            .as_ref()
            .filter(|t| t.at.elapsed() < Duration::from_secs(8))
    }

    /// The filter of the tab that is showing, as typed.
    pub fn filter(&self) -> &str {
        match self.tab {
            Tab::Services => &self.services.filter,
            Tab::Sites => &self.sites.filter,
            Tab::Log => &self.log.filter,
            Tab::Health => &self.health.filter,
            Tab::Settings => &self.settings.filter,
            Tab::Extension => &self.ext.filter,
            Tab::Catalog => &self.catalog.filter,
            Tab::Actions => &self.actions.filter,
        }
    }

    fn set_filter(&mut self, text: String) {
        match self.tab {
            Tab::Services => self.services.filter = text,
            Tab::Sites => self.sites.filter = text,
            Tab::Log => self.log.filter = text,
            Tab::Settings => self.settings.filter = text,
            Tab::Extension => self.ext.filter = text,
            Tab::Catalog => self.catalog.filter = text,
            Tab::Actions => self.actions.filter = text,
            Tab::Health => self.health.filter = text,
        }
    }

    /// Reads the files again now, as after a change.
    pub fn reload(&mut self) {
        let mut snap = {
            let mut loader = lock(&self.loader);
            loader.forget();
            loader.load_quiet(&self.env, (self.env.now)())
        };
        // The extension is the worker's to ask: it is another process.
        snap.services.ext = self.snap.services.ext.clone();
        self.msg(Msg::Snapshot(Box::new(snap)));
    }

    pub fn msg(&mut self, m: Msg) {
        match m {
            Msg::Snapshot(s) => {
                self.snap = *s;
                // What a config or an events change did to the cursors.
                log::resync(self);
                sites::resync(self);
                settings::resync(self);
                extension::resync(self);
                catalog::resync(self);
                actions::resync(self);
                for line in ssoxy_core::take_held() {
                    self.say(crate::fmt::clean(&line), true);
                }
            }
            Msg::Health(r) => health::done(self, r),
            Msg::Child(what, r) => extension::done(self, &what, r),
        }
    }

    pub fn key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        // Ctrl and Alt keys are not the dashboard's: only Ctrl-C, above, quits.
        if self.input.is_none()
            && k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        if self.help {
            return self.help_key(k);
        }
        if self.pick.is_some() {
            return self.pick_key(k);
        }
        if self.input.is_some() {
            return self.input_key(k);
        }
        if let Some(c) = self.confirm.take() {
            if matches!(k.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter) {
                tabs::confirmed(self, c);
            }
            return;
        }
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => {
                self.help = true;
                self.help_scroll = 0;
                self.notice = None;
            }
            KeyCode::Char('M') => {
                self.mouse = !self.mouse;
                let said = match self.mouse {
                    true => {
                        "The mouse is the dashboard's: click and scroll. `M` gives it back for selecting text."
                    }
                    false => "The mouse is the terminal's: select text. `M` takes it again.",
                };
                self.say(said, false);
            }
            // Esc drops the filter that was kept with Enter, once the line of the Log is closed.
            KeyCode::Esc
                if !self.filter().is_empty() && !(self.tab == Tab::Log && self.log.detail) =>
            {
                self.set_filter(String::new());
                tabs::filtered(self);
            }
            KeyCode::Tab => self.tab = self.tab.at(1),
            KeyCode::BackTab => self.tab = self.tab.at(-1),
            KeyCode::Char(c @ '1'..='9') => {
                if let Some(t) = Tab::ALL.get(usize::from(c as u8 - b'1')) {
                    self.tab = *t;
                    tabs::opened(self);
                }
            }
            KeyCode::Char('/') => {
                let text = self.filter().to_owned();
                self.input = Some(Input {
                    prompt: Prompt::Filter,
                    text,
                });
            }
            _ => tabs::key(self, k),
        }
        if matches!(k.code, KeyCode::Tab | KeyCode::BackTab) {
            tabs::opened(self);
        }
    }

    /// Text pasted into the terminal: the first line of it goes into the prompt that is open, with
    /// no control characters, and nothing else is done with it. A paste that acted as keys would
    /// press Enter in the prompt and `m` and `b` outside it.
    pub fn paste(&mut self, text: &str) {
        let Some(input) = self.input.as_mut() else {
            return;
        };
        let line = text.split(['\n', '\r']).next().unwrap_or_default();
        input
            .text
            .extend(line.chars().filter(|c| crate::fmt::plain(*c)));
        self.sync_filter();
    }

    /// Opens the prompt for a host to allow, with `text` typed in already.
    pub fn ask_host(&mut self, text: &str) {
        self.input = Some(Input {
            prompt: Prompt::AllowHost,
            text: text.to_owned(),
        });
    }

    /// A key in the list of values: it moves, Enter writes the one under the cursor, Esc closes.
    fn pick_key(&mut self, k: KeyEvent) {
        let Some(pick) = self.pick.as_mut() else {
            return;
        };
        match k.code {
            KeyCode::Esc => self.pick = None,
            KeyCode::Enter => {
                let Pick {
                    scope,
                    path,
                    mut options,
                    sel,
                    ..
                } = self.pick.take().expect("pick");
                let value = options.swap_remove(sel);
                settings::set(self, &scope, &path, value);
            }
            _ => {
                if let Some(n) = Nav::of(&k) {
                    pick.sel = n.apply(pick.sel, pick.options.len());
                }
            }
        }
    }

    /// A key while the help is open: the keys that move scroll it, any other closes it.
    fn help_key(&mut self, k: KeyEvent) {
        let page = self.hits.borrow().help_height.max(1) as isize;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_help(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_help(1),
            KeyCode::PageUp => self.scroll_help(-page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_help(page),
            KeyCode::Home | KeyCode::Char('g') => self.help_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.help_scroll = usize::MAX,
            _ => self.help = false,
        }
        self.scroll_help(0);
    }

    /// Moves the help `by` lines, inside what it has.
    fn scroll_help(&mut self, by: isize) {
        let max = self.hits.borrow().help_max;
        self.help_scroll = self.help_scroll.saturating_add_signed(by).min(max);
    }

    /// A mouse event: a click on a tab, a key of the footer, a row, or a line of a list of values,
    /// and the wheel, which scrolls what is under it. Each does what the key for it does, through
    /// the same functions; the rest of the mouse (moving, dragging, the other buttons) does nothing.
    pub fn mouse(&mut self, m: MouseEvent) {
        if !self.mouse {
            return;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(Position::new(m.column, m.row)),
            MouseEventKind::ScrollUp => self.wheel(-1),
            MouseEventKind::ScrollDown => self.wheel(1),
            _ => {}
        }
    }

    fn click(&mut self, at: Position) {
        let hits = self.hits.borrow().clone();
        // A click answers the question or closes the help as a key does; it never says yes.
        if self.help {
            self.help = false;
            return;
        }
        if self.confirm.is_some() {
            self.confirm = None;
            return;
        }
        if let Some(pick) = &self.pick {
            match hits.pick_rows.iter().find(|(r, _)| r.contains(at)) {
                // The line a click chose, clicked again, is Enter: it writes the value.
                Some((_, i)) if pick.clicked == Some(*i) && *i == pick.sel => {
                    self.key(synth(KeyCode::Enter))
                }
                Some((_, i)) => {
                    let i = *i;
                    if let Some(pick) = self.pick.as_mut() {
                        pick.sel = i;
                        pick.clicked = Some(i);
                    }
                }
                None if hits.popup.is_some_and(|p| p.contains(at)) => {}
                None => self.pick = None,
            }
            return;
        }
        // Typing in the footer goes on until Enter or Esc.
        if self.input.is_some() {
            return;
        }
        if let Some((_, tab)) = hits.tabs.iter().find(|(r, _)| r.contains(at)) {
            self.tab = *tab;
            tabs::opened(self);
        } else if let Some((_, code)) = hits.keys.iter().find(|(r, _)| r.contains(at)) {
            self.key(synth(*code));
        } else if let Some((_, i)) = hits.rows.iter().find(|(r, _)| r.contains(at)) {
            match tabs::cursor(self) == *i {
                true => tabs::key(self, synth(KeyCode::Enter)),
                false => tabs::select(self, *i),
            }
        }
    }

    /// The wheel: three lines of the help, the list of values or the tab.
    fn wheel(&mut self, dir: isize) {
        if self.help {
            return self.scroll_help(3 * dir);
        }
        if self.confirm.is_some() || self.input.is_some() {
            return;
        }
        let code = if dir < 0 { KeyCode::Up } else { KeyCode::Down };
        for _ in 0..3 {
            match self.pick.is_some() {
                true => self.pick_key(synth(code)),
                false => tabs::key(self, synth(code)),
            }
        }
    }

    fn input_key(&mut self, k: KeyEvent) {
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match k.code {
            KeyCode::Esc => {
                // Esc drops the filter altogether; for a host it just closes the prompt.
                if input.prompt == Prompt::Filter {
                    self.set_filter(String::new());
                }
                self.input = None;
            }
            KeyCode::Enter => {
                let Input { prompt, text } = self.input.take().expect("input");
                tabs::submitted(self, prompt, &text);
            }
            KeyCode::Backspace => {
                input.text.pop();
                self.sync_filter();
            }
            // What is typed shows in the footer: no control character, no bidi override. Ctrl
            // alone is a chord; with Alt it is AltGr, as the Windows console reports it.
            KeyCode::Char(c)
                if (!k.modifiers.contains(KeyModifiers::CONTROL)
                    || k.modifiers.contains(KeyModifiers::ALT))
                    && crate::fmt::plain(c) =>
            {
                input.text.push(c);
                self.sync_filter();
            }
            _ => {}
        }
    }

    /// The filter follows what is typed.
    fn sync_filter(&mut self) {
        if let Some(Input {
            prompt: Prompt::Filter,
            text,
        }) = &self.input
        {
            let text = text.clone();
            self.set_filter(text);
            tabs::filtered(self);
        }
    }
}

/// A press of `code`: what a click or the wheel does is what that key does.
fn synth(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

/// Test helpers shared with the views' tests.
#[cfg(test)]
pub mod tests_support {
    use super::*;
    use crate::data::tests::{LOG, env_in};
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    pub fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    pub fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            app.key(press(KeyCode::Char(c)));
        }
    }

    /// An app over a temp folder holding `config` and `log`, with a snapshot read from them at
    /// 2026-12-10T12:00:00Z.
    pub fn app_with(config: &str, log: &str) -> (tempfile::TempDir, App) {
        let (dir, env) = env_in(config);
        std::fs::write(dir.path().join("log.jsonl"), log).unwrap();
        let snap = Loader::quiet().load(&env, (env.now)());
        let (tx, _rx) = std::sync::mpsc::channel();
        (dir, App::new(env, snap, tx))
    }

    /// As [`app_with`], with the files of a user catalog folder written first.
    pub fn app_with_catalog(
        config: &str,
        log: &str,
        catalog: &[(&str, &str)],
    ) -> (tempfile::TempDir, App) {
        let (dir, env) = env_in(config);
        std::fs::write(dir.path().join("log.jsonl"), log).unwrap();
        std::fs::create_dir(dir.path().join("catalog")).unwrap();
        for (name, text) in catalog {
            std::fs::write(dir.path().join("catalog").join(name), text).unwrap();
        }
        let snap = Loader::quiet().load(&env, (env.now)());
        let (tx, _rx) = std::sync::mpsc::channel();
        (dir, App::new(env, snap, tx))
    }

    pub const CONFIG: &str = r#"{
  "method": "extension",
  "allow": ["grafana.example.com", "*.example.org"],
  "sites": {
    "grafana": { "url": "https://grafana.example.com", "method": "cookies", "browser": "brave" },
    "wiki": { "url": "https://wiki.example.com" }
  }
}
"#;

    pub fn app() -> (tempfile::TempDir, App) {
        app_with(CONFIG, LOG)
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::*;
    use super::*;

    #[test]
    fn numbers_and_tab_keys_switch_tabs_and_q_quits() {
        let (_dir, mut a) = app();
        assert_eq!(a.tab, Tab::Services);
        a.key(press(KeyCode::Char('3')));
        assert_eq!(a.tab, Tab::Log);
        a.key(press(KeyCode::Tab));
        assert_eq!(a.tab, Tab::Health);
        // Tab wraps round the whole bar, and Shift-Tab goes back.
        for _ in 0..Tab::ALL.len() {
            a.key(press(KeyCode::Tab));
        }
        assert_eq!(a.tab, Tab::Health);
        a.key(press(KeyCode::BackTab));
        assert_eq!(a.tab, Tab::Log);
        // A number past the last tab does nothing.
        a.key(press(KeyCode::Char('9')));
        assert_eq!(a.tab, Tab::Log);
        a.key(press(KeyCode::Char('q')));
        assert!(a.quit);
    }

    #[test]
    fn ctrl_c_quits_even_in_a_prompt_and_help_takes_any_key_to_close() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('?')));
        assert!(a.help);
        a.key(press(KeyCode::Char('x')));
        assert!(!a.help && !a.quit);
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('/')));
        assert!(a.input.is_some());
        let mut c = press(KeyCode::Char('c'));
        c.modifiers = KeyModifiers::CONTROL;
        a.key(c);
        assert!(a.quit);
    }

    #[test]
    fn a_filter_follows_what_is_typed_and_escape_drops_it() {
        let (_dir, mut a) = app();
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "grafana");
        assert_eq!(a.log.filter, "grafana");
        // The keys of the tab are text while typing.
        assert!(!a.quit);
        a.key(press(KeyCode::Backspace));
        assert_eq!(a.log.filter, "grafan");
        a.key(press(KeyCode::Enter));
        assert!(a.input.is_none() && a.log.filter == "grafan");
        a.key(press(KeyCode::Char('/')));
        a.key(press(KeyCode::Esc));
        assert!(a.input.is_none() && a.log.filter.is_empty());
        // Health filters its checks and its report too.
        a.key(press(KeyCode::Char('4')));
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "allow");
        assert_eq!(a.health.filter, "allow");
        let shown = crate::tabs::health::checks(&a).len();
        assert!((1..a.snap.checks.len()).contains(&shown), "{shown}");
        a.key(press(KeyCode::Esc));
        assert!(a.input.is_none() && a.health.filter.is_empty());
    }

    #[test]
    fn every_tab_filters_counts_what_matches_and_esc_drops_the_filter_in_the_prompt_and_after_it() {
        let (_d, mut a) = app();
        for (i, tab) in Tab::ALL.iter().enumerate() {
            a.key(press(KeyCode::Char(char::from(b'1' + i as u8))));
            assert_eq!(a.tab, *tab);
            let (all, total) = tabs::counts(&a);
            assert_eq!(all, total, "{tab:?}: nothing is filtered yet");
            assert!(total > 0, "{tab:?}");
            a.key(press(KeyCode::Char('/')));
            assert!(a.input.is_some(), "{tab:?}: `/` opens the prompt");
            typed(&mut a, "zzqqxx");
            assert_eq!(tabs::counts(&a).0, 0, "{tab:?}");
            let footer = crate::view::screen(&a, 100, 30, &crate::theme::Theme::new(true, true));
            let last = footer.lines().last().unwrap();
            assert!(
                last.contains("Filter: zzqqxx") && last.contains(&format!("0 of {total}")),
                "{tab:?}: {last}"
            );
            // Enter keeps it; Esc outside the prompt drops it.
            a.key(press(KeyCode::Enter));
            assert!(a.input.is_none() && a.filter() == "zzqqxx");
            a.key(press(KeyCode::Esc));
            assert!(a.filter().is_empty(), "{tab:?}");
            assert_eq!(tabs::counts(&a).0, total);
            // Esc in the prompt drops it as well.
            a.key(press(KeyCode::Char('/')));
            typed(&mut a, "zz");
            a.key(press(KeyCode::Esc));
            assert!(a.input.is_none() && a.filter().is_empty(), "{tab:?}");
        }
    }

    #[test]
    fn what_is_typed_or_pasted_into_a_filter_is_text_and_shows_escaped() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "a\u{1b}b\u{202e}c\u{7}d");
        assert_eq!(a.input.as_ref().unwrap().text, "abcd");
        a.paste("e\u{1b}[2Jf\u{2066}g\nline two");
        assert_eq!(a.input.as_ref().unwrap().text, "abcde[2Jfg");
        // A word that is in no line leaves nothing, and the screen shows what was typed.
        let screen = crate::view::screen(&a, 100, 30, &crate::theme::Theme::new(true, true));
        assert!(!screen.chars().any(|c| c.is_control() && c != '\n'));
        assert!(screen.contains("No line matches"), "{screen}");
    }

    #[test]
    fn an_esc_in_the_log_closes_the_line_before_it_drops_the_filter() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('/')));
        typed(&mut a, "example");
        a.key(press(KeyCode::Enter));
        a.key(press(KeyCode::Enter));
        assert!(a.log.detail);
        a.key(press(KeyCode::Esc));
        assert!(!a.log.detail && a.log.filter == "example");
        a.key(press(KeyCode::Esc));
        assert!(a.log.filter.is_empty());
    }

    #[test]
    fn a_cursor_stays_inside_its_list() {
        assert_eq!(Nav::Down.apply(2, 3), 2);
        assert_eq!(Nav::Up.apply(0, 3), 0);
        assert_eq!(Nav::PageDown.apply(0, 30), 10);
        assert_eq!(Nav::Bottom.apply(0, 30), 29);
        assert_eq!(Nav::Top.apply(7, 30), 0);
        assert_eq!(Nav::Down.apply(0, 0), 0);
    }
}

/// The mouse does what the keys do, through the same functions, on the places the last frame drew.
#[cfg(test)]
mod mouse_tests {
    use super::tests_support::*;
    use super::*;
    use crate::theme::Theme;
    use crate::view::screen;
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};

    fn event(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn click(a: &mut App, x: u16, y: u16) {
        a.mouse(event(MouseEventKind::Down(MouseButton::Left), x, y));
    }

    /// Draws the app, so that the places of its parts are known, and returns the screen.
    fn draw(a: &App) -> String {
        screen(a, 120, 40, &Theme::new(true, true))
    }

    /// The middle of the first row of the open tab's list that is item `i`.
    fn row(a: &App, i: usize) -> (u16, u16) {
        let hits = a.hits.borrow();
        let (r, _) = hits
            .rows
            .iter()
            .find(|(_, item)| *item == i)
            .expect("a row");
        (r.x + 3, r.y)
    }

    fn log_tab() -> (tempfile::TempDir, App) {
        let (d, mut a) = app();
        a.key(press(KeyCode::Char('3')));
        draw(&a);
        (d, a)
    }

    #[test]
    fn a_click_on_a_tab_opens_it_and_one_on_a_key_of_the_footer_presses_it() {
        let (_d, mut a) = app();
        draw(&a);
        let (rect, _) = *a
            .hits
            .borrow()
            .tabs
            .iter()
            .find(|(_, t)| *t == Tab::Sites)
            .unwrap();
        click(&mut a, rect.x + 2, rect.y);
        assert_eq!(a.tab, Tab::Sites);
        // Health runs its check when it is opened, as with the key.
        let (rect, _) = *a
            .hits
            .borrow()
            .tabs
            .iter()
            .find(|(_, t)| *t == Tab::Health)
            .unwrap();
        click(&mut a, rect.x, rect.y);
        assert_eq!(a.tab, Tab::Health);
        assert!(a.health.ran);
        // The footer of Services has `w`: a click on it is the key.
        a.tab = Tab::Services;
        draw(&a);
        let window = a.services.window;
        let (rect, _) = *a
            .hits
            .borrow()
            .keys
            .iter()
            .find(|(_, k)| *k == KeyCode::Char('w'))
            .unwrap();
        click(&mut a, rect.x + 1, rect.y);
        assert_ne!(a.services.window, window);
    }

    #[test]
    fn a_click_on_a_row_moves_the_cursor_there_and_a_second_click_on_it_is_enter() {
        let (_d, mut a) = log_tab();
        let (x, y) = row(&a, 3);
        click(&mut a, x, y);
        assert_eq!(a.log.sel, 3);
        // Off the newest line the log is paused, as when the keys move the cursor.
        assert!(!a.log.follow && !a.log.detail);
        draw(&a);
        click(&mut a, x, y);
        assert!(a.log.detail, "a click on the row the cursor is on is Enter");
        // A click on the border, on the heading, or on nothing does nothing.
        let sel = a.log.sel;
        draw(&a);
        for (x, y) in [(0, 0), (0, 4), (119, 39), (50, 2)] {
            click(&mut a, x, y);
        }
        assert_eq!(a.log.sel, sel);
    }

    #[test]
    fn the_wheel_moves_three_rows_like_the_keys_do_and_scrolls_a_list_of_values() {
        let (_d, mut a) = log_tab();
        a.mouse(event(MouseEventKind::ScrollDown, 10, 10));
        assert_eq!(a.log.sel, 3);
        a.mouse(event(MouseEventKind::ScrollUp, 10, 10));
        assert_eq!(a.log.sel, 0);
        assert!(a.log.follow);
        // A list of values: the wheel moves in it, and nothing is written.
        a.key(press(KeyCode::Char('5')));
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        // `ask` is a choice; the row above it, `allow`, is a list.
        a.key(press(KeyCode::Down));
        a.key(press(KeyCode::Enter));
        assert!(a.pick.is_some());
        a.mouse(event(MouseEventKind::ScrollDown, 10, 10));
        assert!(a.pick.as_ref().is_some_and(|p| p.sel > 0));
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }

    #[test]
    fn a_list_of_values_is_chosen_with_a_click_and_written_with_a_second_one() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        a.sites.sel = 1; // the `wiki` site, which has no method of its own
        a.key(press(KeyCode::Char('m')));
        assert!(a.pick.is_some());
        draw(&a);
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        let (rect, line) = a.hits.borrow().pick_rows[1];
        assert_eq!(line, 1);
        click(&mut a, rect.x + 2, rect.y);
        assert_eq!(a.pick.as_ref().unwrap().sel, 1);
        assert_eq!(
            std::fs::read_to_string(&a.env.config).unwrap(),
            before,
            "choosing writes nothing"
        );
        draw(&a);
        click(&mut a, rect.x + 2, rect.y);
        assert!(a.pick.is_none());
        assert_ne!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // A click outside the list closes it and writes nothing.
        let written = std::fs::read_to_string(&a.env.config).unwrap();
        a.key(press(KeyCode::Char('m')));
        draw(&a);
        click(&mut a, 0, 0);
        assert!(a.pick.is_none());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), written);
    }

    #[test]
    fn a_double_click_on_a_list_never_writes_the_line_the_cursor_started_on() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('5')));
        // `ask` is not in the file: its list starts on the line of what is in effect, which is
        // not something the person pointed at.
        crate::tabs::select(&mut a, 1);
        a.key(press(KeyCode::Enter));
        let start = a.pick.as_ref().expect("a list of values").sel;
        assert_eq!(a.pick.as_ref().unwrap().clicked, None);
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        draw(&a);
        let rows = a.hits.borrow().pick_rows.clone();
        let (rect, line) = rows[start];
        assert_eq!(line, start);
        // The first click of a pair only chooses.
        click(&mut a, rect.x + 2, rect.y);
        assert!(a.pick.is_some(), "the first click keeps the list open");
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // A click on another line chooses that one, and the one on the first again, afresh.
        let other = (start + 1) % rows.len();
        click(&mut a, rows[other].0.x + 2, rows[other].0.y);
        click(&mut a, rect.x + 2, rect.y);
        assert!(a.pick.is_some());
        assert_eq!(a.pick.as_ref().map(|p| p.sel), Some(start));
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // The second click on the same line writes it.
        click(&mut a, rect.x + 2, rect.y);
        assert!(a.pick.is_none());
    }

    /// A click on a key of the footer asks, lists or opens a prompt, as the key does: no click writes
    /// a file by itself, on any tab and with any key the footer shows.
    #[test]
    fn no_key_of_the_footer_writes_a_file_when_it_is_clicked() {
        let (dir, mut a) = app();
        let files = |dir: &tempfile::TempDir| -> Vec<(String, Vec<u8>)> {
            let mut all: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.path().is_file())
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        std::fs::read(e.path()).unwrap(),
                    )
                })
                .collect();
            all.sort();
            all
        };
        let before = files(&dir);
        for (i, tab) in Tab::ALL.iter().enumerate() {
            a.key(press(KeyCode::Char(char::from(b'1' + i as u8))));
            // Each row of the tab, so that the keys have something under the cursor.
            for row in 0..4 {
                crate::tabs::select(&mut a, row);
                a.toast = None;
                draw(&a);
                let keys: Vec<_> = a.hits.borrow().keys.iter().map(|(r, k)| (*r, *k)).collect();
                assert!(!keys.is_empty(), "{tab:?} row {row}\n{}", draw(&a));
                for (rect, _) in keys {
                    // Whatever the click opens is closed again by the next one.
                    click(&mut a, rect.x + 1, rect.y);
                    a.key(press(KeyCode::Esc));
                    a.confirm = None;
                    a.pick = None;
                    a.input = None;
                    a.help = false;
                    a.toast = None;
                    draw(&a);
                    assert_eq!(
                        files(&dir),
                        before,
                        "{tab:?}: a click on a key wrote a file"
                    );
                    // `Tab` and the numbers are keys of the footer too.
                    a.tab = *tab;
                }
            }
        }
        // `d` unsets a key at once, so its label is not a button.
        a.key(press(KeyCode::Char('5')));
        draw(&a);
        assert!(
            !a.hits
                .borrow()
                .keys
                .iter()
                .any(|(_, k)| *k == KeyCode::Char('d'))
        );
    }

    #[test]
    fn a_click_never_answers_yes_and_never_leaves_a_prompt() {
        let (_d, mut a) = app();
        a.key(press(KeyCode::Char('2')));
        a.sites.sel = crate::tabs::sites::items(&a)
            .iter()
            .position(|i| matches!(i, crate::tabs::sites::Item::Allow(_)))
            .unwrap();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        // The `x` of the footer asks; it does not remove.
        draw(&a);
        let (rect, _) = *a
            .hits
            .borrow()
            .keys
            .iter()
            .find(|(_, k)| *k == KeyCode::Char('x'))
            .unwrap();
        click(&mut a, rect.x + 1, rect.y);
        assert!(a.confirm.is_some());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // Any click says no.
        click(&mut a, 10, 10);
        assert!(a.confirm.is_none());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // A prompt stays open: a click is not what ends it.
        a.key(press(KeyCode::Char('a')));
        typed(&mut a, "wiki.example.com");
        draw(&a);
        click(&mut a, 10, 5);
        assert_eq!(
            a.input.as_ref().map(|i| i.text.as_str()),
            Some("wiki.example.com")
        );
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }

    #[test]
    fn m_gives_the_mouse_to_the_terminal_and_the_help_scrolls_and_closes() {
        let (_d, mut a) = log_tab();
        let (x, y) = row(&a, 2);
        a.key(press(KeyCode::Char('M')));
        assert!(!a.mouse);
        click(&mut a, x, y);
        a.mouse(event(MouseEventKind::ScrollDown, 10, 10));
        assert_eq!(a.log.sel, 0, "the mouse is the terminal's");
        a.key(press(KeyCode::Char('M')));
        assert!(a.mouse);
        // The help on a screen too short for it scrolls with the wheel and the keys.
        a.key(press(KeyCode::Char('?')));
        screen(&a, 60, 16, &Theme::new(true, true));
        assert!(a.hits.borrow().help_max > 0);
        a.mouse(event(MouseEventKind::ScrollDown, 10, 10));
        assert_eq!(a.help_scroll, 3);
        a.key(press(KeyCode::Down));
        assert_eq!(a.help_scroll, 4);
        a.key(press(KeyCode::End));
        assert_eq!(a.help_scroll, a.hits.borrow().help_max);
        let end = screen(&a, 60, 16, &Theme::new(true, true));
        assert!(end.contains("It reads ssoxy's own files"), "{end}");
        a.key(press(KeyCode::Home));
        assert_eq!(a.help_scroll, 0);
        assert!(a.help);
        click(&mut a, 10, 10);
        assert!(!a.help);
    }
}
