//! The terminal dashboard `ssoxy` opens with no command, when stdin and stdout are terminals
//! (ADR 0051): what is in use now, the sites and the allow list, the log, and the health checks.
//! In a pipe or a script `ssoxy` prints its help as before, and `ssoxy tui` without a terminal is a
//! usage error, so an agent never gets it.
//!
//! The split follows the application pattern of ratatui (state, update, view): [`data`] builds a
//! `Snapshot` from files, [`state`] turns keys into changes, [`view`] draws and changes nothing,
//! and [`tabs`] has one module for each tab with those three parts. [`edit`] is the only place
//! that writes.
mod child;
mod data;
mod edit;
mod fields;
mod fmt;
mod keys;
mod logcache;
mod state;
mod tabs;
mod theme;
mod view;

use anyhow::Result;
use data::{Env, Loader};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use state::{App, Msg};
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// How the dashboard ended.
pub enum Opened {
    /// It opened and was closed.
    Closed,
    /// It could not open here, and why. `ssoxy` with no command goes on to print its help, and
    /// `ssoxy tui` fails with a usage error.
    NoTerminal(String),
}

/// Whether stdin and stdout are terminals: the only case the dashboard opens in.
pub fn interactive() -> bool {
    refusal(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    )
    .is_none()
}

/// Why the dashboard does not open when stdin or stdout is not a terminal, or `None` when it may.
pub fn refusal(stdin_tty: bool, stdout_tty: bool) -> Option<String> {
    (!(stdin_tty && stdout_tty)).then(|| {
        "the dashboard needs a terminal on stdin and stdout; it is for a person. For a script or an \
         agent, `ssoxy --help` lists the commands, and each prints data with --json"
            .to_owned()
    })
}

/// What to say when the terminal can't be put in raw mode although `is_terminal` said it is one:
/// on Windows std counts the pseudo-terminals of MSYS and Cygwin (Git Bash's mintty) as terminals,
/// and the console calls crossterm needs fail on them.
fn raw_mode_failed(e: &std::io::Error) -> String {
    format!(
        "the terminal can't be used for the dashboard ({e}). In Git Bash (mintty) run it through \
         `winpty`, or use Windows Terminal or `cmd`/PowerShell"
    )
}

/// Set by SIGTERM and SIGHUP (Unix): the loop closes the dashboard, which puts the terminal back.
static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
fn stop_on_signals() {
    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic, which a signal handler may do.
        unsafe { libc::signal(signal, on_signal as *const () as libc::sighandler_t) };
    }
}

#[cfg(not(unix))]
fn stop_on_signals() {}

/// Reads what the terminal has ready: waits up to 200 ms for the first event, then takes the rest
/// that are already there.
fn read_events() -> std::io::Result<Vec<Event>> {
    if !event::poll(Duration::from_millis(200))? {
        return Ok(Vec::new());
    }
    let mut batch = vec![event::read()?];
    while batch.len() < 4096 && event::poll(Duration::ZERO)? {
        batch.push(event::read()?);
    }
    Ok(batch)
}

/// Fewer key presses than this in one read are typing; as many or more, all of text, are a paste
/// that arrived as keys (a terminal without bracketed paste, such as the Windows console).
const PASTE_KEYS: usize = 8;

/// `events`, with a run of typed characters and Enters that is too long to be typing made one
/// `Paste`: it must not act as keys, where `m` and `b` change the config.
fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let text = |e: &Event| match e {
        Event::Key(k)
            if k.kind == KeyEventKind::Press
                && !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            match k.code {
                KeyCode::Char(c) => Some(c),
                KeyCode::Enter => Some('\n'),
                _ => None,
            }
        }
        _ => None,
    };
    let chars: Option<String> = events.iter().map(text).collect();
    match chars {
        Some(chars) if events.len() >= PASTE_KEYS => vec![Event::Paste(chars)],
        _ => events,
    }
}

/// What the dashboard does with one event: a key press is a key (Windows also reports the release
/// and repeat of a key, which are not), a paste goes to the prompt that is open, and a resize
/// redraws, which the loop does anyway.
fn handle(app: &mut App, event: Event) {
    match event {
        Event::Key(k) if k.kind == KeyEventKind::Press => app.key(k),
        Event::Paste(text) => app.paste(&text),
        Event::Mouse(m) => app.mouse(m),
        _ => {}
    }
}

