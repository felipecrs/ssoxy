//! Drawing: the frame around the tabs (header, tab bar, footer, help) and the helpers the tabs share.
//! It reads the [`App`] and changes nothing but the record of where things are on the screen
//! ([`Hits`], for the mouse), so a test draws it into a buffer and reads the screen (ADR 0051).
//! Every string that came from a file was cleaned when it was loaded.
use crate::fmt::{clean, clip, wrap};
use crate::state::{App, Hits, Pick, Prompt};
use crate::tabs::{self, Tab};
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

/// The smallest terminal the dashboard draws in; a smaller one gets a note, not a broken frame.
pub const MIN: (u16, u16) = (30, 8);

/// Below this many lines a tab keeps only its list.
pub const SHORT: u16 = 20;

pub fn draw(f: &mut Frame, app: &App, t: &Theme) {
    let area = f.area();
    app.hits.replace(Hits::default());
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
        pick_list(f, area, app, pick, t);
    }
    if let Some(confirm) = &app.confirm {
        question(f, area, &confirm.question(), t);
    }
    if app.help {
        help(f, area, app, t);
    }
    t.finish(f.buffer_mut());
}

/// A question in a box in the middle of the screen, wrapped to its width. Where the screen has not
/// the lines for all of it the middle is left out, marked with `…`: the end of a question is what
/// it asks and what else it does (which browsers read the same file), so it is never the end
/// that is cut.
fn question(f: &mut Frame, area: Rect, text: &str, t: &Theme) {
    let w = area.width.min(72);
    let inner = usize::from(w.saturating_sub(2)).max(1);
    let room = usize::from(area.height.saturating_sub(2)).max(1);
    let lines: Vec<Line> = shorten(wrap(&clean(text), inner), room)
        .into_iter()
        .map(Line::raw)
        .collect();
    let h = (lines.len() as u16 + 2).min(area.height);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines)
            .style(t.warn())
            .block(t.block(" Confirm ")),
        rect,
    );
}

/// `lines` in `room` lines: the first ones and the last two, with a line of `…` between.
fn shorten(mut lines: Vec<String>, room: usize) -> Vec<String> {
    if lines.len() <= room {
        return lines;
    }
    let tail = match room {
        0..=2 => 1,
        _ => 2,
    }
    .min(room);
    let head = room.saturating_sub(tail + 1);
    let last = lines.split_off(lines.len() - tail);
    lines.truncate(head);
    if room > tail {
        lines.push("…".to_owned());
    }
    lines.extend(last);
    lines
}

/// A `w` by `h` box in the middle of `area`.
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

/// The values of a key, in a box in the middle of the screen, with the cursor on one.
fn pick_list(f: &mut Frame, area: Rect, app: &App, pick: &Pick, t: &Theme) {
    let labels: Vec<String> = pick.options.iter().map(Pick::label).collect();
    let title = format!(
        " {} ",
        clip(
            &clean(&pick.title),
            usize::from(area.width).saturating_sub(4)
        )
    );
    let wide = labels.iter().map(|l| l.width() + 4).max().unwrap_or(0);
    let w = wide.max(title.width() + 2) as u16;
    let rect = centered(area, w, labels.len() as u16 + 2);
    let rows = usize::from(rect.height.saturating_sub(2));
    let from = window(pick.sel, labels.len(), rows);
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
    let mut hits = app.hits.borrow_mut();
    hits.popup = Some(rect);
    for r in 0..lines.len() {
        let line = Rect::new(
            rect.x + 1,
            rect.y + 1 + r as u16,
            rect.width.saturating_sub(2),
            1,
        );
        hits.pick_rows.push((line, from + r));
    }
    drop(hits);
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).block(t.block(title)), rect);
}

