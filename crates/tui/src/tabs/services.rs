//! **Services**: what ssoxy is doing for you right now and lately. The commands that keep running
//! (`run`, `mcp`, `web mcp`), the extension in each browser, how each site's session is read, and
//! the sites and MCP clients that used ssoxy in the last few minutes, with how it ended. Read from
//! the log (ADR 0042, 0051), the config file and the extension's host; nothing here asks a site.
use super::sites;
use crate::data::{Env, Event};
use crate::fmt::{ago, clip};
use crate::state::{App, Nav};
use crate::tabs::Tab;
use crate::theme::Theme;
use crate::view::{Listing, SHORT, cells, col, empty, heads, plan, window};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ssoxy_core::log::Timestamp;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const KEYS: &[(&str, &str)] = &[
    ("w", "window 5m/1h/24h"),
    ("Enter", "see it in the Log"),
    ("/", "filter"),
];

/// The windows of "lately": a label and its length in seconds.
pub const WINDOWS: [(&str, i64); 3] = [("5 minutes", 300), ("hour", 3600), ("24 hours", 86400)];

/// An ssoxy extension connected in a browser, as its host says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ext {
    /// `None` for one that doesn't say which browser it runs in.
    pub browser: Option<String>,
    pub version: Option<String>,
    /// Whether it speaks the protocol of this ssoxy.
    pub speaks: bool,
}

/// The extensions connected now, asking each browser's host who it serves (never the extension).
pub fn connected() -> Vec<Ext> {
    ssoxy_extension::connected()
        .into_iter()
        .map(|c| Ext {
            browser: c.browser.map(|b| b.kind().name().to_owned()),
            version: c.version.map(|v| crate::fmt::clean(&v)),
            speaks: c.protocol == Some(ssoxy_extension::PROTOCOL),
        })
        .collect()
}

/// How far from the start of a command (`at`, taken as it begins) its process may have started: it
/// began a moment before, and clocks and the times the platforms keep are not exact.
const START_BEFORE_SECONDS: i64 = 120;
const START_AFTER_SECONDS: i64 = 2;

/// Whether a process that started at `started` can be the command that began at `at`.
pub fn same_process(started: Timestamp, at: Timestamp) -> bool {
    let early = at.as_second() - started.as_second();
    (-START_AFTER_SECONDS..=START_BEFORE_SECONDS).contains(&early)
}

/// Whether process `pid` is the command whose `running` line says it began at `at`: it is running
/// as this user, it is not a system process, and it started when the command did. Where the start
/// can't be told, a running process is taken to be it.
fn is_that_process(env: &Env, pid: u32, at: Timestamp) -> bool {
    pid > 1
        && (env.alive)(pid)
        && (env.started)(pid).is_none_or(|started| same_process(started, at))
}

/// A command that is running now, or that is waiting for something.
#[derive(Clone, Debug)]
pub struct Proc {
    pub command: String,
    pub host: String,
    pub since: Timestamp,
    pub pid: u32,
    /// What it waits for, when it is a wait: `allow` or `sign_in`.
    pub reason: String,
    /// When the wait began, which is later than `since` for a command that serves for hours (a
    /// `web mcp`); `since` for a line with no start of its own.
    pub waited_since: Timestamp,
}

impl Proc {
    /// What the wait is for, in words.
    pub fn waits_for(&self) -> String {
        match self.reason.as_str() {
            "allow" => "you to allow the site in the extension".to_owned(),
            "sign_in" => "you to sign in".to_owned(),
            _ => String::new(),
        }
    }
}

/// The overlay: the process that draws the cards that say what ssoxy waits for (ADR 0057). ssoxy
/// starts it when a card is due and it leaves after ten seconds with nothing to show, so it is
/// mostly not running, and that is how it should be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlay {
    Running,
    /// Not running now; the next card starts it.
    #[default]
    Idle,
    /// No card would be shown, and why: `notify` is never, `SSOXY_NO_OPEN` is set, `CI` is set or
    /// there is no display.
    Off(&'static str),
}

impl Overlay {
    /// From why no card would be shown ([`ssoxy_core::overlay::off_because`], for the top-level
    /// `notify`; a site's own can differ) and whether the process is there, which is the stronger
    /// fact: a card is on screen whatever this process would say.
    pub fn of(off: Option<&'static str>, running: bool) -> Overlay {
        match (running, off) {
            (true, _) => Overlay::Running,
            (false, Some(why)) => Overlay::Off(why),
            (false, None) => Overlay::Idle,
        }
    }

    /// What the Services tab says, with what that means.
    pub fn says(self) -> String {
        match self {
            Overlay::Running => "overlay running: a card is on screen or just was".into(),
            Overlay::Idle => "overlay idle: the next card starts it".into(),
            Overlay::Off(why) => format!("overlay off: {why}"),
        }
    }
}

/// What one host did lately.
#[derive(Clone, Debug)]
pub struct Used {
    pub host: String,
    pub count: usize,
    /// How many of them ended in something that wants a look.
    pub problems: usize,
    pub last: Timestamp,
    pub last_what: String,
    pub last_outcome: String,
}

/// One MCP client's calls.
#[derive(Clone, Debug)]
pub struct Client {
    pub name: String,
    pub calls: usize,
    pub last: Timestamp,
}

/// How the session of some sites is read in one browser.
#[derive(Clone, Debug)]
pub struct MethodRow {
    pub browser: String,
    pub method: String,
    pub sites: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Data {
    pub running: Vec<Proc>,
    /// The commands that wait for the person now (a sign-in, an allow), from their lines in the
    /// log: those with a `waiting` field. The strip "Waiting now" shows them.
    pub waiting: Vec<Proc>,
    pub overlay: Overlay,
    /// `log.enabled` is `false`: nothing new is written, so nothing can be said to be running.
    pub log_off: bool,
    pub ext: Vec<Ext>,
    pub methods: Vec<MethodRow>,
    pub default_method: String,
    pub default_browser: Option<String>,
    /// Per [`WINDOWS`] entry.
    pub used: [Vec<Used>; 3],
    pub clients: [Vec<Client>; 3],
    /// Uses in each of the last [`RATE_MINUTES`] minutes, the oldest first.
    pub rate: Vec<u32>,
}

/// How many minutes the chart of uses per minute covers.
pub const RATE_MINUTES: usize = 60;

/// The bars of a chart: `▁` for none, then eight heights, the tallest for the busiest minute.
pub fn bars(counts: &[u32]) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let top = counts.iter().copied().max().unwrap_or(0);
    counts
        .iter()
        .map(|&n| match (n, top) {
            (0, _) | (_, 0) => LEVELS[0],
            (n, top) => LEVELS[(1 + (n as usize * 7).saturating_sub(1) / top as usize).min(7)],
        })
        .collect()
}

