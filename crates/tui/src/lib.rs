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
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use state::{App, Msg};
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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

/// Set by SIGINT, SIGTERM and SIGHUP (Unix), and by Ctrl-Break and the closing of the console
/// (Windows): the loop closes the dashboard, which puts the terminal back. A kill that cannot be
/// caught (SIGKILL, the task manager) leaves the mouse reporting on: the docs page says how to
/// turn it off.
static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
fn stop_on_signals() {
    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic, which a signal handler may do.
        unsafe { libc::signal(signal, on_signal as *const () as libc::sighandler_t) };
    }
}

#[cfg(windows)]
fn stop_on_signals() {
    // Declared here so that the dashboard needs no crate for the one call.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
        STOP.store(true, Ordering::Relaxed);
        // Handled: the loop ends within 200 ms and puts the console back. Closing the console
        // gives the process a few seconds.
        1
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
}

#[cfg(not(any(unix, windows)))]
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
    Ok(without_moves(batch))
}

/// `events` without the moves of the mouse: capture reports every one, and none does anything.
fn without_moves(mut events: Vec<Event>) -> Vec<Event> {
    events.retain(|e| !matches!(e, Event::Mouse(m) if m.kind == MouseEventKind::Moved));
    events
}

/// Fewer key presses than this in one read are typing; as many or more, all of text, are a paste
/// that arrived as keys (a terminal without bracketed paste, such as the Windows console).
const PASTE_KEYS: usize = 8;

/// `events`, with a run of typed characters and Enters that is too long to be typing made one
/// `Paste`: it must not act as keys, where `m` and `b` change the config. Only key presses count
/// for that: the mouse, a resize, the focus and the release of a key may come among them, and are
/// not what was typed.
fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let text = |e: &Event| match e {
        Event::Key(k)
            // Neither, or both: Ctrl with Alt is AltGr, and what it types was pasted too.
            if k.kind == KeyEventKind::Press
                && k.modifiers.contains(KeyModifiers::CONTROL)
                    == k.modifiers.contains(KeyModifiers::ALT) =>
        {
            match k.code {
                KeyCode::Char(c) => Some(Some(c)),
                KeyCode::Enter => Some(Some('\n')),
                _ => None,
            }
        }
        Event::Key(k) if k.kind != KeyEventKind::Press => Some(None),
        Event::Key(_) => None,
        Event::Paste(_) => None,
        _ => Some(None),
    };
    let chars: Option<Vec<Option<char>>> = events.iter().map(text).collect();
    match chars {
        Some(chars) => {
            let chars: String = chars.into_iter().flatten().collect();
            match chars.chars().count() >= PASTE_KEYS {
                true => vec![Event::Paste(chars)],
                false => events,
            }
        }
        None => events,
    }
}