fn header(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let version = env!("CARGO_PKG_VERSION");
    // The date goes first on a narrow screen: the time is what changes.
    let now = app
        .snap
        .at
        .map(|at| match area.width >= 60 {
            true => crate::fmt::stamp(at),
            false => crate::fmt::clock(at),
        })
        .unwrap_or_default();
    let line = Line::from(vec![
        Span::styled(
            "◆ ssoxy ",
            t.accent().add_modifier(ratatui::style::Modifier::BOLD),
        ),
        Span::styled(format!("{version}  "), t.faint()),
        Span::styled(
            // The path of the config file, where there is room for more than a mark of it.
            match usize::from(area.width).saturating_sub(50) {
                n if n >= 12 => crate::fmt::clip(&app.snap.sites.path, n),
                _ => String::new(),
            },
            t.faint(),
        ),
    ]);
    f.render_widget(Paragraph::new(line), area);
    // Where the clock would run into the version, it is left out.
    if usize::from(area.width) >= 24 + now.len() {
        f.render_widget(
            Paragraph::new(Span::styled(format!("{now} UTC"), t.faint()))
                .alignment(Alignment::Right),
            area,
        );
    }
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
    let mut hits = app.hits.borrow_mut();
    let mut x = area.x;
    for (i, tab) in Tab::ALL.iter().enumerate() {
        let on = *tab == app.tab;
        let label = match (short, on) {
            (true, false) => format!(" {} ", i + 1),
            // Where there is no color the open tab is in brackets, the width of the spaces.
            (_, true) if t.marks() => format!("[{} {}]", i + 1, tab.title()),
            _ => format!(" {} {} ", i + 1, tab.title()),
        };
        let width = label.chars().count() as u16;
        if x < area.right() {
            let rect = Rect::new(x, area.y, width.min(area.right() - x), 1);
            hits.tabs.push((rect, *tab));
        }
        // A bar that is short on room has no gap between the labels.
        x = x.saturating_add(width + u16::from(!short));
        spans.push(match on {
            true => Span::styled(label, t.selected()),
            false => Span::styled(label, t.faint()),
        });
        if !short {
            spans.push(Span::raw(" "));
        }
    }
    drop(hits);
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The keys that write at once, with no list or question first: a click on their label in the
/// footer does nothing, so that the mouse never changes a file by itself.
const NOT_BY_CLICK: [&str; 1] = ["d"];

/// The key a footer label names, for a click on it.
fn key_code(label: &str) -> Option<KeyCode> {
    if NOT_BY_CLICK.contains(&label) {
        return None;
    }
    let mut chars = label.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(KeyCode::Char(c)),
        _ => match label {
            "Enter" => Some(KeyCode::Enter),
            "Esc" => Some(KeyCode::Esc),
            "Tab" => Some(KeyCode::Tab),
            _ => None,
        },
    }
}