/// The chart of uses per minute, in `width` columns: the newest minutes that fit, ending at now,
/// with the busiest of those after it, so that the line is never cut where the newest bars are.
fn rate_line(rate: &[u32], width: usize, t: &Theme) -> Line<'static> {
    // "  ", the number of minutes and "m ", the bars, and the label.
    let shown_of = |peak: u32| {
        let label = format!(" most {peak}/min");
        let room = width.saturating_sub(6 + label.chars().count());
        (room.min(rate.len()), label)
    };
    let (n, _) = shown_of(rate.iter().copied().max().unwrap_or(0));
    let shown = &rate[rate.len() - n..];
    let (_, label) = shown_of(shown.iter().copied().max().unwrap_or(0));
    Line::from(vec![
        Span::styled(format!("  {n:>2}m "), t.faint()),
        Span::styled(bars(shown), t.accent()),
        Span::styled(label, t.faint()),
    ])
}

/// Whether the line only says that something has begun or is waiting: it is not a use yet.
fn begun(e: &Event) -> bool {
    matches!(e.outcome.as_str(), "running" | "waiting" | "acting")
}

/// The kinds of line that say a site or a client used ssoxy.
const USES: &[&str] = &["run", "mcp", "request", "cookies", "web", "tool", "action"];

/// The commands whose `running` line has no ending line: they ran, or still run. A wait is a line
/// with a `waiting` field, and it lasts until the same process writes another line, since a
/// command that keeps running (`mcp`) may wait for you and then go on; a line with outcome
/// `waiting` and no field is not a wait at all.
pub fn unended(events: &[Arc<Event>]) -> Vec<Proc> {
    let ended: HashSet<(&str, &str, Option<Timestamp>)> = events
        .iter()
        .filter(|e| !matches!(e.outcome.as_str(), "running" | "waiting") && e.pid.is_none())
        .map(|e| (e.kind.as_str(), e.what.as_str(), e.at))
        .collect();
    // The newest line of each process, by place in the list (newest first).
    let mut latest: HashMap<u32, usize> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        if let Some(pid) = e.pid {
            latest.entry(pid).or_insert(i);
        }
    }
    events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.outcome.as_str(), "running" | "waiting"))
        .filter(|(i, e)| match (e.reason.is_empty(), e.outcome.as_str()) {
            (true, outcome) => outcome == "running",
            (false, _) => e.pid.and_then(|p| latest.get(&p)) == Some(i),
        })
        .map(|(_, e)| e)
        .filter_map(|e| Some((e, e.pid?, e.at?)))
        .filter(|(e, ..)| !ended.contains(&(e.kind.as_str(), e.what.as_str(), e.at)))
        .map(|(e, pid, since)| Proc {
            command: e.what.clone(),
            host: e.host.clone(),
            since,
            pid,
            reason: e.reason.clone(),
            waited_since: e.since.unwrap_or(since),
        })
        .collect()
}

pub fn load(
    env: &Env,
    now: Timestamp,
    events: &[Arc<Event>],
    unended: &[Proc],
    sites: &sites::Data,
    ext: &[Ext],
) -> Data {
    let mut data = Data {
        ext: ext.to_vec(),
        default_method: sites.default_method.clone(),
        default_browser: sites.default_browser.clone(),
        ..Data::default()
    };
    // Uses per minute: the lines that say something was used, by the minute they ended in.
    data.rate = vec![0; RATE_MINUTES];
    for e in events {
        let Some(at) = e.at else { continue };
        let ago = (now.as_second() - at.as_second()).max(0) as usize / 60;
        if ago >= RATE_MINUTES {
            break; // newest first: the rest is older
        }
        if USES.contains(&e.kind.as_str()) && !begun(e) {
            data.rate[RATE_MINUTES - 1 - ago] += 1;
        }
    }
    // A command is running while its `running` line has no ending and its process is there.
    for c in unended {
        // Written again after a rotation of the log: one entry for each.
        let list = match c.reason.is_empty() {
            true => &mut data.running,
            false => &mut data.waiting,
        };
        if is_that_process(env, c.pid, c.since)
            && !list.iter().any(|p| p.pid == c.pid && p.since == c.since)
        {
            list.push(c.clone());
        }
    }
    // How each site's session is read, and `ssoxy web`'s: one row for each browser and method.
    let web = (
        sites
            .web_browser
            .clone()
            .unwrap_or_else(|| "auto".to_owned()),
        sites.web_method.clone(),
        "ssoxy web".to_owned(),
    );
    let each = sites.sites.iter().map(|s| {
        let browser = s
            .browser_set
            .clone()
            .or_else(|| sites.default_browser.clone())
            .unwrap_or_else(|| "auto".to_owned());
        (browser, s.method.clone(), s.name.clone())
    });
    for (browser, method, name) in std::iter::once(web).chain(each) {
        match data
            .methods
            .iter_mut()
            .find(|m| m.browser == browser && m.method == method)
        {
            Some(m) => m.sites.push(name),
            None => data.methods.push(MethodRow {
                browser,
                method,
                sites: vec![name],
            }),
        }
    }
    // What was used, per window, newest lines first: one pass over the lines of the last day, each
    // counted in the windows it falls in. The hosts and clients are looked up by name.
    let longest = WINDOWS.iter().map(|(_, s)| *s).max().unwrap_or(0);
    let mut used_at: [HashMap<&str, usize>; 3] = Default::default();
    let mut client_at: [HashMap<&str, usize>; 3] = Default::default();
    for e in events {
        let Some(at) = e.at else { continue };
        let age = now.as_second() - at.as_second();
        if age > longest {
            break; // newest first: the rest is older
        }
        if !USES.contains(&e.kind.as_str()) || begun(e) {
            continue;
        }
        let host = if e.host.is_empty() {
            "(no single site)"
        } else {
            e.host.as_str()
        };
        for (w, (_, seconds)) in WINDOWS.iter().enumerate() {
            if age > *seconds {
                continue;
            }
            let used = &mut data.used[w];
            match used_at[w].get(host) {
                Some(&i) => {
                    used[i].count += 1;
                    used[i].problems += usize::from(e.is_problem());
                }
                None => {
                    used_at[w].insert(host, used.len());
                    used.push(Used {
                        host: host.to_owned(),
                        count: 1,
                        problems: usize::from(e.is_problem()),
                        last: at,
                        last_what: e.what.clone(),
                        last_outcome: e.outcome.clone(),
                    });
                }
            }
            if !e.client.is_empty() {
                let clients = &mut data.clients[w];
                match client_at[w].get(e.client.as_str()) {
                    Some(&i) => clients[i].calls += 1,
                    None => {
                        client_at[w].insert(&e.client, clients.len());
                        clients.push(Client {
                            name: e.client.clone(),
                            calls: 1,
                            last: at,
                        });
                    }
                }
            }
        }
    }
    data
}