/// What a batch of events changed, and the drawing of the screen the next click is aimed at: a
/// click is resolved against the screen the person saw, so the screen is drawn again before a
/// mouse event that follows another event of the batch.
fn apply(
    app: &mut App,
    events: Vec<Event>,
    draw: &mut dyn FnMut(&App) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    let any = !events.is_empty();
    let mut stale = false;
    for event in events {
        if stale && matches!(event, Event::Mouse(_)) {
            draw(app)?;
        }
        handle(app, event);
        stale = true;
    }
    Ok(any)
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
    // One loader, and so one copy of the log in memory: the worker reads with it every second, and
    // the dashboard reads with it after a change of its own.
    let loader = Arc::new(Mutex::new(Loader::default()));
    let first = state::lock(&loader).load(&env, (env.now)());
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(env.clone(), first, tx.clone());
    app.share(loader.clone());
    let done = Arc::new(AtomicBool::new(false));
    let worker = {
        let done = done.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(1000));
                if done.load(Ordering::Relaxed) {
                    return;
                }
                let snap = state::lock(&loader).load(&env, (env.now)());
                if tx.send(Msg::Snapshot(Box::new(snap))).is_err() {
                    return;
                }
            }
        })
    };
    let theme = theme::Theme::detect();
    let result = (|| -> std::io::Result<()> {
        // The screen is drawn again when something changed: a key, a click, a resize, or a
        // snapshot that came in. Nothing else (the mouse moving, a timeout) redraws it.
        let mut dirty = true;
        while !app.quit && !STOP.load(Ordering::Relaxed) {
            if dirty {
                terminal.draw(|f| view::draw(f, &app, &theme))?;
                dirty = false;
            }
            let events = coalesce(read_events()?);
            dirty |= apply(&mut app, events, &mut |app| {
                terminal.draw(|f| view::draw(f, app, &theme)).map(|_| ())
            })?;
            // `M` gives the mouse to the terminal, for selecting text, and takes it back. Failing
            // to is not worth ending the dashboard for, as at the start.
            if app.mouse != captured {
                captured = app.mouse;
                let _ = match captured {
                    true => {
                        ratatui::crossterm::execute!(std::io::stdout(), event::EnableMouseCapture)
                    }
                    false => {
                        ratatui::crossterm::execute!(std::io::stdout(), event::DisableMouseCapture)
                    }
                };
            }
            while let Ok(m) = rx.try_recv() {
                app.msg(m);
                dirty = true;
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

    /// Windows reports AltGr, which types `\ @ { |` and more on German and other layouts, as Ctrl
    /// and Alt together, in typing and in the keys its console makes of a paste.
    #[test]
    fn what_altgr_types_is_text_in_a_prompt_and_in_a_paste() {
        let with = |c, modifiers| Event::Key(KeyEvent::new(KeyCode::Char(c), modifiers));
        let altgr = |c| with(c, KeyModifiers::CONTROL | KeyModifiers::ALT);
        let (_d, mut a) = app();
        handle(&mut a, key(KeyCode::Char('/'), KeyEventKind::Press));
        for c in r"\@{|}".chars() {
            handle(&mut a, altgr(c));
        }
        // Ctrl alone is still a chord, not text.
        handle(&mut a, with('x', KeyModifiers::CONTROL));
        assert_eq!(a.input.as_ref().map(|i| i.text.as_str()), Some(r"\@{|}"));
        // A paste that holds such a character is still a paste: taken as keys, its other
        // characters would be commands.
        let burst = "mbq@mbqmb".chars().map(|c| match c {
            '@' => altgr(c),
            c => with(c, KeyModifiers::NONE),
        });
        assert!(matches!(
            coalesce(burst.collect()).as_slice(),
            [Event::Paste(_)]
        ));
    }

    fn mouse_event(kind: MouseEventKind, x: u16, y: u16) -> Event {
        Event::Mouse(ratatui::crossterm::event::MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn moves_of_the_mouse_and_other_events_do_not_break_a_paste_and_the_moves_are_dropped() {
        let moved = || mouse_event(MouseEventKind::Moved, 5, 5);
        let mut burst: Vec<Event> = Vec::new();
        for c in "wiki.example.com".chars() {
            burst.push(key(KeyCode::Char(c), KeyEventKind::Press));
            burst.push(moved());
            burst.push(key(KeyCode::Char(c), KeyEventKind::Release));
        }
        burst.push(Event::Resize(80, 24));
        burst.push(key(KeyCode::Enter, KeyEventKind::Press));
        burst.extend(
            "mbxyq"
                .chars()
                .map(|c| key(KeyCode::Char(c), KeyEventKind::Press)),
        );
        let burst = without_moves(burst);
        assert!(!burst.iter().any(|e| matches!(e, Event::Mouse(_))));
        match coalesce(burst).as_slice() {
            [Event::Paste(text)] => assert_eq!(text, "wiki.example.com\nmbxyq"),
            other => panic!("{} events", other.len()),
        }
        // Even with a click in it the keys are a paste: they do not act as commands.
        let mut with_click: Vec<Event> = "mbxyqmbxyq"
            .chars()
            .map(|c| key(KeyCode::Char(c), KeyEventKind::Press))
            .collect();
        with_click.insert(
            3,
            mouse_event(
                MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left),
                1,
                1,
            ),
        );
        assert!(matches!(coalesce(with_click).as_slice(), [Event::Paste(_)]));
        // Typing is still typing, with moves between the keys.
        let typing = without_moves(vec![
            key(KeyCode::Char('a'), KeyEventKind::Press),
            moved(),
            key(KeyCode::Char('b'), KeyEventKind::Press),
        ]);
        assert_eq!(coalesce(typing).len(), 2);
    }

    #[test]
    fn a_batch_with_a_paste_of_commands_changes_nothing_and_a_batch_of_moves_is_not_a_change() {
        let (_d, mut a) = app();
        let before = std::fs::read_to_string(&a.env.config).unwrap();
        a.key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        let mut burst: Vec<Event> = Vec::new();
        for c in "wiki.example.com".chars() {
            burst.push(mouse_event(MouseEventKind::Moved, 3, 3));
            burst.push(key(KeyCode::Char(c), KeyEventKind::Press));
        }
        burst.push(key(KeyCode::Enter, KeyEventKind::Press));
        burst.extend(
            "mbxyq"
                .chars()
                .map(|c| key(KeyCode::Char(c), KeyEventKind::Press)),
        );
        let events = coalesce(without_moves(burst));
        let changed = apply(&mut a, events, &mut |_| Ok(())).unwrap();
        assert!(changed && !a.quit && a.input.is_none() && a.pick.is_none() && a.confirm.is_none());
        assert_eq!(std::fs::read_to_string(&a.env.config).unwrap(), before);
        // Only moves: nothing to redraw for.
        let events = without_moves(vec![mouse_event(MouseEventKind::Moved, 1, 1); 5]);
        assert!(!apply(&mut a, events, &mut |_| panic!("no draw")).unwrap());
    }

    #[test]
    fn a_click_that_follows_another_event_is_aimed_at_the_screen_drawn_after_it() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::MouseButton;
        let (_d, mut a) = app();
        let theme = theme::Theme::new(true, true);
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        terminal.draw(|f| view::draw(f, &a, &theme)).unwrap();
        // A click on the tab bar's `3 Log` and then, in the same batch, one on the row that is the
        // Log tab's second line: that row does not exist on the Services screen drawn first.
        let log_tab = a
            .hits
            .borrow()
            .tabs
            .iter()
            .find(|(_, t)| *t == Tab::Log)
            .map(|(r, _)| *r)
            .unwrap();
        let first = mouse_event(
            MouseEventKind::Down(MouseButton::Left),
            log_tab.x + 1,
            log_tab.y,
        );
        let row = {
            let mut b = App::new(a.env.clone(), a.snap.clone(), std::sync::mpsc::channel().0);
            b.tab = Tab::Log;
            let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
            t.draw(|f| view::draw(f, &b, &theme)).unwrap();
            let hits = b.hits.borrow();
            hits.rows
                .iter()
                .find(|(_, i)| *i == 2)
                .map(|(r, _)| *r)
                .unwrap()
        };
        let second = mouse_event(MouseEventKind::Down(MouseButton::Left), row.x + 3, row.y);
        let mut draws = 0;
        apply(&mut a, vec![first, second], &mut |app| {
            draws += 1;
            terminal.draw(|f| view::draw(f, app, &theme)).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(draws, 1);
        assert_eq!(a.tab, Tab::Log);
        assert_eq!(a.log.sel, 2, "the click was aimed at the Log screen");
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