/// The keys of the tab in the footer, with what each does, as many as the width holds: the keys
/// that matter least go first (`q`, then `Tab`, then the last of the tab's), and `?` stays.
fn footer_keys(app: &App, width: usize) -> Vec<(&'static str, &'static str)> {
    let mut keys: Vec<(&'static str, &'static str)> = app.tab.keys().to_vec();
    keys.extend([("Tab", "next"), ("?", "help"), ("q", "quit")]);
    let wide = |keys: &[(&str, &str)]| -> usize {
        keys.iter()
            .map(|(k, what)| k.chars().count() + what.chars().count() + 3)
            .sum()
    };
    let help = |keys: &[(&str, &str)]| keys.iter().position(|(k, _)| *k == "?");
    while wide(&keys) > width && keys.len() > 1 {
        // Drop the last key that is not `?`.
        let at = match keys.iter().rposition(|(k, _)| *k != "?") {
            Some(at) => at,
            None => break,
        };
        // `Tab` and `q` are given up before the keys the tab has of its own.
        let at = ["q", "Tab"]
            .iter()
            .find_map(|name| keys.iter().position(|(k, _)| k == name))
            .unwrap_or(at);
        keys.remove(at);
        if help(&keys).is_none() {
            break;
        }
    }
    keys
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
        let mut spans = vec![
            Span::styled(format!("{what}: "), t.accent()),
            Span::raw(format!("{}▏", clean(&input.text))),
        ];
        if input.prompt == Prompt::Filter {
            let (shown, all) = tabs::counts(app);
            spans.push(Span::styled(format!("  {shown} of {all}"), t.bold()));
        }
        spans.push(Span::styled(format!("   {hint}"), t.faint()));
        Line::from(spans)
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
        let mut hits = app.hits.borrow_mut();
        let mut x = area.x;
        for (k, what) in footer_keys(app, usize::from(area.width)) {
            let (key, label) = (format!(" {k} "), format!("{what} "));
            let width = (key.chars().count() + label.chars().count()) as u16;
            if let (Some(code), true) = (key_code(k), x < area.right()) {
                hits.keys
                    .push((Rect::new(x, area.y, width.min(area.right() - x), 1), code));
            }
            x = x.saturating_add(width);
            spans.push(Span::styled(key, t.selected()));
            spans.push(Span::styled(label, t.faint()));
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

/// A column of a table: how wide it is where there is room, and how long it stays as the screen
/// narrows (the column with the lowest `keep` goes first).
#[derive(Clone, Copy)]
pub struct Column {
    pub head: &'static str,
    pub width: usize,
    /// The narrowest it is worth showing.
    pub min: usize,
    pub keep: u8,
    pub right: bool,
}

pub const fn col(head: &'static str, width: usize, min: usize, keep: u8) -> Column {
    Column {
        head,
        width,
        min,
        keep,
        right: false,
    }
}

impl Column {
    pub const fn right(mut self) -> Column {
        self.right = true;
        self
    }
}

/// How wide each column is in `width` characters, and `0` for the ones left out. Columns are left
/// out, the lowest `keep` first, until the rest fit at their narrowest (`min`); then the widest of
/// those that stay give up width until the line fits.
pub fn plan(cols: &[Column], width: usize) -> Vec<usize> {
    let least = |c: &Column| c.min.min(c.width);
    let mut kept: Vec<usize> = (0..cols.len()).collect();
    let need = |kept: &[usize]| kept.iter().map(|i| least(&cols[*i]) + 1).sum::<usize>();
    while kept.len() > 1 && need(&kept) > width {
        let gone = (0..kept.len())
            .min_by_key(|n| (cols[kept[*n]].keep, std::cmp::Reverse(*n)))
            .unwrap_or(0);
        kept.remove(gone);
    }
    let mut at = vec![0; cols.len()];
    for i in &kept {
        at[*i] = cols[*i].width;
    }
    let mut excess = at
        .iter()
        .filter(|w| **w > 0)
        .map(|w| w + 1)
        .sum::<usize>()
        .saturating_sub(width);
    while excess > 0 {
        let widest = kept
            .iter()
            .copied()
            .filter(|i| at[*i] > least(&cols[*i]))
            .max_by_key(|i| at[*i]);
        match widest {
            Some(i) => {
                at[i] -= 1;
                excess -= 1;
            }
            // Only one column is left and it is still too wide: the line is cut where it ends.
            None => break,
        }
    }
    at
}

/// The line of column heads for the columns `plan` kept.
pub fn heads<'a>(cols: &[Column], plan: &[usize], t: &Theme) -> Line<'a> {
    let spans = cols
        .iter()
        .zip(plan)
        .filter(|(_, w)| **w > 0)
        .map(|(c, w)| {
            let text = clip(c.head, *w);
            let text = match c.right {
                true => format!("{text:>w$} "),
                false => format!("{text:<w$} "),
            };
            Span::styled(text, t.faint())
        })
        .collect::<Vec<_>>();
    Line::from(spans)
}

/// The cells of one row, in the columns `plan` kept: each text is cut and padded to its column.
pub fn cells<'a>(
    cols: &[Column],
    plan: &[usize],
    texts: Vec<(String, ratatui::style::Style)>,
) -> Vec<Span<'a>> {
    cols.iter()
        .zip(plan)
        .zip(texts)
        .filter(|((_, w), _)| **w > 0)
        .map(|((c, w), (text, style))| {
            let text = clip(&text, *w);
            let text = match c.right {
                true => format!("{text:>w$} "),
                false => format!("{text:<w$} "),
            };
            Span::styled(text, style)
        })
        .collect()
}