pub struct State {
    /// Which of [`WINDOWS`]: the hour to begin with.
    pub window: usize,
    pub sel: usize,
    pub filter: String,
}

impl Default for State {
    fn default() -> State {
        State {
            window: 1,
            sel: 0,
            filter: String::new(),
        }
    }
}

/// The hosts of the window the filter lets through.
pub fn used(app: &App) -> Vec<&Used> {
    let words: Vec<String> = app
        .services
        .filter
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    app.snap.services.used[app.services.window.min(2)]
        .iter()
        .filter(|u| {
            let hay = format!("{} {} {}", u.host, u.last_what, u.last_outcome).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

pub fn key(app: &mut App, k: KeyEvent) {
    if let Some(nav) = Nav::of(&k) {
        app.services.sel = nav.apply(app.services.sel, used(app).len());
        return;
    }
    match k.code {
        KeyCode::Char('w') => {
            app.services.window = (app.services.window + 1) % WINDOWS.len();
            app.services.sel = 0;
        }
        KeyCode::Char('r') => {
            app.reload();
            app.say("Read the files again", false);
        }
        KeyCode::Enter => {
            let list = used(app);
            if let Some(u) = list.get(app.services.sel.min(list.len().saturating_sub(1))) {
                let host = u.host.clone();
                if !host.starts_with('(') {
                    app.tab = Tab::Log;
                    app.log.filter = host;
                    // The filters of the Log tab would hide the host's lines.
                    app.log.errors = false;
                    app.log.kind = None;
                    super::log::follow(app);
                }
            }
        }
        _ => {}
    }
}

/// The lines of what is in use now, at most `room` of them: the commands that run through ssoxy.
fn running_lines<'a>(d: &'a Data, now: Timestamp, room: usize, t: &Theme) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = d
        .running
        .iter()
        .take(room)
        .map(|p| {
            Line::from(vec![
                Span::styled("● ", t.accent()),
                Span::styled(format!("{:<12}", clip(&p.command, 12)), t.bold()),
                Span::raw(format!("{:<28}", clip(&p.host, 28))),
                Span::styled(
                    format!("for {:<6} pid {}", ago(now, p.since), p.pid),
                    t.faint(),
                ),
            ])
        })
        .collect();
    let more = d.running.len().saturating_sub(room);
    if more > 0 && room > 0 {
        let last = lines.len() - 1;
        lines[last] = Line::styled(format!("● and {} more running", more + 1), t.accent());
    }
    if d.log_off {
        lines.push(Line::styled(
            "The log is off (`log.enabled` in the config file): ssoxy can't say what is in use.",
            t.warn(),
        ));
    } else if lines.is_empty() {
        lines.push(Line::styled(
            "Nothing is running through ssoxy right now.",
            t.faint(),
        ));
    }
    lines
}

/// The strip of what waits for the person now.
fn waiting_lines<'a>(d: &'a Data, now: Timestamp, room: usize, t: &Theme) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = d
        .waiting
        .iter()
        .take(room)
        .map(|p| {
            Line::from(vec![
                Span::styled("◆ ", t.warn()),
                Span::styled(format!("{} ", clip(&p.host, 28)), t.bold()),
                Span::raw(format!("waits for {}", clip(&p.waits_for(), 48))),
                Span::styled(
                    format!(
                        "  {} for {}, pid {}",
                        clip(&p.command, 14),
                        ago(now, p.waited_since),
                        p.pid
                    ),
                    t.faint(),
                ),
            ])
        })
        .collect();
    let more = d.waiting.len().saturating_sub(room);
    if more > 0 && room > 0 {
        let last = lines.len() - 1;
        lines[last] = Line::styled(format!("◆ and {} more waiting", more + 1), t.warn());
    }
    lines
}

pub fn draw(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let d = &app.snap.services;
    let now = app.snap.at.unwrap_or(Timestamp::UNIX_EPOCH);
    // Where there is room: what runs, what waits for the person, the extension and how each
    // session is read, and what was used. A shorter screen keeps what runs and what was used.
    let tall = area.height >= SHORT;
    let running_room = match (tall, area.height >= 12) {
        (true, _) => 4,
        (false, true) => 2,
        (false, false) => 1,
    };
    let waiting_room = if tall { 3 } else { 1 };
    let waiting_h = match d.waiting.len() {
        0 => 0,
        n => (n.min(waiting_room) + 2) as u16,
    };
    let middle_h = if tall { 7 } else { 0 };
    // The list of what was used keeps four lines; what runs gives way to what waits, and gives up its
    // box where there is not room for a line in it.
    let avail = area.height.saturating_sub(4);
    let mut running_h = (d.running.len().clamp(1, running_room) + 2) as u16;
    if running_h + waiting_h + middle_h > avail {
        running_h = avail.saturating_sub(waiting_h + middle_h);
    }
    if running_h < 3 {
        running_h = 0;
    }
    let [top, strip, middle, bottom] = Layout::vertical([
        Constraint::Length(running_h),
        Constraint::Length(waiting_h),
        Constraint::Length(middle_h),
        Constraint::Min(4),
    ])
    .areas(area);
    // In use now.
    if running_h > 0 {
        let room = usize::from(running_h - 2);
        f.render_widget(
            Paragraph::new(running_lines(d, now, room, t)).block(t.block(" In use now ")),
            top,
        );
    }
    if waiting_h > 0 {
        f.render_widget(
            Paragraph::new(waiting_lines(d, now, waiting_room, t))
                .block(t.block(" Waiting now: ssoxy needs you "))
                .style(t.warn()),
            strip,
        );
    }
    if middle_h > 0 {
        extension_and_methods(f, middle, d, t);
    }
    used_list(f, bottom, app, now, t);
}