/// Opens the dashboard and returns when it is closed.
pub fn run(cli: fn() -> clap::Command) -> Result<Opened> {
    if let Some(why) = refusal(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        return Ok(Opened::NoTerminal(why));
    }
    let env = Env::real(cli)?;
    // `try_init` starts the alternate screen and raw mode, and installs the panic hook that puts
    // the terminal back; `restore` puts it back when the loop ends.
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(e) => {
            ratatui::restore();
            return Ok(Opened::NoTerminal(raw_mode_failed(&e)));
        }
    };
    // Not every terminal has it: the burst of keys of a paste is caught in `coalesce`.
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste);
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::EnableMouseCapture);
    // `ratatui` puts the screen back when the dashboard panics, but not the mouse and the paste.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = ratatui::crossterm::execute!(
            std::io::stdout(),
            event::DisableMouseCapture,
            event::DisableBracketedPaste
        );
        hook(info);
    }));
    let mut captured = true;
    stop_on_signals();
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
    let result = (|| -> std::io::Result<()> {
        while !app.quit && !STOP.load(Ordering::Relaxed) {
            terminal.draw(|f| view::draw(f, &app, &theme))?;
            for event in coalesce(read_events()?) {
                handle(&mut app, event);
            }
            // `M` gives the mouse to the terminal, for selecting text, and takes it back.
            if app.mouse != captured {
                captured = app.mouse;
                match captured {
                    true => {
                        ratatui::crossterm::execute!(std::io::stdout(), event::EnableMouseCapture)
                    }
                    false => {
                        ratatui::crossterm::execute!(std::io::stdout(), event::DisableMouseCapture)
                    }
                }?;
            }
            while let Ok(m) = rx.try_recv() {
                app.msg(m);
            }
        }
        Ok(())
    })();
    done.store(true, Ordering::Relaxed);
    tabs::health::stop(&mut app);
    tabs::extension::stop(&mut app);
    drop(worker);
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        event::DisableMouseCapture,
        event::DisableBracketedPaste
    );
    ratatui::restore();
    ssoxy_core::release_stderr();
    result?;
    Ok(Opened::Closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use crate::tabs::Tab;
    use ratatui::crossterm::event::KeyCode;

    use ratatui::crossterm::event::{KeyEvent, KeyEventState};

    fn key(code: KeyCode, kind: KeyEventKind) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        })
    }

    #[test]
    fn it_opens_only_with_a_terminal_on_both_ends() {
        assert!(refusal(true, true).is_none());
        for (i, o) in [(false, true), (true, false), (false, false)] {
            let why = refusal(i, o).expect("a refusal");
            assert!(
                why.contains("needs a terminal") && why.contains("ssoxy --help"),
                "{why}"
            );
        }
        let e = std::io::Error::other("the handle is invalid");
        assert!(raw_mode_failed(&e).contains("winpty"));
    }

    #[test]
    fn releases_and_repeats_are_not_keys_and_a_paste_goes_to_the_prompt_only() {
        let (_d, mut a) = app();
        handle(&mut a, key(KeyCode::Char('2'), KeyEventKind::Release));
        handle(&mut a, key(KeyCode::Char('2'), KeyEventKind::Repeat));
        assert_eq!(a.tab, Tab::Services);
        handle(&mut a, key(KeyCode::Char('2'), KeyEventKind::Press));
        assert_eq!(a.tab, Tab::Sites);
        // A paste with no prompt open does nothing, whatever it holds.
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        handle(&mut a, Event::Paste("m\nb\nq\n".into()));
        assert!(!a.quit && a.input.is_none());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // In the prompt only the first line goes in, and Enter is not pressed for it.
        handle(&mut a, key(KeyCode::Char('a'), KeyEventKind::Press));
        handle(&mut a, Event::Paste("wiki.example.com\nm\nb\x1b[2J".into()));
        assert_eq!(
            a.input.as_ref().map(|i| i.text.as_str()),
            Some("wiki.example.com")
        );
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
    }

    #[test]
    fn a_burst_of_keys_is_a_paste_and_typing_is_not() {
        let typed: Vec<Event> = "wiki"
            .chars()
            .map(|c| key(KeyCode::Char(c), KeyEventKind::Press))
            .collect();
        assert_eq!(coalesce(typed).len(), 4);
        let mut burst: Vec<Event> = "wiki.example.com"
            .chars()
            .map(|c| key(KeyCode::Char(c), KeyEventKind::Press))
            .collect();
        burst.push(key(KeyCode::Enter, KeyEventKind::Press));
        burst.extend(
            "mb".chars()
                .map(|c| key(KeyCode::Char(c), KeyEventKind::Press)),
        );
        match coalesce(burst).as_slice() {
            [Event::Paste(text)] => assert_eq!(text, "wiki.example.com\nmb"),
            other => panic!("{} events", other.len()),
        }
        // A long run with an arrow key in it is not text.
        let mut mixed: Vec<Event> = (0..10)
            .map(|_| key(KeyCode::Char('j'), KeyEventKind::Press))
            .collect();
        mixed.push(key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(coalesce(mixed).len(), 11);
    }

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