/// A list to draw in a box: the lines of it, which of them the cursor is on, and what item each
/// line is (`None` for a heading), which the mouse needs.
pub struct Listing<'a> {
    pub title: String,
    pub lines: Vec<Line<'a>>,
    /// The line the cursor is on, which the window keeps in view.
    pub at: usize,
    /// For each line, the item it is, as the tab numbers its items.
    pub items: Vec<Option<usize>>,
    /// The item the cursor is on, and how many items the list has, for the corner of the box.
    pub sel: usize,
    pub total: usize,
}

/// Draws `list` in `area`, as much of it as fits with the cursor in view, and notes where its rows
/// are for the mouse. The filter that is kept shows in the title.
pub fn list(f: &mut Frame, area: Rect, app: &App, list: Listing<'_>, t: &Theme) {
    let height = usize::from(area.height.saturating_sub(2));
    let start = window(list.at, list.lines.len(), height);
    let mut title = list.title.trim_end().to_owned();
    let filter = app.filter();
    if !filter.is_empty() {
        title.push_str(&format!(", “{}”", clip(&clean(filter), 24)));
    }
    title.push(' ');
    let shown: Vec<Line> = list.lines.into_iter().skip(start).take(height).collect();
    {
        let mut hits = app.hits.borrow_mut();
        for (r, _) in shown.iter().enumerate() {
            if let Some(Some(item)) = list.items.get(start + r) {
                let row = Rect::new(
                    area.x + 1,
                    area.y + 1 + r as u16,
                    area.width.saturating_sub(2),
                    1,
                );
                hits.rows.push((row, *item));
            }
        }
    }
    let position = match list.total {
        0 => String::new(),
        n => format!(" {}/{n} ", list.sel.min(n - 1) + 1),
    };
    f.render_widget(
        Paragraph::new(shown).block(
            t.block(title)
                .title_bottom(Line::styled(position, t.faint()).right_aligned()),
        ),
        area,
    );
    // Where the cursor line can't be told by color, a `>` in the border points at it.
    if t.marks() {
        let hits = app.hits.borrow();
        if let Some((row, _)) = hits.rows.iter().find(|(_, item)| *item == list.sel) {
            f.buffer_mut()[(area.x, row.y)].set_symbol(">");
        }
    }
}