/// The extension in each browser, and how each session is read.
fn extension_and_methods(f: &mut Frame, middle: Rect, d: &Data, t: &Theme) {
    let [ext_area, methods_area] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(middle);
    // Rows are wrapped here, not by the paragraph, so that they are counted: the overlay keeps its
    // rows at the end of the box, whatever the number of browsers and however far they wrap.
    let (rows, inner) = (
        usize::from(middle.height.saturating_sub(2)),
        usize::from(ext_area.width.saturating_sub(4)),
    );
    let entry = |mark: &str, style: Style, text: &str| -> Vec<Line<'static>> {
        crate::fmt::wrap(text, inner)
            .into_iter()
            .enumerate()
            .map(|(i, row)| match i {
                0 => Line::from(vec![
                    Span::styled(format!("{mark} "), style),
                    Span::raw(row),
                ]),
                _ => Line::from(format!("  {row}")),
            })
            .collect()
    };
    let mut browsers: Vec<Vec<Line>> = d
        .ext
        .iter()
        .map(|e| {
            let name = e.browser.as_deref().unwrap_or("a browser");
            let version = e.version.as_deref().unwrap_or("unknown version");
            let (style, note) = match (
                e.speaks,
                ssoxy_extension::protocol::update_to(e.version.as_deref()),
            ) {
                (false, _) => (t.warn(), " (speaks another protocol: update it)"),
                (true, Some(_)) => (t.warn(), " (older than this ssoxy needs: update it)"),
                (true, None) => (t.ok(), ""),
            };
            entry("●", style, &format!("{name}, extension {version}{note}"))
        })
        .collect();
    if browsers.is_empty() {
        browsers.push(vec![
            Line::styled("Connected in no browser.", t.faint()),
            Line::styled("Health explains what is missing.", t.faint()),
        ]);
    }
    let overlay = match d.overlay {
        Overlay::Running => entry("●", t.ok(), &d.overlay.says()),
        _ => entry("·", t.faint(), &d.overlay.says())
            .into_iter()
            .map(|l| l.style(t.faint()))
            .collect(),
    };
    let room = rows.saturating_sub(overlay.len());
    let mut ext: Vec<Line> = Vec::new();
    if browsers.iter().map(Vec::len).sum::<usize>() <= room {
        ext.extend(browsers.into_iter().flatten());
    } else if room > 0 {
        // Some do not fit: the row that counts them is kept, the browsers go in order into the
        // rest, and the first that does not fit and all after it are counted, never a part of one.
        let keep = room - 1;
        let mut hidden = 0;
        for b in browsers {
            match hidden == 0 && ext.len() + b.len() <= keep {
                true => ext.extend(b),
                false => hidden += 1,
            }
        }
        ext.push(Line::styled(format!("… and {hidden} more"), t.faint()));
    }
    ext.extend(overlay);
    ext.truncate(rows);
    f.render_widget(
        Paragraph::new(ext).block(t.block(" Extension and overlay ")),
        ext_area,
    );
    let mut methods: Vec<Line> = vec![Line::styled(
        format!(
            "default: {} in {}",
            d.default_method,
            d.default_browser
                .as_deref()
                .unwrap_or("the browser that answers")
        ),
        t.faint(),
    )];
    methods.extend(d.methods.iter().map(|m| {
        Line::from(vec![
            Span::styled(format!("{:<10} {:<10} ", m.browser, m.method), t.bold()),
            Span::raw(clip(&m.sites.join(", "), 40)),
        ])
    }));
    f.render_widget(
        Paragraph::new(methods).block(t.block(" How each session is read ")),
        methods_area,
    );
}

