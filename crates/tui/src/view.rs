//! Drawing: the frame around the tabs (header, tab bar, footer, help) and the helpers the tabs share.
//! It reads the [`App`] and changes nothing, so a test draws it into a buffer and reads the screen
//! (ADR 0051). Every string that came from a file was cleaned when it was loaded.
use crate::state::{App, Prompt};
use crate::tabs::{self, Tab};
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

/// The smallest terminal the tabs are laid out for; a smaller one gets a note, not a broken frame.
pub const MIN: (u16, u16) = (60, 12);

pub fn draw(f: &mut Frame, app: &App, t: &Theme) {
    let area = f.area();
    if area.width < MIN.0 || area.height < MIN.1 {
        let text = format!(
            "ssoxy: the terminal is {}x{}; the dashboard needs at least {}x{}.",
            area.width, area.height, MIN.0, MIN.1
        );
        return f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), area);
    }
    let [head, tabs_bar, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);
    header(f, head, app, t);
    tab_bar(f, tabs_bar, app, t);
    tabs::draw(f, body, app, t);
    footer(f, foot, app, t);
    if let Some(pick) = &app.pick {
        pick_list(f, area, pick, t);
    }
    if let Some(confirm) = &app.confirm {
        question(f, area, &confirm.question(), t);
    }
    if app.help {
        help(f, area, app, t);
    }
}

/// A question in a box in the middle of the screen, wrapped, so that it is read whole at any width.
fn question(f: &mut Frame, area: Rect, text: &str, t: &Theme) {
    let w = area.width.min(72);
    let inner = usize::from(w.saturating_sub(2)).max(1);
    let rows = text.chars().count().div_ceil(inner) as u16 + 1;
    let h = (rows + 2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(crate::fmt::clean(text))
            .wrap(Wrap { trim: true })
            .style(t.warn())
            .block(t.block(" Confirm ")),
        rect,
    );
}

/// The values of a key, in a box in the middle of the screen, with the cursor on one.
fn pick_list(f: &mut Frame, area: Rect, pick: &crate::state::Pick, t: &Theme) {
    let labels: Vec<String> = pick.options.iter().map(crate::state::Pick::label).collect();
    let title = format!(" {} ", crate::fmt::clean(&pick.title));
    let wide = labels
        .iter()
        .map(|l| l.chars().count() + 4)
        .max()
        .unwrap_or(0);
    let w = (wide.max(title.chars().count() + 2) as u16).min(area.width);
    let h = (labels.len() as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    let rows = usize::from(h.saturating_sub(2));
    let from = crate::view::window(pick.sel, labels.len(), rows);
    let lines: Vec<Line> = labels
        .iter()
        .enumerate()
        .skip(from)
        .take(rows)
        .map(|(i, l)| match i == pick.sel {
            true => Line::styled(format!("> {l}"), t.selected()),
            false => Line::raw(format!("  {l}")),
        })
        .collect();
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).block(t.block(title)), rect);
}

fn header(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let version = env!("CARGO_PKG_VERSION");
    let now = app.snap.at.map(crate::fmt::stamp).unwrap_or_default();
    let line = Line::from(vec![
        Span::styled(
            "◆ ssoxy ",
            t.accent().add_modifier(ratatui::style::Modifier::BOLD),
        ),
        Span::styled(format!("{version}  "), t.faint()),
        Span::styled(
            crate::fmt::clip(
                &app.snap.sites.path,
                usize::from(area.width).saturating_sub(40),
            ),
            t.faint(),
        ),
    ]);
    f.render_widget(Paragraph::new(line), area);
    f.render_widget(
        Paragraph::new(Span::styled(format!("{now} UTC"), t.faint())).alignment(Alignment::Right),
        area,
    );
}