/// The keys of the tab that is open, and those of every tab, from the one table the docs page is
/// checked against ([`crate::keys`]). It scrolls where it is taller than the screen.
fn help(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let plain = |keys: &str| keys.replace('`', "");
    let inner = usize::from(area.width.min(100).saturating_sub(2)).max(1);
    if let Some((title, text)) = &app.notice {
        let lines = text.split('\n').flat_map(|l| wrap(&clean(l), inner));
        let lines = lines.map(Line::raw).collect();
        return boxed(f, area, app, t, &clean(title), lines);
    }
    let mut lines: Vec<Line> = Vec::new();
    let section = |lines: &mut Vec<Line>, title: String, rows: Vec<crate::keys::Row>| {
        lines.push(Line::styled(title, t.bold()));
        for (keys, what) in rows {
            let keys = plain(&keys);
            let text = plain(what);
            // The keys on a line of their own when the two do not fit side by side.
            let side = inner >= 50 && keys.chars().count() <= 24;
            match side {
                true => {
                    let col = keys.chars().count() + 4;
                    for (i, part) in wrap(&text, inner - col).into_iter().enumerate() {
                        lines.push(match i {
                            0 => Line::from(vec![
                                Span::styled(format!("  {keys}  "), t.accent()),
                                Span::raw(part),
                            ]),
                            _ => Line::raw(format!("{:col$}{part}", "")),
                        });
                    }
                }
                false => {
                    lines.push(Line::styled(format!("  {keys}"), t.accent()));
                    lines.extend(
                        wrap(&text, inner - 4)
                            .into_iter()
                            .map(|p| Line::raw(format!("    {p}"))),
                    );
                }
            }
        }
    };
    section(&mut lines, "Every tab".to_owned(), crate::keys::every());
    lines.push(Line::raw(""));
    section(
        &mut lines,
        format!("{}: {}", app.tab.title(), tabs::about(app.tab)),
        crate::keys::of(app.tab),
    );
    lines.push(Line::raw(""));
    section(&mut lines, "The mouse".to_owned(), crate::keys::mouse());
    lines.push(Line::raw(""));
    lines.extend(
        wrap(
            "It reads ssoxy's own files and changes only what a key above says, the way the commands do, logging each change as a `tui` line.",
            inner,
        )
        .into_iter()
        .map(|l| Line::styled(l, t.faint())),
    );
    boxed(f, area, app, t, "Help", lines);
}

