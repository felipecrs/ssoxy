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
use crate::state::{App, Confirm, Prompt};
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;

pub mod actions;
pub mod catalog;
pub mod extension;
pub mod health;
pub mod log;
pub mod services;
pub mod settings;
pub mod sites;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Services,
    Sites,
    Log,
    Health,
    Settings,
    Extension,
    Catalog,
    Actions,
}

impl Tab {
    pub const ALL: [Tab; 8] = [
        Tab::Services,
        Tab::Sites,
        Tab::Log,
        Tab::Health,
        Tab::Settings,
        Tab::Extension,
        Tab::Catalog,
        Tab::Actions,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Services => "Services",
            Tab::Sites => "Sites",
            Tab::Log => "Log",
            Tab::Health => "Health",
            Tab::Settings => "Settings",
            Tab::Extension => "Extension",
            Tab::Catalog => "Catalog",
            Tab::Actions => "Actions",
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
            Tab::Settings => settings::KEYS,
            Tab::Extension => extension::KEYS,
            Tab::Catalog => catalog::KEYS,
            Tab::Actions => actions::KEYS,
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
        Tab::Settings => settings::key(app, k),
        Tab::Extension => extension::key(app, k),
        Tab::Catalog => catalog::key(app, k),
        Tab::Actions => actions::key(app, k),
    }
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    match app.tab {
        Tab::Services => services::draw(f, area, app, t),
        Tab::Sites => sites::draw(f, area, app, t),
        Tab::Log => log::draw(f, area, app, t),
        Tab::Health => health::draw(f, area, app, t),
        Tab::Settings => settings::draw(f, area, app, t),
        Tab::Extension => extension::draw(f, area, app, t),
        Tab::Catalog => catalog::draw(f, area, app, t),
        Tab::Actions => actions::draw(f, area, app, t),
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
        Tab::Settings => app.settings.sel = 0,
        Tab::Extension => app.ext.sel = 0,
        Tab::Catalog => app.catalog.sel = 0,
        Tab::Actions => app.actions.sel = 0,
        Tab::Health => {}
    }
}

/// A line was typed in a prompt and confirmed with Enter.
pub fn submitted(app: &mut App, prompt: Prompt, text: &str) {
    match prompt {
        Prompt::AllowHost => sites::add_host(app, text),
        Prompt::Setting => settings::submitted(app, text),
        Prompt::Filter => {}
    }
}

/// A change waiting for `y` was confirmed.
pub fn confirmed(app: &mut App, what: Confirm) {
    match what {
        Confirm::RemoveHost(host) => sites::remove_host(app, &host),
        Confirm::AllowHost { host, .. } => catalog::allow_host(app, &host),
        Confirm::Setup { id, .. } => extension::confirmed(app, "setup", id),
        Confirm::Uninstall { id, .. } => extension::confirmed(app, "uninstall", id),
    }
}

/// What the tab reads and what it changes, for the help.
pub fn about(tab: Tab) -> &'static str {
    match tab {
        Tab::Services => "what is running, the extension, who used ssoxy lately (reads only)",
        Tab::Sites => "the config file's sites and `allow`: changes them like `ssoxy allow`",
        Tab::Log => "log.jsonl, the audit of what ssoxy did (reads only)",
        Tab::Health => "the checks of `ssoxy setup` (reads only)",
        Tab::Catalog => "the sites `ssoxy web` reads, built in and yours; `a` allows a site's host",
        Tab::Actions => {
            "what ssoxy can do on a site, and the command to run it (nothing runs here)"
        }
        Tab::Extension => {
            "each browser's host registration and extension; `i` and `u` run `ssoxy setup` and `ssoxy uninstall`"
        }
        Tab::Settings => {
            "every key of the config file, at the top and for each site: changes them like editing the file"
        }
    }
}