/// What was used lately: the chart, and a row for each site.
fn used_list(f: &mut Frame, bottom: Rect, app: &App, now: Timestamp, t: &Theme) {
    let d = &app.snap.services;
    let w = app.services.window.min(2);
    let title = format!(" Used in the last {} ", WINDOWS[w].0);
    let list = used(app);
    if list.is_empty() {
        let text = match app.services.filter.is_empty() {
            true if app.snap.events.is_empty() => {
                "ssoxy has not been used yet. Health checks the setup, Sites allows the hosts that may use your session, Settings sets the defaults."
            }
            true => "Nothing used ssoxy in this window. `w` widens it.",
            false => "Nothing matches the filter in this window.",
        };
        return empty(f, bottom, &title, text, t);
    }
    let [left, right] = if bottom.width >= 120 && !d.clients[w].is_empty() {
        Layout::horizontal([Constraint::Percentage(68), Constraint::Percentage(32)]).areas(bottom)
    } else {
        [bottom, Rect::default()]
    };
    let sel = app.services.sel.min(list.len() - 1);
    let chart = usize::from(bottom.height >= 9);
    let height = usize::from(left.height.saturating_sub(3)).saturating_sub(chart);
    let from = window(sel, list.len(), height);
    let mut lines = Vec::new();
    let mut items = Vec::new();
    if bottom.height >= 9 {
        lines.push(rate_line(
            &d.rate,
            usize::from(left.width.saturating_sub(2)),
            t,
        ));
        items.push(None);
    }
    let cols = [
        col("SITE", 30, 12, 9),
        col("USES", 5, 4, 8).right(),
        col("PROBLEMS", 8, 8, 4).right(),
        col("LAST", 8, 6, 5),
        col("WHAT", 18, 8, 3),
        col("RESULT", 12, 8, 7),
    ];
    let plan = plan(&cols, usize::from(left.width.saturating_sub(2)));
    lines.push(heads(&cols, &plan, t));
    items.push(None);
    for (i, u) in list.iter().enumerate().skip(from).take(height) {
        let on = i == sel;
        let style = |own| if on { t.selected() } else { own };
        let texts = vec![
            (u.host.clone(), style(Style::new())),
            (u.count.to_string(), style(Style::new())),
            (
                u.problems.to_string(),
                style(if u.problems > 0 { t.warn() } else { t.faint() }),
            ),
            (format!("{} ago", ago(now, u.last)), style(t.faint())),
            (u.last_what.clone(), style(Style::new())),
            (u.last_outcome.clone(), style(t.outcome(&u.last_outcome))),
        ];
        let line = Line::from(cells(&cols, &plan, texts));
        lines.push(if on { line.style(t.selected()) } else { line });
        items.push(Some(i));
    }
    crate::view::list(
        f,
        left,
        app,
        Listing {
            title,
            lines,
            // Only the lines that fit were made.
            at: 0,
            items,
            sel,
            total: list.len(),
        },
        t,
    );
    if right.width > 0 {
        let mut lines: Vec<Line> = vec![Line::styled(
            format!("{:<18} {:>5}  LAST", "CLIENT", "CALLS"),
            t.faint(),
        )];
        lines.extend(
            d.clients[w]
                .iter()
                .take(usize::from(right.height.saturating_sub(3)))
                .map(|c| {
                    Line::raw(format!(
                        "{:<18} {:>5}  {} ago",
                        clip(&c.name, 18),
                        c.calls,
                        ago(now, c.last)
                    ))
                }),
        );
        f.render_widget(Paragraph::new(lines).block(t.block(" MCP clients ")), right);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests_support::*;

    /// The fixture's log and four lines of commands that wait for the person: one still waiting for
    /// an allow, one for a sign-in, one that has ended, and one whose process is gone.
    fn with_waits() -> String {
        format!(
            "{}{}",
            crate::data::tests::LOG,
            concat!(
                r#"{"event":"web","at":"2026-12-10T11:30:00Z","command":"web fetch","host":"wiki.example.com","outcome":"waiting","waiting":"allow","pid":5151}"#,
                "\n",
                r#"{"event":"run","at":"2026-12-10T11:30:00Z","command":"run","host":"grafana.example.com","outcome":"waiting","waiting":"sign_in","pid":5353}"#,
                "\n",
                r#"{"event":"web","at":"2026-12-10T11:30:00Z","command":"web search","host":"over.example.com","outcome":"waiting","waiting":"allow","pid":5454}"#,
                "\n",
                r#"{"event":"web","at":"2026-12-10T11:30:00Z","command":"web search","host":"over.example.com","outcome":"done","duration_ms":9000}"#,
                "\n",
                r#"{"event":"web","at":"2026-12-10T11:30:00Z","command":"web fetch","host":"gone.example.com","outcome":"waiting","waiting":"allow","pid":5252}"#,
                "\n",
            )
        )
    }

    #[test]
    fn a_wait_needs_its_field_with_a_word_the_dashboard_knows_and_ends_with_the_next_line_of_its_process()
     {
        let line = |at: &str, outcome: &str, field: &str, host: &str, pid: u32| {
            format!(
                r#"{{"event":"web","at":"2026-12-10T{at}Z","command":"web fetch","host":"{host}","outcome":"{outcome}"{field},"pid":{pid}}}"#
            ) + "\n"
        };
        let log = [
            // Outcome `waiting` and no field: not a wait.
            line("11:30:00", "waiting", "", "nofield.example", 6001),
            // A word the dashboard does not know is not shown, and the line is not a wait.
            line(
                "11:30:00",
                "waiting",
                r#","waiting":"\u001b[2Jpay""#,
                "odd.example",
                6002,
            ),
            // A wait that is answered: the same process writes its next line.
            line(
                "11:30:00",
                "running",
                r#","waiting":"allow""#,
                "answered.example",
                6003,
            ),
            line("11:31:00", "running", "", "answered.example", 6003),
            // A wait that is not.
            line(
                "11:32:00",
                "running",
                r#","waiting":"sign_in""#,
                "open.example",
                6004,
            ),
        ]
        .concat();
        let (_d, a) = app_with(CONFIG, &log);
        let waits: Vec<_> = a
            .snap
            .services
            .waiting
            .iter()
            .map(|p| (p.host.as_str(), p.waits_for()))
            .collect();
        assert_eq!(waits, [("open.example", "you to sign in".to_owned())]);
        let running: Vec<_> = a.snap.services.running.iter().map(|p| p.pid).collect();
        assert!(
            running.contains(&6003) && !running.contains(&6001),
            "{running:?}"
        );
        let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true));
        assert!(!text.contains("pay") && !text.contains("nofield"), "{text}");
    }

    #[test]
    fn a_wait_is_aged_from_when_it_began_and_not_from_when_its_command_did() {
        // A `web mcp` that began at 08:30 and has waited since 11:59, and a line with no start of
        // its own, as an older ssoxy wrote it.
        let log = format!(
            "{}{}\n{}\n",
            crate::data::tests::LOG,
            r#"{"event":"web","at":"2026-12-10T08:30:00Z","command":"web mcp","host":"late.example","outcome":"waiting","waiting":"allow","since":"2026-12-10T11:59:00Z","pid":7001}"#,
            r#"{"event":"web","at":"2026-12-10T08:30:00Z","command":"web fetch","host":"old.example","outcome":"waiting","waiting":"allow","pid":7002}"#,
        );
        let (_d, mut a) = app_with(CONFIG, &log);
        // Both processes started with their commands, at 08:30.
        a.env.started = |_| "2026-12-10T08:30:00Z".parse().ok();
        a.reload();
        let text = crate::view::screen(&a, 140, 40, &crate::theme::Theme::new(true, true));
        assert!(text.contains("web mcp for 1m, pid 7001"), "{text}");
        assert!(text.contains("web fetch for 3h, pid 7002"), "{text}");
    }

    /// A `web mcp` that swapped itself for a new one (ADR 0084): the relay the host started and
    /// each worker write their lines under the relay's pid and `at`. That is one process for the
    /// dashboard, and a wait of the second worker, hours into the process's life, still shows.
    #[test]
    fn a_server_that_swapped_is_one_process_and_the_wait_of_its_second_worker_shows() {
        let at = r#""at":"2026-12-10T08:30:00Z","command":"web mcp""#;
        let log = format!(
            "{}{}\n",
            crate::data::tests::LOG,
            [
                // The relay's line, a wait of the first worker and the line that ends it, and a
                // wait of the second worker, hours after the process began.
                format!(r#"{{"event":"web",{at},"outcome":"running","pid":9001}}"#),
                format!(
                    r#"{{"event":"web",{at},"host":"early.example","outcome":"waiting","waiting":"allow","since":"2026-12-10T08:40:00Z","pid":9001}}"#
                ),
                format!(r#"{{"event":"web",{at},"outcome":"running","pid":9001}}"#),
                format!(
                    r#"{{"event":"web",{at},"host":"late.example","outcome":"waiting","waiting":"allow","since":"2026-12-10T11:59:00Z","pid":9001}}"#
                ),
            ]
            .join("\n"),
        );
        let (_d, mut a) = app_with(CONFIG, &log);
        a.env.started = |_| "2026-12-10T08:30:00Z".parse().ok();
        a.reload();
        let rows = a.snap.services.running.iter().filter(|p| p.pid == 9001);
        assert_eq!(rows.count(), 1, "{:?}", a.snap.services.running);
        let waits: Vec<_> = a
            .snap
            .services
            .waiting
            .iter()
            .map(|p| (&p.host[..], p.pid))
            .collect();
        assert_eq!(waits, [("late.example", 9001)]);
    }

    #[test]
    fn what_waits_for_the_person_shows_in_its_own_strip_while_it_waits_and_not_after() {
        let (dir, mut a) = app_with(CONFIG, &with_waits());
        a.env.alive = |pid| pid != 5252;
        a.reload();
        let waits: Vec<_> = a
            .snap
            .services
            .waiting
            .iter()
            .map(|p| (p.host.as_str(), p.reason.as_str(), p.pid))
            .collect();
        assert_eq!(
            waits,
            // Newest first; lines of the same second, the later written first.
            [
                ("grafana.example.com", "sign_in", 5353),
                ("wiki.example.com", "allow", 5151)
            ],
            "the ended one and the one whose process is gone are not waiting"
        );
        // A wait is not a use, and not a problem, and is not in the list of what runs.
        assert_eq!(a.snap.services.running.len(), 1);
        let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true));
        for want in [
            "Waiting now: ssoxy needs you",
            "wiki.example.com waits for you to allow the site in the extension",
            "grafana.example.com waits for you to sign in",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("over.example.com waits"));
        assert!(
            !a.snap.services.used[1]
                .iter()
                .any(|u| u.host == "wiki.example.com")
        );
        assert!(
            a.snap
                .events
                .iter()
                .filter(|e| e.outcome == "waiting")
                .all(|e| !e.is_problem())
        );
        // The wait ends: its command writes its end line, and the strip is gone.
        let mut log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        log.push_str(r#"{"event":"web","at":"2026-12-10T11:30:00Z","command":"web fetch","host":"wiki.example.com","outcome":"done","duration_ms":50}"#);
        log.push('\n');
        std::fs::write(dir.path().join("log.jsonl"), log).unwrap();
        a.reload();
        assert_eq!(a.snap.services.waiting.len(), 1);
        // With the log off, no line is news.
        let (_d, mut off) = app_with(r#"{"log": {"enabled": false}}"#, &with_waits());
        off.reload();
        assert!(off.snap.services.waiting.is_empty());
    }

    #[test]
    fn a_first_run_says_what_to_do() {
        let (_d, mut a) = app_with("", "");
        let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, false));
        assert!(text.contains("has not been used yet"), "{text}");
        for tab in crate::tabs::Tab::ALL {
            a.tab = tab;
            let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, false));
            assert!(text.contains(tab.title()), "{text}");
        }
    }

    /// Five uses in the minute that just ended, one half an hour ago.
    const BUSY: &str = concat!(
        r#"{"event":"run","at":"2026-12-10T11:59:30Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:59:31Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:59:32Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:59:33Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:59:34Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:30:00Z","command":"run","host":"a.example.com","outcome":"done","exit":0,"duration_ms":10}"#,
        "\n",
    );

    /// The newest bar and the busiest minute are on the screen at the sizes the dashboard opens
    /// in: what does not fit is the oldest minutes, never the newest.
    #[test]
    fn the_chart_keeps_the_newest_minutes_and_its_label_at_every_width() {
        let (_d, a) = app_with(CONFIG, BUSY);
        for (w, h) in [(80, 24), (60, 24), (60, 12), (120, 40), (200, 60)] {
            let text = crate::view::screen(&a, w, h, &crate::theme::Theme::new(true, false));
            let line = text.lines().find(|l| l.contains("most "));
            if h == 12 {
                // Too short for the chart: it is left out whole, not cut.
                assert!(
                    line.is_none() || line.unwrap().contains("most 5/min"),
                    "{text}"
                );
                continue;
            }
            let line = line.unwrap_or_else(|| panic!("{w}x{h}: no chart\n{text}"));
            assert!(line.contains("█ most 5/min"), "{w}x{h}: {line}\n{text}");
            assert!(line.trim_end().ends_with('│'), "{w}x{h}: {line}");
        }
    }

    #[test]
    fn a_line_narrower_than_its_label_draws_no_bars_and_does_not_panic() {
        let t = crate::theme::Theme::new(true, false);
        for width in 0..40 {
            let line = rate_line(&[0, 3, 1, 5], width, &t);
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(text.chars().count() <= width.max(6 + 12), "{width}: {text}");
        }
    }

    #[test]
    fn the_bars_scale_to_the_busiest_minute() {
        assert_eq!(bars(&[]), "");
        assert_eq!(bars(&[0, 0, 0]), "▁▁▁");
        assert_eq!(bars(&[0, 1, 4, 8]), "▁▂▅█");
        // One use in a quiet hour is a bar, not nothing.
        assert_eq!(bars(&[0, 0, 1]), "▁▁█");
        assert_eq!(bars(&[1, 1000]), "▂█");
    }

    #[test]
    fn uses_are_counted_per_minute_and_a_running_line_is_not_a_use() {
        let (_d, a) = app();
        let rate = &a.snap.services.rate;
        assert_eq!(rate.len(), RATE_MINUTES);
        // The fixture's log, at 12:00: the action of 11:59:00 and the web fetch of 11:58:30 are
        // in the minute that began 1 minute ago, the tool call of 11:58 in the one before, and the
        // runs of 11:55, 11:50 and 11:40 further back. The two `running` lines are no use.
        assert_eq!(rate.iter().sum::<u32>(), 6, "{rate:?}");
        assert_eq!(rate[RATE_MINUTES - 2], 2);
        assert_eq!(rate[RATE_MINUTES - 3], 1);
        assert_eq!(rate[RATE_MINUTES - 6], 1);
        assert_eq!(rate[RATE_MINUTES - 11], 1);
        assert_eq!(rate[RATE_MINUTES - 21], 1);
    }

    #[test]
    fn only_a_command_that_has_not_ended_and_is_alive_is_running() {
        let (_dir, a) = app();
        // `alive` of the test env says yes to every pid. 4242 began and never ended; 4343 ended.
        let d = &a.snap.services;
        assert_eq!(d.running.len(), 1, "{:?}", d.running);
        assert_eq!(
            (d.running[0].command.as_str(), d.running[0].pid),
            ("mcp", 4242)
        );
        assert_eq!(d.running[0].host, "mcp.example.com");
    }

    #[test]
    fn a_process_that_started_at_another_time_is_not_the_command() {
        let at = |t: &str| t.parse::<Timestamp>().unwrap();
        let began = at("2026-12-10T11:30:00Z");
        assert!(same_process(at("2026-12-10T11:29:59Z"), began));
        assert!(same_process(at("2026-12-10T11:30:01Z"), began));
        assert!(same_process(at("2026-12-10T11:28:30Z"), began));
        // Started after the command, or long before it: the id was given to another program.
        assert!(!same_process(at("2026-12-10T11:30:10Z"), began));
        assert!(!same_process(at("2026-12-10T10:00:00Z"), began));
        let (_dir, mut a) = app();
        a.env.started = |_| "2026-12-10T11:59:00Z".parse().ok();
        let snap = crate::data::Loader::quiet().load(&a.env, (a.env.now)());
        assert!(snap.services.running.is_empty());
        // Unknown start: the running process is taken for the command.
        a.env.started = |_| None;
        let snap = crate::data::Loader::quiet().load(&a.env, (a.env.now)());
        assert_eq!(snap.services.running.len(), 1);
    }

    #[test]
    fn pid_zero_and_one_are_never_a_command_and_a_rewritten_line_is_listed_once() {
        let log = concat!(
            r#"{"event":"mcp","at":"2026-12-10T11:30:00Z","command":"mcp","host":"a.example","outcome":"running","pid":0}"#,
            "\n",
            r#"{"event":"mcp","at":"2026-12-10T11:30:00Z","command":"mcp","host":"a.example","outcome":"running","pid":1}"#,
            "\n",
            r#"{"event":"mcp","at":"2026-12-10T11:30:00Z","command":"mcp","host":"a.example","outcome":"running","pid":4242}"#,
            "\n",
            r#"{"event":"mcp","at":"2026-12-10T11:30:00Z","command":"mcp","host":"a.example","outcome":"running","pid":4242}"#,
            "\n",
        );
        let (_dir, a) = app_with(CONFIG, log);
        assert_eq!(
            a.snap.services.running.len(),
            1,
            "{:?}",
            a.snap.services.running
        );
        assert_eq!(a.snap.services.running[0].pid, 4242);
    }

    #[test]
    fn a_process_that_is_gone_is_not_running() {
        let (dir, mut a) = app();
        a.env.alive = |_| false;
        let snap =
            crate::data::Loader::quiet().load(&a.env, "2026-12-10T12:00:00Z".parse().unwrap());
        assert!(snap.services.running.is_empty());
        drop(dir);
    }

    #[test]
    fn the_hours_count_uses_and_problems_per_host_and_per_client() {
        let (_dir, a) = app();
        let hour = &a.snap.services.used[1];
        let www = hour.iter().find(|u| u.host == "www.example.com").unwrap();
        // One tool call that was done and one fetch that failed.
        assert_eq!((www.count, www.problems), (2, 1));
        assert_eq!(www.last_outcome, "failed");
        let nope = hour.iter().find(|u| u.host == "nope.example").unwrap();
        assert_eq!(
            (nope.count, nope.problems, nope.last_outcome.as_str()),
            (1, 1, "needs_user")
        );
        // The five-minute window holds only what the last five minutes did.
        assert!(
            a.snap.services.used[0]
                .iter()
                .all(|u| u.host != "grafana.example.com")
        );
        assert_eq!(a.snap.services.clients[1].len(), 1);
        assert_eq!(a.snap.services.clients[1][0].calls, 2);
        // The running line is not a use.
        assert!(hour.iter().all(|u| u.host != "mcp.example.com"));
    }

    #[test]
    fn methods_are_grouped_by_browser() {
        let (_dir, a) = app();
        let m = &a.snap.services.methods;
        assert!(
            m.iter()
                .any(|r| r.browser == "brave" && r.method == "cookies" && r.sites == ["grafana"])
        );
        assert!(m.iter().any(|r| r.browser == "auto"
            && r.method == "extension"
            && r.sites == ["ssoxy web", "wiki"]));
    }

    #[test]
    fn w_widens_the_window_and_enter_opens_the_host_in_the_log() {
        let (_dir, mut a) = app();
        assert_eq!(a.tab, Tab::Services);
        a.key(press(KeyCode::Char('w')));
        assert_eq!(a.services.window, 2);
        a.key(press(KeyCode::Enter));
        assert_eq!(a.tab, Tab::Log);
        assert!(!a.log.filter.is_empty());
        assert!(
            crate::tabs::log::shown(&a)
                .iter()
                .all(|e| e.host == a.log.filter)
        );
    }

    #[test]
    fn the_lines_ssoxy_writes_for_a_wait_are_the_ones_the_strip_reads() {
        use ssoxy_core::log::{Command, Outcome, Running, WaitFor};
        // Written with the types the commands write them with, not by hand: this is the contract
        // between what a process says of itself and what the dashboard reads (ADR 0059).
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log.jsonl");
        let at: Timestamp = "2026-12-10T11:30:00Z".parse().unwrap();
        let since: Timestamp = "2026-12-10T11:58:00Z".parse().unwrap();
        let say = |command: &str, host: &str, outcome, waiting, pid| {
            Running {
                at,
                command,
                host: Some(host.to_owned()),
                outcome,
                pid,
                waiting,
                since: waiting.map(|_| since),
            }
            .write(&file)
            .unwrap();
        };
        // Waits for an allow: `web fetch`, alone; `web mcp`, which then goes on.
        say(
            "web fetch",
            "wiki.example.com",
            Outcome::Waiting,
            Some(WaitFor::Allow),
            7001,
        );
        say(
            "web mcp",
            "docs.example.com",
            Outcome::Waiting,
            Some(WaitFor::Allow),
            7002,
        );
        say("web mcp", "docs.example.com", Outcome::Running, None, 7002);
        // Waits for a sign-in, and ends with the command's own line.
        say(
            "run",
            "grafana.example.com",
            Outcome::Waiting,
            Some(WaitFor::SignIn),
            7003,
        );
        Command {
            at,
            command: "run",
            host: Some("grafana.example.com".to_owned()),
            hosts: Vec::new(),
            outcome: Outcome::Done,
            error: None,
            exit: 0,
            duration_ms: 5000,
        }
        .write(&file)
        .unwrap();
        let (_d, a) = app_with(CONFIG, &std::fs::read_to_string(&file).unwrap());
        let waits: Vec<_> = a
            .snap
            .services
            .waiting
            .iter()
            .map(|p| (p.host.as_str(), p.reason.as_str(), p.pid))
            .collect();
        assert_eq!(waits, [("wiki.example.com", "allow", 7001)]);
        let running: Vec<_> = a.snap.services.running.iter().map(|p| p.pid).collect();
        assert_eq!(running, [7002], "the call that was allowed goes on");
        let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true));
        assert!(
            text.contains("wiki.example.com waits for you to allow the site in the extension"),
            "{text}"
        );
        // The age is the wait's own: the command began at 11:30 and the wait at 11:58.
        assert!(text.contains("web fetch for 2m, pid 7001"), "{text}");
    }

    #[test]
    fn the_overlay_is_running_idle_or_off_beside_the_extension() {
        let theme = crate::theme::Theme::new(true, true);
        let (_d, mut a) = app();
        // A probe that finds none: the overlay starts when a card is due, and that is as it should be.
        assert_eq!(a.snap.services.overlay, Overlay::Idle);
        let text = crate::view::screen(&a, 120, 40, &theme);
        assert!(text.contains("Extension and overlay"), "{text}");
        assert!(
            text.contains("overlay idle: the next card starts it"),
            "{text}"
        );
        a.env.overlay = || true;
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Running);
        let text = crate::view::screen(&a, 120, 40, &theme);
        assert!(text.contains("overlay running"), "{text}");
        // No card would be shown: the reason is said. The fake knows `notify` and nothing else.
        let (_d, mut a) = app_with(r#"{"notify":"never"}"#, "");
        a.env.overlay_off = |n| (n == Some("never")).then_some("notify is never");
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Off("notify is never"));
        let text = crate::view::screen(&a, 120, 40, &theme);
        assert!(text.contains("overlay off: notify is never"), "{text}");
        // A process that is there is there, whatever this one would show: a site's own `notify`.
        a.env.overlay = || true;
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Running);
        a.env.overlay = || false;
        // The variable beats the file.
        a.env.var = |k| (k == "SSOXY_NOTIFY").then(|| "always".to_owned());
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Idle);
        // So does an empty one, as for clap: the file's `never` does not apply. A run would stop on it.
        a.env.var = |k| (k == "SSOXY_NOTIFY").then(String::new);
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Idle);
        a.env.var = |_| None;
        a.reload();
        assert_eq!(a.snap.services.overlay, Overlay::Off("notify is never"));
        // The rest of what keeps a card off, worded by its reason.
        a.env.overlay_off = |_| Some("SSOXY_NO_OPEN is set");
        a.reload();
        let text = crate::view::screen(&a, 120, 40, &theme);
        assert!(text.contains("overlay off: SSOXY_NO_OPEN is set"), "{text}");
        // On a screen with no room for the box, the extension and overlay are not drawn at all.
        let short = crate::view::screen(&a, 120, 20, &theme);
        assert!(!short.contains("overlay"), "{short}");
    }

    /// The Extension box at 120 columns, where the overlay's line is one row and the box has five:
    /// room for four rows of browsers. A browser is a row, or two with the note of a protocol that
    /// differs.
    fn extension_box(browsers: &[(&str, bool)], overlay: Overlay) -> String {
        let (_d, mut a) = app();
        a.snap.services.ext = browsers
            .iter()
            .map(|&(name, speaks)| Ext {
                browser: Some(name.into()),
                version: Some(ssoxy_extension::MIN_EXTENSION.into()),
                speaks,
            })
            .collect();
        a.snap.services.overlay = overlay;
        crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true))
    }

    #[test]
    fn browsers_that_fill_the_box_exactly_say_nothing_is_hidden() {
        let text = extension_box(
            &[("B1", true), ("B2", true), ("B3", true), ("B4", true)],
            Overlay::Idle,
        );
        for want in ["B1, extension", "B4, extension", "overlay idle"] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("more"), "{text}");
    }

    #[test]
    fn what_does_not_fit_is_counted_with_the_row_that_counts_it_kept() {
        // Five one-row browsers in four rows: three, the row that counts, and two are counted.
        let five = [
            ("B1", true),
            ("B2", true),
            ("B3", true),
            ("B4", true),
            ("B5", true),
        ];
        let text = extension_box(&five, Overlay::Idle);
        for want in [
            "B1, extension",
            "B3, extension",
            "… and 2 more",
            "overlay idle",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("B4, extension"), "{text}");
        // A browser of two rows is shown whole or counted, and one that is smaller after it
        // does not jump the order: B3 would fit the row that is left, and is counted.
        let text = extension_box(&[("B1", false), ("B2", false), ("B3", true)], Overlay::Idle);
        assert_eq!(text.matches("update it)").count(), 1, "{text}");
        for want in ["B1, extension", "… and 2 more", "overlay idle"] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("B3, extension"), "{text}");
    }

    #[test]
    fn with_no_room_for_a_browser_the_overlay_line_is_all_the_box_has() {
        // A reason so long that it takes every row of the box.
        let long: &'static str = Box::leak(format!("a {}", "reason ".repeat(60)).into_boxed_str());
        let text = extension_box(&[("B1", true)], Overlay::Off(long));
        assert!(text.contains("overlay off: a reason"), "{text}");
        assert!(
            !text.contains("B1, extension") && !text.contains("more"),
            "{text}"
        );
    }

    #[test]
    fn an_extension_older_than_ssoxy_needs_says_so_in_the_box() {
        let (_d, mut a) = app();
        a.snap.services.ext = vec![Ext {
            browser: Some("Brave".into()),
            version: Some("0.0.2".into()),
            speaks: true,
        }];
        let text = crate::view::screen(&a, 120, 40, &crate::theme::Theme::new(true, true));
        // The note wraps in the box: each part is on one row.
        for want in [
            "Brave, extension 0.0.2 (older than this ssoxy",
            "needs: update it)",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("another protocol"), "{text}");
    }

    #[test]
    fn the_overlay_line_stays_when_the_browsers_wrap_on_a_narrow_screen() {
        let theme = crate::theme::Theme::new(true, true);
        let (_d, mut a) = app();
        let browser = |name: &str| Ext {
            browser: Some(name.into()),
            version: Some("0.11.0".into()),
            speaks: false,
        };
        // Each of these wraps to two rows in a box of 36 columns, as does the overlay's line.
        a.snap.services.ext = vec![browser("Brave"), browser("Chrome")];
        let text = crate::view::screen(&a, 80, 40, &theme);
        for want in [
            "Brave, extension 0.11.0",
            "another protocol: update it)",
            "overlay idle: the next card",
            "starts it",
            "… and 1 more",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("Chrome, extension"), "{text}");
        // One browser fits with the overlay's line, and nothing is said to be hidden.
        a.snap.services.ext.truncate(1);
        let text = crate::view::screen(&a, 80, 40, &theme);
        assert!(
            text.contains("starts it") && !text.contains("and 1 more"),
            "{text}"
        );
    }
}