fn tab_bar(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    // Every title when they fit; else only the open tab's, and the others as their number.
    let full: usize = Tab::ALL
        .iter()
        .enumerate()
        .map(|(i, tab)| format!(" {} {} ", i + 1, tab.title()).chars().count() + 1)
        .sum();
    let short = usize::from(area.width) < full;
    let mut spans = Vec::new();
    for (i, tab) in Tab::ALL.iter().enumerate() {
        let on = *tab == app.tab;
        let label = match (short, on) {
            (true, false) => format!(" {} ", i + 1),
            _ => format!(" {} {} ", i + 1, tab.title()),
        };
        spans.push(match on {
            true => Span::styled(label, t.selected()),
            false => Span::styled(label, t.faint()),
        });
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn footer(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let line = if let Some(input) = &app.input {
        let what = match input.prompt {
            Prompt::Filter => "Filter",
            Prompt::AllowHost => "Allow host",
            Prompt::Setting => "Value",
        };
        let hint = match input.prompt {
            Prompt::Filter => "Enter keeps it, Esc drops it",
            Prompt::AllowHost => "Enter allows it, Esc cancels",
            Prompt::Setting => "Enter saves it, Esc cancels (`d` unsets a key)",
        };
        Line::from(vec![
            Span::styled(format!("{what}: "), t.accent()),
            Span::raw(format!("{}▏", input.text)),
            Span::styled(format!("   {hint}"), t.faint()),
        ])
    } else if app.pick.is_some() {
        Line::from(vec![
            Span::styled(" ↑↓ ", t.selected()),
            Span::styled("choose ", t.faint()),
            Span::styled(" Enter ", t.selected()),
            Span::styled("writes the value to the file ", t.faint()),
            Span::styled(" Esc ", t.selected()),
            Span::styled("cancels", t.faint()),
        ])
    } else if app.confirm.is_some() {
        Line::from(vec![
            Span::styled(" y ", t.selected()),
            Span::styled("yes (Enter too) ", t.faint()),
            Span::styled(" any other key ", t.selected()),
            Span::styled("no", t.faint()),
        ])
    } else if let Some(toast) = app.toast() {
        Line::styled(
            toast.text.clone(),
            if toast.error { t.err() } else { t.ok() },
        )
    } else {
        let mut spans = Vec::new();
        let global: &[(&str, &str)] = &[("Tab", "next"), ("?", "help"), ("q", "quit")];
        for (k, what) in app.tab.keys().iter().chain(global) {
            spans.push(Span::styled(format!(" {k} "), t.selected()));
            spans.push(Span::styled(format!("{what} "), t.faint()));
        }
        Line::from(spans)
    };
    f.render_widget(Paragraph::new(line), area);
}

/// A box with `title` and `text` in the middle of it, for a list with nothing to list.
pub fn empty(f: &mut Frame, area: Rect, title: &str, text: &str, t: &Theme) {
    f.render_widget(
        Paragraph::new(vec![Line::raw(""), Line::raw(text.to_owned())])
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .style(t.faint())
            .block(t.block(title.to_owned())),
        area,
    );
}

/// A list's area and, where there is room, a detail pane beside it or below it.
pub fn split(area: Rect) -> (Rect, Option<Rect>) {
    if area.width >= 110 {
        let [a, b] = Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)])
            .areas(area);
        (a, Some(b))
    } else if area.height >= 30 {
        let [a, b] =
            Layout::vertical([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(area);
        (a, Some(b))
    } else {
        (area, None)
    }
}

/// The first line to draw so that line `sel` of `len` shows in `height` lines, with the cursor
/// near the middle.
pub fn window(sel: usize, len: usize, height: usize) -> usize {
    if len <= height {
        return 0;
    }
    sel.saturating_sub(height / 2).min(len - height)
}

/// The keys of the tab that is open, and those of every tab, from the one table the docs page is
/// checked against ([`crate::keys`]).
fn help(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let plain = |keys: &str| keys.replace('`', "");
    let mut lines: Vec<Line> = vec![Line::styled("Every tab", t.bold())];
    for (keys, what) in crate::keys::every() {
        lines.push(Line::from(vec![
            Span::styled(format!("  {}  ", plain(&keys)), t.accent()),
            Span::raw(what),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        format!("{}: {}", app.tab.title(), tabs::about(app.tab)),
        t.bold(),
    ));
    for (keys, what) in crate::keys::of(app.tab) {
        lines.push(Line::from(vec![
            Span::styled(format!("  {}  ", plain(&keys)), t.accent()),
            Span::raw(what),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "It reads ssoxy's own files and changes only what a key above says, the way the commands do, logging each change as a `tui` line.",
        t.faint(),
    ));
    let w = area.width.min(100);
    // Lines wrap inside the box: count the rows they take.
    let rows: usize = lines
        .iter()
        .map(|l| (l.width().max(1)).div_ceil(usize::from(w.saturating_sub(2)).max(1)))
        .sum();
    let h = (rows as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Help (any key closes) ")),
        rect,
    );
}

/// The screen as text, one line per row: what a test reads.
#[cfg(test)]
pub fn screen(app: &App, w: u16, h: u16, theme: &Theme) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| draw(f, app, theme)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;
    use ratatui::crossterm::event::KeyCode;

    fn theme() -> Theme {
        Theme::new(true, false)
    }

    #[test]
    fn in_use_now_says_when_the_log_is_off() {
        let (_d, a) = app_with(r#"{"log": {"enabled": false}}"#, crate::data::tests::LOG);
        let services = screen(&a, 120, 40, &theme());
        assert!(services.contains("The log is off"), "{services}");
        assert!(!services.contains("pid 4242"), "{services}");
        let mut a = a;
        a.key(press(KeyCode::Char('3')));
        assert!(screen(&a, 120, 40, &theme()).contains("the log is off"));
    }

    #[test]
    fn every_tab_draws_what_the_snapshot_holds() {
        let (_d, mut a) = app();
        let services = screen(&a, 120, 40, &theme());
        for want in [
            "◆ ssoxy",
            "In use now",
            "mcp.example.com",
            "pid 4242",
            "Connected in no browser",
            "How each session is read",
            "brave",
            "Used in the last hour",
            "most 2/min",
            "www.example.com",
        ] {
            assert!(services.contains(want), "{want}\n{services}");
        }
        a.key(press(KeyCode::Char('2')));
        let sites = screen(&a, 120, 40, &theme());
        for want in [
            "Sites in the config file",
            "grafana",
            "Allowed hosts",
            "*.example.org",
            "Turned away",
            "nope.example",
            "may use your session",
        ] {
            assert!(sites.contains(want), "{want}\n{sites}");
        }
        a.key(press(KeyCode::Char('3')));
        let log = screen(&a, 120, 40, &theme());
        for want in [
            "Log: 8 of 8 lines",
            "following",
            "needs_user (site_not_allowed)",
            "web fetch",
            "failed (timeout)",
        ] {
            assert!(log.contains(want), "{want}\n{log}");
        }
        a.key(press(KeyCode::Char('4')));
        let health = screen(&a, 120, 40, &theme());
        for want in [
            "Config file",
            "Allow list",
            "ssoxy setup",
            "no ssoxy to run the check with",
        ] {
            assert!(health.contains(want), "{want}\n{health}");
        }
        a.key(press(KeyCode::Char('5')));
        let settings = screen(&a, 120, 40, &theme());
        for want in [
            "Settings: the top of the file",
            "web.method",
            "top-level `method`",
            "hook.fetch",
            "In effect:",
        ] {
            assert!(settings.contains(want), "{want}\n{settings}");
        }
        a.key(press(KeyCode::Char('6')));
        let extension = screen(&a, 120, 40, &theme());
        for want in [
            "Extension",
            "chrome",
            "host registered (your user)",
            "not installed",
            "also read by",
            "What ssoxy may use a session for",
        ] {
            assert!(extension.contains(want), "{want}\n{extension}");
        }
        a.key(press(KeyCode::Char('7')));
        let catalog = screen(&a, 120, 40, &theme());
        for want in ["Catalog:", "Built in", "www.gog.com", "not allowed", "done"] {
            assert!(catalog.contains(want), "{want}\n{catalog}");
        }
        a.key(press(KeyCode::Char('8')));
        let actions = screen(&a, 120, 40, &theme());
        for want in [
            "Actions:",
            "claim_free_games",
            "ssoxy web actions run mercadolivre",
            "never run",
        ] {
            assert!(actions.contains(want), "{want}\n{actions}");
        }
        a.key(press(KeyCode::Char('?')));
        let help = screen(&a, 120, 40, &theme());
        assert!(
            help.contains("Help (any key closes)")
                && help.contains("Switch tab")
                && help.contains("Actions:"),
            "{help}"
        );
    }

    #[test]
    fn the_help_lists_the_keys_of_the_tab_that_is_open() {
        let (_d, mut a) = app();
        for (key, tab_keys) in [
            ('2', ["Allow a host", "Take the host"]),
            ('5', ["Change the key", "Take the key out"]),
        ] {
            a.key(press(KeyCode::Char(key)));
            a.key(press(KeyCode::Char('?')));
            let help = screen(&a, 120, 40, &theme());
            for want in tab_keys {
                assert!(help.contains(want), "{want}\n{help}");
            }
            a.key(press(KeyCode::Char('x'))); // any key closes it
            assert!(!a.help);
        }
        // On a small screen it still draws, cut to the box, and closes.
        a.key(press(KeyCode::Char('?')));
        assert!(screen(&a, 60, 12, &theme()).contains("Help"));
    }

    #[test]
    fn every_tab_draws_at_every_size_without_panicking() {
        let (_d, mut a) = app();
        for (w, h) in [
            (80, 24),
            (120, 40),
            (200, 60),
            (60, 12),
            (40, 10),
            (1, 1),
            (10, 3),
            (59, 11),
        ] {
            for tab in Tab::ALL {
                a.tab = tab;
                for detail in [false, true] {
                    a.log.detail = detail;
                    let s = screen(&a, w, h, &theme());
                    assert_eq!(s.split('\n').count(), usize::from(h));
                }
            }
        }
        a.tab = Tab::Services;
        assert!(screen(&a, 40, 10, &theme()).contains("needs at least 60x12"));
    }

    #[test]
    fn the_footer_shows_the_keys_of_the_tab_and_the_prompts() {
        let (_d, mut a) = app();
        assert!(
            screen(&a, 120, 30, &theme())
                .lines()
                .last()
                .unwrap()
                .contains("window 5m/1h/24h")
        );
        a.key(press(KeyCode::Char('2')));
        assert!(
            screen(&a, 120, 30, &theme())
                .lines()
                .last()
                .unwrap()
                .contains("a allow")
        );
        a.key(press(KeyCode::Char('a')));
        typed(&mut a, "foo.example");
        assert!(
            screen(&a, 120, 30, &theme())
                .lines()
                .last()
                .unwrap()
                .contains("Allow host: foo.example")
        );
        a.key(press(KeyCode::Esc));
        a.sites.sel = crate::tabs::sites::items(&a)
            .iter()
            .position(|i| matches!(i, crate::tabs::sites::Item::Allow(_)))
            .unwrap();
        a.key(press(KeyCode::Char('x')));
        let asked = screen(&a, 120, 30, &theme());
        assert!(
            asked.contains("Take grafana.example.com out of `allow`?"),
            "{asked}"
        );
        assert!(
            asked.lines().last().unwrap().contains("any other key"),
            "{asked}"
        );
    }

    #[test]
    fn a_secret_in_the_log_or_the_config_never_reaches_the_screen() {
        let secret_config = r#"{
  "allow": ["a.example"],
  "sites": { "a": {
    "url": "https://user:hunter2pw@a.example/path?access_token=QUERYSECRET",
    "env": { "API_TOKEN": "ENVSECRET" },
    "command": ["tool", "--token", "ARGSECRET"],
    "profile": "Default"
  } }
}"#;
        let log = concat!(
            r#"{"event":"web","at":"2026-12-10T11:58:30Z","command":"web fetch","host":"a.example","outcome":"failed","error":"timeout","cookie":"SID=COOKIESECRET","set-cookie":"x=SETCOOKIESECRET","Authorization":"Bearer BEARERSECRET","detail":"https://a.example/p?code=URLSECRET and more","nested":{"password":"PWSECRET"}}"#,
            "\n",
            r#"{"event":"tool","at":"2026-12-10T11:58:31Z","tool":"search","client":"x\u001b[2Jy","host":"a.example","outcome":"done"}"#,
            "\n",
        );
        let (_d, mut a) = app_with(secret_config, log);
        a.log.detail = true;
        let mut all = String::new();
        for tab in Tab::ALL {
            a.tab = tab;
            a.sites.sel = 0;
            for _ in 0..2 {
                all.push_str(&screen(&a, 200, 60, &theme()));
                a.key(press(KeyCode::Down));
            }
            all.push_str(&screen(&a, 80, 24, &theme()));
        }
        // The site's own keys, in the Settings tab: its address, and `env` and `command`.
        a.tab = Tab::Settings;
        a.key(press(KeyCode::Char('s')));
        for _ in 0..30 {
            all.push_str(&screen(&a, 200, 60, &theme()));
            a.key(press(KeyCode::Down));
        }
        a.key(press(KeyCode::Char('?')));
        all.push_str(&screen(&a, 200, 60, &theme()));
        for secret in [
            "COOKIESECRET",
            "SETCOOKIESECRET",
            "BEARERSECRET",
            "URLSECRET",
            "PWSECRET",
            "QUERYSECRET",
            "hunter2pw",
            "ENVSECRET",
            "ARGSECRET",
        ] {
            assert!(!all.contains(secret), "{secret} is on the screen");
        }
        // What may show does: the host, and the fact that there was a query.
        assert!(all.contains("a.example"));
    }

    #[test]
    fn what_a_file_says_never_drives_the_terminal() {
        let bad = "\u{1b}[2J\u{202e}\u{7}\r";
        let cleaned = crate::fmt::clean(bad);
        assert!(
            !cleaned
                .chars()
                .any(|c| c.is_control() || "\u{202e}\u{2066}".contains(c)),
            "{cleaned:?}"
        );
        let json = serde_json::to_string(bad).unwrap();
        let config = format!(
            r#"{{ "allow": ["a.example"], "sites": {{ {json}: {{ "url": "https://a.example", "profile": {json} }} }} }}"#
        );
        let line = format!(
            r#"{{"event":"web","at":"2026-12-10T11:58:30Z","command":"web fetch","host":"a.example","client":{json},"outcome":"failed","error":{json}}}"#
        );
        let (_d, mut a) = app_with(&config, &line);
        a.log.detail = true;
        a.say(bad, true);
        let mut all = String::new();
        for tab in Tab::ALL {
            a.tab = tab;
            let text = screen(&a, 160, 50, &theme());
            all.push_str(&text);
            assert!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "{tab:?}: a control character is on the screen"
            );
            assert!(
                !text.contains(['\u{202e}', '\u{2066}', '\u{200f}']),
                "{tab:?}: a bidi override is on the screen"
            );
        }
        // The values were read, and drawn with the characters escaped.
        assert!(
            all.contains("[2J"),
            "the hostile values never reached a tab"
        );
    }

    /// The catalog's files and the browsers' manifests are text somebody else may have written. The
    /// catalog's own loader leaves out a file with a control character in a name, title or effect;
    /// what it lets through (a key it does not know, the folder's path) and the manifests' paths and
    /// programs are drawn escaped.
    #[test]
    fn what_a_catalog_or_a_manifest_says_never_drives_the_terminal() {
        let bad = "\u{1b}[2J\u{202e}\u{7}\r";
        let json = serde_json::to_string(bad).unwrap();
        let hostile_title = include_str!("../../webtools/catalog/gog.jsonc")
            .replace("\"id\": \"gog\"", "\"id\": \"gogx\"")
            .replace("Claim the free game on GOG", &json[1..json.len() - 1]);
        let unknown_key = format!(
            r#"{{ "entries": [ {{ "id": "mywiki", "name": "My wiki", "kind": "site", "url": "https://wiki.example.com/search?q={{query}}", "each": "li", "fields": {{ "title": "a" }}, {json}: 1 }} ] }}"#
        );
        let (_d, mut a) = app_with_catalog(
            CONFIG,
            crate::data::tests::LOG,
            &[("gogx.jsonc", &hostile_title), ("mine.jsonc", &unknown_key)],
        );
        let _ = ssoxy_core::take_held();
        // The loader's refusal is the first line of defense: this entry is not in the list.
        assert!(!a.snap.catalog.entries.list.iter().any(|e| e.id == "gogx"));
        let mine = a
            .snap
            .catalog
            .entries
            .list
            .iter()
            .find(|e| e.id == "mywiki");
        assert!(mine.is_some(), "{:?}", a.snap.catalog.entries.error);
        assert!(
            a.snap
                .catalog
                .entries
                .warnings
                .iter()
                .any(|w| w.contains("[2J")),
            "{:?}",
            a.snap.catalog.entries.warnings
        );
        a.env.browsers = crate::data::tests::hostile_browsers;
        a.reload();
        let mut all = String::new();
        for tab in Tab::ALL {
            a.tab = tab;
            for (w, h) in [(160, 50), (80, 24)] {
                let text = screen(&a, w, h, &theme());
                all.push_str(&text);
                assert!(
                    !text.chars().any(|c| c.is_control() && c != '\n'),
                    "{tab:?} {w}x{h}: a control character is on the screen"
                );
                assert!(
                    !text.contains(['\u{202e}', '\u{2066}', '\u{200f}']),
                    "{tab:?} {w}x{h}: a bidi override is on the screen"
                );
            }
        }
        // The Extension tab's manifest and program paths were drawn, escaped.
        assert!(all.contains("[2J"), "{all}");
        // What a bad file says goes to a toast, which is escaped too.
        a.say(format!("left out {bad}: {bad}"), true);
        let text = screen(&a, 160, 50, &theme());
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
    }

    #[test]
    fn no_color_draws_the_same_text_with_no_color_in_it() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        let (_d, a) = app();
        for (mono, any_color) in [(true, false), (false, true)] {
            let theme = Theme::new(mono, true);
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
            terminal.draw(|f| draw(f, &a, &theme)).unwrap();
            let buffer = terminal.backend().buffer().clone();
            let colored = buffer
                .content()
                .iter()
                .any(|c| !matches!(c.fg, Color::Reset) || !matches!(c.bg, Color::Reset));
            assert_eq!(colored, any_color, "mono {mono}");
        }
        assert_eq!(
            screen(&a, 120, 40, &Theme::new(true, true)),
            screen(&a, 120, 40, &Theme::new(false, true))
        );
    }

    #[test]
    fn the_window_keeps_the_cursor_on_screen() {
        assert_eq!(window(0, 5, 10), 0);
        assert_eq!(window(50, 100, 10), 45);
        assert_eq!(window(99, 100, 10), 90);
    }
}
