//! The terminal dashboard `ssoxy` opens with no command, when stdin and stdout are terminals
//! (ADR 0051): what is in use now, the sites and the allow list, the log, and the health checks.
//! In a pipe or a script `ssoxy` prints its help as before, and `ssoxy tui` without a terminal is a
//! usage error, so an agent never gets it.
//!
//! The split follows the application pattern of ratatui (state, update, view): [`data`] builds a
//! `Snapshot` from files, [`state`] turns keys into changes, [`view`] draws and changes nothing,
//! and [`tabs`] has one module for each tab with those three parts. [`edit`] is the only place
//! that writes.
mod data;
mod edit;
mod fmt;
mod state;
mod tabs;
mod theme;
mod view;

use anyhow::Result;
use data::{Env, Loader};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use state::{App, Msg};
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Whether stdin and stdout are terminals: the only case the dashboard opens in.
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Opens the dashboard and returns when it is closed. A usage error without a terminal.
pub fn run() -> Result<u8> {
    if !interactive() {
        ssoxy_core::bail_usage!(
            "the dashboard needs a terminal on stdin and stdout; it is for a person. For a script or an \
             agent, `ssoxy --help` lists the commands, and each prints data with --json"
        );
    }
    let env = Env::real()?;
    // A warning written under the dashboard would tear its frame: it is said in the footer.
    ssoxy_core::hold_stderr();
    let mut loader = Loader::default();
    let first = loader.load(&env, (env.now)());
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(env.clone(), first, tx.clone());
    let done = Arc::new(AtomicBool::new(false));
    let worker = {
        let done = done.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(1000));
                if done.load(Ordering::Relaxed) {
                    return;
                }
                let snap = loader.load(&env, (env.now)());
                if tx.send(Msg::Snapshot(Box::new(snap))).is_err() {
                    return;
                }
            }
        })
    };
    let theme = theme::Theme::detect();
    // `run` starts the alternate screen and raw mode, and puts the terminal back, even on a panic.
    let result = ratatui::run(|terminal| -> std::io::Result<()> {
        while !app.quit {
            terminal.draw(|f| view::draw(f, &app, &theme))?;
            if event::poll(Duration::from_millis(200))? {
                // Windows also reports the release and repeat of a key; a resize redraws above.
                if let Event::Key(k) = event::read()?
                    && k.kind == KeyEventKind::Press
                {
                    app.key(k);
                }
            }
            while let Ok(m) = rx.try_recv() {
                app.msg(m);
            }
        }
        Ok(())
    });
    done.store(true, Ordering::Relaxed);
    drop(worker);
    ssoxy_core::release_stderr();
    result?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use crate::tabs::Tab;
    use ratatui::crossterm::event::KeyCode;

    /// Not a test of anything: with `SSOXY_TUI_PREVIEW` set to a file, writes the screen of every
    /// tab, as text, for a person to read (the pull request body and the docs show them), at the
    /// size in `SSOXY_TUI_SIZE` (`WxH`, 100x26 when not set).
    #[test]
    fn preview_frames() {
        let Some(out) = std::env::var_os("SSOXY_TUI_PREVIEW") else {
            return;
        };
        let size = std::env::var("SSOXY_TUI_SIZE").unwrap_or_else(|_| "100x26".into());
        let (w, h) = size.split_once('x').expect("WxH");
        let (w, h): (u16, u16) = (w.parse().unwrap(), h.parse().unwrap());
        let (_d, mut a) = app();
        // What the temp folder would show, in place of its path.
        a.snap.sites.path = "~/.config/ssoxy/config.jsonc".into();
        let folder = _d.path().display().to_string();
        for c in &mut a.snap.checks {
            c.detail = c.detail.replace(
                &format!("{folder}\\config.jsonc"),
                "~/.config/ssoxy/config.jsonc",
            );
            c.detail = c.detail.replace(&folder, "~/.local/share/ssoxy");
        }
        let theme = theme::Theme::new(true, false);
        let mut text = String::new();
        for (i, tab) in Tab::ALL.iter().enumerate() {
            a.key(press(KeyCode::Char(char::from(b'1' + i as u8))));
            text.push_str(&format!(
                "── {} ({w}x{h}) ──\n{}\n\n",
                tab.title(),
                view::screen(&a, w, h, &theme)
            ));
        }
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('e')));
        a.key(press(KeyCode::Enter));
        text.push_str(&format!(
            "── Log, errors only, with the line ({w}x{h}) ──\n{}\n\n",
            view::screen(&a, w.max(130), h, &theme)
        ));
        a.key(press(KeyCode::Char('?')));
        text.push_str(&format!(
            "── Help ({w}x{h}) ──\n{}\n",
            view::screen(&a, w, h, &theme)
        ));
        std::fs::write(out, text).unwrap();
    }
}