/// `lines` in a box in the middle of the screen: the keys that move scroll it, any other closes it.
fn boxed(f: &mut Frame, area: Rect, app: &App, t: &Theme, title: &str, lines: Vec<Line>) {
    let w = area.width.min(100);
    let h = (lines.len() as u16 + 2).min(area.height);
    let rect = centered(area, w, h);
    let height = usize::from(rect.height.saturating_sub(2));
    let max = lines.len().saturating_sub(height);
    {
        let mut hits = app.hits.borrow_mut();
        hits.popup = Some(rect);
        hits.help_max = max;
        hits.help_height = height;
    }
    let from = app.help_scroll.min(max);
    let title = match max {
        0 => format!(" {title} (any key closes) "),
        _ => format!(
            " {title} {}/{} (↑↓ scroll, any other key closes) ",
            from + 1,
            max + 1
        ),
    };
    let shown: Vec<Line> = lines.into_iter().skip(from).take(height).collect();
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(shown).block(t.block(title)), rect);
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

    /// serde quotes the value it refuses, here a command with a token in it, and the dashboard
    /// never draws a command's arguments (AGENTS.md). No child runs here: what `setup --json`
    /// answers, which Health draws whole, is checked in crates/ssoxy/tests/extension.rs.
    #[test]
    fn a_config_that_does_not_load_never_puts_its_values_on_screen() {
        let config = r#"{ "sites": { "x": { "url": "https://x.example", "command": "tool --token SECRET123" } } }"#;
        let (_d, mut a) = app_with(config, "");
        let mut seen = String::new();
        for tab in Tab::ALL {
            a.tab = tab;
            seen += &screen(&a, 200, 60, &theme());
        }
        // The toasts of the changes it refuses.
        crate::tabs::sites::add_host(&mut a, "x.example");
        seen += &a.toast().unwrap().text;
        crate::tabs::sites::remove_host(&mut a, "x.example");
        seen += &a.toast().unwrap().text;
        let path = ["method".to_owned()];
        crate::tabs::settings::set(&mut a, &crate::edit::Scope::Global, &path, None);
        seen += &a.toast().unwrap().text;
        assert!(!seen.contains("SECRET123"), "{seen}");
        assert!(seen.contains("on line 1 column"), "{seen}");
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
        for want in [
            "Catalog:",
            "Built in",
            "www.meliuz.com.br",
            "not allowed",
            "done",
        ] {
            assert!(catalog.contains(want), "{want}\n{catalog}");
        }
        a.key(press(KeyCode::Char('8')));
        let actions = screen(&a, 120, 40, &theme());
        for want in [
            "Actions:",
            "activate_cashback",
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
            (40, 12),
            (60, 16),
            (30, 8),
            (40, 10),
            (1, 1),
            (10, 3),
            (29, 7),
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
        let note = screen(&a, 29, 7, &theme());
        assert!(note.contains("29x7") && note.contains("30x8"), "{note}");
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
  "web": { "settings": { "google-home": { "key": "SETTINGSECRET" } } },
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
        // The site's own keys, in the Settings tab: its address, `env` and `command`, and the
        // `web.settings` of the API tools.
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
            "SETTINGSECRET",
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
        let hostile_title = include_str!("../../webtools/catalog/meliuz.jsonc")
            .replace("\"id\": \"meliuz\"", "\"id\": \"meliuzx\"")
            .replace(
                "Activate Méliuz cashback at a store",
                &json[1..json.len() - 1],
            );
        let unknown_key = format!(
            r#"{{ "entries": [ {{ "id": "mywiki", "name": "My wiki", "kind": "site", "url": "https://wiki.example.com/search?q={{query}}", "each": "li", "fields": {{ "title": "a" }}, {json}: 1 }} ] }}"#
        );
        let (_d, mut a) = app_with_catalog(
            CONFIG,
            crate::data::tests::LOG,
            &[
                ("meliuzx.jsonc", &hostile_title),
                ("mine.jsonc", &unknown_key),
            ],
        );
        let _ = ssoxy_core::take_held();
        // The loader's refusal is the first line of defense: this entry is not in the list.
        assert!(
            !a.snap
                .catalog
                .entries
                .list
                .iter()
                .any(|e| e.id == "meliuzx")
        );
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
        // The text is the same but for the marks that stand in for what color and reverse video
        // say: the open tab in brackets and a `>` in the border of the cursor line.
        let mono = screen(&a, 120, 40, &Theme::new(true, true));
        let colored = screen(&a, 120, 40, &Theme::new(false, true));
        assert!(
            mono.contains("[1 Services]") && mono.contains(">www.meliuz.com.br"),
            "{mono}"
        );
        assert_eq!(mono.lines().count(), colored.lines().count());
        for (m, c) in mono.lines().zip(colored.lines()) {
            assert_eq!(m.chars().count(), c.chars().count());
            for (x, y) in m.chars().zip(c.chars()) {
                assert!(
                    x == y || (matches!(x, '>' | '[' | ']') && matches!(y, ' ' | '│')),
                    "{m}\n{c}"
                );
            }
        }
    }

    /// What each tab shows first, which a screen of 40x12 and one of 60x16 must still have: the
    /// row the cursor is on, and what matters of it.
    const ESSENTIALS: [(Tab, &[&str]); 8] = [
        (Tab::Services, &["www.meliuz", "1m ago", "done"]),
        (Tab::Sites, &["grafana", "cookies"]),
        (Tab::Log, &["11:59:00", "meliuz", "done"]),
        (Tab::Health, &["Config file", "Allow list"]),
        (Tab::Settings, &["allow", "ask", "default"]),
        (Tab::Extension, &["chrome", "installed"]),
        (Tab::Catalog, &["not allowed"]),
        (Tab::Actions, &["never run"]),
    ];

    #[test]
    fn every_tab_keeps_what_matters_at_40x12_and_60x16() {
        let (_d, mut a) = app();
        for (w, h) in [(40, 12), (60, 16)] {
            for (tab, essentials) in ESSENTIALS {
                a.tab = tab;
                let text = screen(&a, w, h, &theme());
                let lines: Vec<&str> = text.lines().collect();
                assert_eq!(lines.len(), usize::from(h));
                assert!(
                    lines.iter().all(|l| l.chars().count() <= usize::from(w)),
                    "{tab:?} {w}x{h}"
                );
                for want in essentials {
                    assert!(text.contains(want), "{tab:?} {w}x{h}: {want}\n{text}");
                }
                // The open tab is in the bar, and the footer says how to get help.
                assert!(lines[1].contains(tab.title()), "{tab:?} {w}x{h}\n{text}");
                assert!(
                    lines[usize::from(h) - 1].contains("? help"),
                    "{tab:?} {w}x{h}\n{text}"
                );
            }
        }
    }

    #[test]
    fn a_short_screen_keeps_the_list_and_drops_what_only_decorates_it() {
        let (_d, mut a) = app();
        let tall = screen(&a, 100, 40, &theme());
        assert!(tall.contains("How each session is read") && tall.contains("In use now"));
        let short = screen(&a, 100, 18, &theme());
        assert!(!short.contains("How each session is read"), "{short}");
        assert!(short.contains("In use now") && short.contains("Used in the last hour"));
        // Where there is no room for what runs, it gives way to what the person is waited for.
        // A wait shows in the strip, and on a short screen as one line of it.
        a.snap.services.waiting = vec![crate::tabs::services::Proc {
            command: "web fetch".into(),
            host: "wiki.example.com".into(),
            since: "2026-12-10T11:59:00Z".parse().unwrap(),
            pid: 77,
            reason: "allow".into(),
            waited_since: "2026-12-10T11:59:00Z".parse().unwrap(),
        }];
        for (w, h) in [(100, 40), (60, 16), (40, 12)] {
            let text = screen(&a, w, h, &theme());
            assert!(
                text.contains("Waiting now") && text.contains("wiki.example"),
                "{w}x{h}\n{text}"
            );
        }
    }

    /// The cells of the frame drawn with `theme`, as the terminal would get them.
    fn buffer(a: &App, w: u16, h: u16, theme: &Theme) -> ratatui::buffer::Buffer {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, a, theme)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// Every mark the dashboard draws, on every tab and in each box, in the full Unicode theme.
    fn drawn_symbols() -> std::collections::BTreeSet<String> {
        let (_d, mut a) = app();
        let theme = theme();
        let mut seen = std::collections::BTreeSet::new();
        let mut take = |a: &App, w, h| {
            for cell in buffer(a, w, h, &theme).content() {
                seen.insert(cell.symbol().to_owned());
            }
        };
        for (w, h) in [(120, 40), (60, 16), (40, 12), (30, 8)] {
            for tab in Tab::ALL {
                a.tab = tab;
                take(&a, w, h);
                a.help = true;
                take(&a, w, h);
                a.help = false;
                a.log.detail = tab == Tab::Log;
                take(&a, w, h);
            }
        }
        // The boxes: a list of values, a question, a prompt.
        a.log.detail = false;
        a.key(press(KeyCode::Char('5')));
        crate::tabs::select(&mut a, 1);
        a.key(press(KeyCode::Enter));
        take(&a, 60, 16);
        a.pick = None;
        a.confirm = Some(crate::state::Confirm::Setup {
            id: "chrome".into(),
            also: vec!["Brave".into()],
        });
        take(&a, 60, 16);
        a.confirm = None;
        a.key(press(KeyCode::Char('/')));
        take(&a, 60, 16);
        seen
    }

    #[test]
    fn every_non_ascii_mark_the_dashboard_draws_has_an_ascii_stand_in() {
        let marks = drawn_symbols();
        // Letters are the text of a file or of the schema (`café`), not marks the dashboard draws.
        let unicode: Vec<_> = marks
            .iter()
            .filter(|m| !m.is_ascii() && !m.chars().any(char::is_alphabetic))
            .collect();
        assert!(unicode.len() >= 8, "a screen draws more than {unicode:?}");
        for mark in unicode {
            assert_ne!(
                crate::theme::ascii_of(mark),
                "?",
                "no stand-in for {mark:?}"
            );
        }
    }

    #[test]
    fn a_question_too_long_for_the_screen_loses_its_middle_and_keeps_its_end() {
        let (_d, mut a) = app();
        a.tab = Tab::Extension;
        a.confirm = Some(crate::state::Confirm::Setup {
            id: "chrome".into(),
            also: vec!["Brave".into()],
        });
        for (w, h) in [(30, 8), (40, 9), (60, 12), (120, 40)] {
            let text = screen(&a, w, h, &theme());
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(flat.contains("Confirm"), "{w}x{h}\n{text}");
            // The end of the question is always there: which browsers read the same file.
            assert!(
                flat.contains("use the same file, which they read as well?")
                    || flat.contains("use the same file, which they read as well ?")
                    || (flat.contains("same file") && flat.contains("well?")),
                "{w}x{h}\n{text}"
            );
            let all = flat.contains("registry");
            // What is left out is marked, and nothing is marked when all of it fits.
            assert_eq!(all, !flat.contains('…'), "{w}x{h}\n{text}");
            assert_eq!(text.lines().count(), usize::from(h));
        }
        let small = screen(&a, 30, 8, &theme());
        assert!(small.contains('…'), "{small}");
    }

    #[test]
    fn a_wide_mark_counts_as_the_cells_it_takes_in_a_box_and_a_wrap() {
        use crate::fmt::wrap;
        use unicode_width::UnicodeWidthStr;
        for line in wrap("日本語の文章はここで折り返される 日本語", 10) {
            assert!(line.width() <= 10, "{line:?}");
        }
        // A character wider than the line goes on a line of its own and the text goes on.
        assert_eq!(wrap("日日", 1), ["日", "日"]);
    }

    #[test]
    fn with_no_color_16_colors_or_only_ascii_every_tab_still_reads() {
        use crate::theme::Depth;
        use ratatui::style::Color;
        let (_d, mut a) = app();
        let plain = [
            ("no color, ascii", Theme::with(true, Depth::True, true)),
            ("16 colors, ascii", Theme::with(false, Depth::Ansi16, true)),
            ("no color", Theme::with(true, Depth::True, false)),
            ("16 colors", Theme::with(false, Depth::Ansi16, false)),
        ];
        for (name, theme) in plain {
            for (tab, essentials) in ESSENTIALS {
                a.tab = tab;
                for (w, h) in [(120, 40), (60, 16)] {
                    let buf = buffer(&a, w, h, &theme);
                    let text = screen(&a, w, h, &theme);
                    for want in essentials {
                        assert!(
                            text.contains(want),
                            "{name} {tab:?} {w}x{h}: {want}\n{text}"
                        );
                    }
                    for cell in buf.content() {
                        if theme.ascii {
                            assert!(
                                cell.symbol().is_ascii(),
                                "{name} {tab:?}: {:?}",
                                cell.symbol()
                            );
                        }
                        let named = |c: Color| !matches!(c, Color::Rgb(..) | Color::Indexed(_));
                        assert!(
                            named(cell.fg) && named(cell.bg),
                            "{name} {tab:?}: {:?}",
                            cell.fg
                        );
                        if theme.mono {
                            assert!(matches!(cell.fg, Color::Reset), "{name} {tab:?}");
                        }
                    }
                    // Where color and reverse video can't say it, the text does: the open tab in
                    // brackets, and a `>` where the border meets the cursor line.
                    if theme.marks() {
                        let bar = text.lines().nth(1).unwrap();
                        assert!(bar.contains(&format!("{}]", tab.title())), "{name}: {bar}");
                        if tab != Tab::Health {
                            assert!(
                                text.lines().any(|l| l.starts_with('>')),
                                "{name} {tab:?} {w}x{h}: no cursor mark\n{text}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_window_keeps_the_cursor_on_screen() {
        assert_eq!(window(0, 5, 10), 0);
        assert_eq!(window(50, 100, 10), 45);
        assert_eq!(window(99, 100, 10), 90);
    }
}
