//! The tabs. One module each, with three parts the way the whole dashboard is split (ADR 0051):
//! the data it shows (`Data`, built from files by `load`), the state of its cursor and filter
//! (`State`, changed by `key`), and its drawing (`draw`, which changes nothing).
//!
//! Adding a tab is one module and four lines here:
//!
//! 1. `tabs/<name>.rs` with `Data` + `load`, `State` + `key`, and `draw`;
//! 2. a variant of [`Tab`], in [`Tab::ALL`] and [`Tab::title`];
//! 3. its arms in [`key`] and [`draw`], and its footer keys in [`Tab::keys`];
//! 4. its `Data` as a field of [`crate::data::Snapshot`], built in [`crate::data::Loader::load`],
//!    and its `State` as a field of [`crate::state::App`].
//!
//! `view::tests` draws every tab at several sizes, so a new one is covered by adding it to
//! [`Tab::ALL`].
use crate::state::{App, Confirm};
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;

pub mod health;
pub mod log;
pub mod services;
pub mod sites;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Services,
    Sites,
    Log,
    Health,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Services, Tab::Sites, Tab::Log, Tab::Health];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Services => "Services",
            Tab::Sites => "Sites",
            Tab::Log => "Log",
            Tab::Health => "Health",
        }
    }

    /// The tab `delta` places along, wrapping.
    pub fn at(self, delta: isize) -> Tab {
        let i = Tab::ALL.iter().position(|t| *t == self).unwrap_or(0) as isize;
        Tab::ALL[(i + delta).rem_euclid(Tab::ALL.len() as isize) as usize]
    }

    /// Whether `/` narrows its list.
    pub fn filters(self) -> bool {
        !matches!(self, Tab::Health)
    }

    /// The keys of the tab for the footer and the help, after the ones every tab has.
    pub fn keys(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Tab::Services => services::KEYS,
            Tab::Sites => sites::KEYS,
            Tab::Log => log::KEYS,
            Tab::Health => health::KEYS,
        }
    }
}

/// A key that no shared binding took.
pub fn key(app: &mut App, k: KeyEvent) {
    match app.tab {
        Tab::Services => services::key(app, k),
        Tab::Sites => sites::key(app, k),
        Tab::Log => log::key(app, k),
        Tab::Health => health::key(app, k),
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    match app.tab {
        Tab::Services => services::draw(f, area, app, t),
        Tab::Sites => sites::draw(f, area, app, t),
        Tab::Log => log::draw(f, area, app, t),
        Tab::Health => health::draw(f, area, app, t),
    }
}

/// The tab was just opened: Health runs its check the first time.
pub fn opened(app: &mut App) {
    if app.tab == Tab::Health {
        health::opened(app);
    }
}

/// The filter text changed.
pub fn filtered(app: &mut App) {
    match app.tab {
        Tab::Services => app.services.sel = 0,
        Tab::Sites => app.sites.sel = 0,
        Tab::Log => {
            app.log.sel = 0;
            app.log.sel_key = None;
        }
        Tab::Health => {}
    }
}

/// A host was typed in the allow prompt and confirmed with Enter.
pub fn submitted(app: &mut App, text: &str) {
    sites::add_host(app, text);
}

/// A change waiting for `y` was confirmed.
pub fn confirmed(app: &mut App, what: Confirm) {
    match what {
        Confirm::RemoveHost(host) => sites::remove_host(app, &host),
    }
}

/// What the tab reads and what it changes, for the help.
pub fn about(tab: Tab) -> &'static str {
    match tab {
        Tab::Services => "what is running, the extension, who used ssoxy lately (reads only)",
        Tab::Sites => "the config file's sites and `allow`: changes them like `ssoxy allow`",
        Tab::Log => "log.jsonl, the audit of what ssoxy did (reads only)",
        Tab::Health => "the checks of `ssoxy setup` (reads only)",
    }
}
