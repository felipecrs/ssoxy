//! The overlay process (`ssoxy overlay`, ADR 0057): one per user. It listens on the endpoint
//! ([`crate::ipc`]), keeps the [`Scene`] of every client's cards, draws it into the window
//! ([`crate::window`]) and tells a client what its user did with a card. It exits when it has had no
//! card and no client for [`IDLE_EXIT`].
use crate::{
    Options, Scene,
    ipc::{Conn, Listener},
    protocol::{self, FromOverlay, MAX_CARDS_PER_CONNECTION, ToOverlay, VERSION},
    scene::Action,
    window::{self, Input, Surface},
};
use std::{
    collections::HashMap,
    io::{self, BufReader, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// How long the overlay stays with nothing to show and nobody connected.
pub const IDLE_EXIT: Duration = Duration::from_secs(10);
/// The most clients at once.
const MAX_CONNECTIONS: usize = 16;
/// The most messages a client may send in a second. More ends its connection.
const MAX_RATE: usize = 50;
/// How long a loop that a wake-up reaches waits when nothing moves: only for the idle exit.
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// How often a loop with no waker looks at its input when nothing moves.
const POLL: Duration = Duration::from_millis(50);
/// How long the overlay waits for a client to take a message before it hangs up on it, and how many
/// messages may wait for a client that is slow.
const CLIENT_TAKES_WITHIN: Duration = Duration::from_secs(2);
const CLIENT_QUEUE: usize = 64;
/// Accept errors in a row after which the overlay gives up and exits, to be started again.
const ACCEPT_ERRORS: u32 = 20;

enum Event {
    New(u64, Conn),
    Message(u64, ToOverlay),
    Gone(u64),
    /// The endpoint stopped accepting: this overlay is of no use.
    Deaf,
}

/// Runs the overlay until it is idle. `Ok` also when another overlay is already running.
pub fn run() -> io::Result<()> {
    if !window::display_available() {
        return Err(io::Error::other("no display to draw the overlay on"));
    }
    let listener = match Listener::bind() {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Ok(()),
        Err(e) => return Err(e),
    };
    serve(window::open()?, listener, IDLE_EXIT)
}

/// The overlay on `surface`, listening on `listener`, until it has had nothing to show and nobody
/// connected for `idle`. The tests give it a surface that opens no window.
pub fn serve(mut surface: Box<dyn Surface>, listener: Listener, idle: Duration) -> io::Result<()> {
    let (tx, rx) = mpsc::channel::<Event>();
    let wake = Arc::new(surface.waker());
    let live = Arc::new(AtomicUsize::new(0));
    let cleanup = listener.cleanup();
    let stop = Arc::new(AtomicBool::new(false));
    let accepting = {
        let (tx, wake, live, stop) = (tx.clone(), wake.clone(), live.clone(), stop.clone());
        std::thread::spawn(move || {
            // The accept thread owns the endpoint, and lets go of it in this order: the socket is
            // taken away first, then the listener (and the lock with it) is dropped, so that an
            // overlay that binds the moment the lock is free never has its socket removed.
            let mut listener = listener;
            let _cleanup = cleanup;
            let (mut next, mut errors) = (0u64, 0u32);
            loop {
                let conn = match listener.accept() {
                    Ok(_) if stop.load(Ordering::Relaxed) => return,
                    Ok(conn) => conn,
                    Err(_) => {
                        // A failed accept is no reason to stop listening, unless it is all that happens.
                        errors += 1;
                        if errors > ACCEPT_ERRORS {
                            let _ = tx.send(Event::Deaf);
                            wake();
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50 * u64::from(errors.min(10))));
                        continue;
                    }
                };
                errors = 0;
                if live.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                    continue;
                }
                let Ok(reader) = conn.try_clone() else {
                    continue;
                };
                next += 1;
                live.fetch_add(1, Ordering::Relaxed);
                let id = next;
                let _ = tx.send(Event::New(id, conn));
                let (tx, wake, live) = (tx.clone(), wake.clone(), live.clone());
                std::thread::spawn(move || {
                    read_messages(id, reader, &tx, &wake);
                    let _ = tx.send(Event::Gone(id));
                    live.fetch_sub(1, Ordering::Relaxed);
                    wake();
                });
            }
        })
    };
    let result = main_loop(surface.as_mut(), &rx, &live, idle);
    // The accept thread waits for a client: one more lets it see that it is over and let go of the
    // endpoint (a process that exits would not need it; a test that serves twice does), and it is
    // waited for, a moment at most, so that the endpoint is free when this returns.
    stop.store(true, Ordering::Relaxed);
    let _ = crate::ipc::connect();
    let until = Instant::now() + Duration::from_secs(1);
    while !accepting.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    result
}

/// One client's messages, until it hangs up, sends nonsense, or sends too many.
fn read_messages(id: u64, conn: Conn, tx: &mpsc::Sender<Event>, wake: &Arc<window::Waker>) {
    let mut reader = BufReader::new(conn);
    let mut greeted = false;
    let (mut window_start, mut count) = (Instant::now(), 0usize);
    while let Ok(Some(line)) = protocol::read_line(&mut reader) {
        if window_start.elapsed() > Duration::from_secs(1) {
            (window_start, count) = (Instant::now(), 0);
        }
        count += 1;
        if count > MAX_RATE {
            return;
        }
        let Ok(message) = protocol::decode::<ToOverlay>(&line) else {
            return;
        };
        match (&message, greeted) {
            (ToOverlay::Hello { v }, false) if *v == VERSION => greeted = true,
            (_, false) => return,
            _ => {}
        }
        if tx.send(Event::Message(id, message)).is_err() {
            return;
        }
        wake();
    }
}

/// What a client is told, through a thread of its own that writes it: a client that does not read
/// never holds the overlay's window. When it takes nothing for [`CLIENT_TAKES_WITHIN`], or its
/// queue is full, it is hung up on.
fn writer(mut conn: Conn) -> mpsc::SyncSender<FromOverlay> {
    let (tx, rx) = mpsc::sync_channel::<FromOverlay>(CLIENT_QUEUE);
    let _ = conn.set_write_timeout(Some(CLIENT_TAKES_WITHIN));
    std::thread::spawn(move || {
        for message in rx {
            let mut line = protocol::encode(&message);
            line.push('\n');
            if conn.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
        // Whoever stops here ends the connection, which ends its reader too.
        conn.shutdown();
    });
    tx
}

/// The cards on the screen, with the client and the name each one has.
#[derive(Default)]
struct Cards {
    /// (connection, the client's id) -> the id on the screen.
    by_client: HashMap<(u64, String), String>,
    /// The id on the screen -> (connection, the client's id): what a click is reported as.
    on_screen: HashMap<String, (u64, String)>,
    next: u64,
}

impl Cards {
    fn count(&self, conn: u64) -> usize {
        self.on_screen.values().filter(|(c, _)| *c == conn).count()
    }

    /// The id a client's card has on the screen, a new one when it has none yet. The client's own id
    /// is kept whole and given back as it came, so it may be any length: the screen's is short.
    fn screen_id(&mut self, conn: u64, id: &str) -> Option<String> {
        if let Some(s) = self.by_client.get(&(conn, id.to_owned())) {
            return Some(s.clone());
        }
        if self.count(conn) >= MAX_CARDS_PER_CONNECTION {
            return None;
        }
        self.next += 1;
        let screen = format!("{conn}:{}", self.next);
        self.by_client.insert((conn, id.to_owned()), screen.clone());
        self.on_screen.insert(screen.clone(), (conn, id.to_owned()));
        Some(screen)
    }

    fn remove(&mut self, screen: &str) -> Option<(u64, String)> {
        let (conn, id) = self.on_screen.remove(screen)?;
        self.by_client.remove(&(conn, id.clone()));
        Some((conn, id))
    }

    fn of_connection(&self, conn: u64) -> Vec<String> {
        self.on_screen
            .iter()
            .filter(|(_, (c, _))| *c == conn)
            .map(|(s, _)| s.clone())
            .collect()
    }
}

fn main_loop(
    surface: &mut dyn Surface,
    rx: &mpsc::Receiver<Event>,
    live: &AtomicUsize,
    idle_exit: Duration,
) -> io::Result<()> {
    let start = surface.now();
    let mut scene = Scene::new();
    let mut conns: HashMap<u64, mpsc::SyncSender<FromOverlay>> = HashMap::new();
    let mut cards = Cards::default();
    let mut quiet_since = start;
    let mut shown = false;
    let mut last_env = None;
    // `SSOXY_REDUCE_MOTION=1` asks for calm on any desktop.
    let calm = std::env::var_os("SSOXY_REDUCE_MOTION").is_some_and(|v| v == "1");
    loop {
        let env = surface.env();
        let reduce_motion = env.reduce_motion || calm;
        let opts = Options {
            scale: env.scale,
            dark: env.dark,
            reduce_motion,
        };
        // Where a wake-up ends the wait, the wait is long: nothing moves, nothing is drawn, and the
        // loop looks only for the idle exit. Elsewhere it has to look for the pointer itself.
        let idle = if surface.wakes() { IDLE_WAIT } else { POLL };
        let next_frame = scene.next_frame_in(
            surface.now().saturating_duration_since(start),
            reduce_motion,
        );
        let timeout = next_frame.map_or(idle, |d| d.min(idle));
        let inputs = surface.wait(timeout)?;
        let now = surface.now().saturating_duration_since(start);
        // Drawn when something happened, or an animation or a clock is due; a still card is not drawn
        // again.
        let mut dirty = !inputs.is_empty() || next_frame.is_some_and(|d| d <= idle);
        // The desktop changed its theme or scale.
        dirty |= last_env.replace(env) != Some(env);
        let mut actions: Vec<Action> = Vec::new();
        while let Ok(event) = rx.try_recv() {
            dirty = true;
            match event {
                Event::New(id, conn) => {
                    let out = writer(conn);
                    if out.try_send(FromOverlay::Hello { v: VERSION }).is_ok() {
                        conns.insert(id, out);
                    }
                }
                Event::Message(id, ToOverlay::Show { mut card }) => {
                    // Over its share, a card is not shown (the client keeps to it).
                    if let Some(screen) = cards.screen_id(id, &card.id) {
                        card.id = screen;
                        scene.show(card, now);
                    }
                }
                Event::Message(id, ToOverlay::Close { id: card }) => {
                    if let Some(screen) = cards.by_client.get(&(id, card)).cloned() {
                        cards.remove(&screen);
                        scene.close(&screen, now);
                    }
                }
                Event::Message(..) => {}
                Event::Gone(id) => {
                    conns.remove(&id);
                    for screen in cards.of_connection(id) {
                        cards.remove(&screen);
                        scene.sender_gone(&screen, now);
                    }
                }
                Event::Deaf => {
                    return Err(io::Error::other("the overlay's endpoint stopped accepting"));
                }
            }
        }
        for input in inputs {
            match input {
                Input::Moved(at) => scene.pointer_moved(at),
                Input::Button(down) => scene.pointer_button(down),
                Input::Escape => actions.extend(scene.escape(now)),
            }
        }
        let ticked = scene.tick(now);
        dirty |= !ticked.is_empty();
        actions.extend(ticked);
        if scene.is_empty() {
            if shown {
                // The last card left: take the window down.
                surface.present(&scene.frame(now, &opts))?;
                shown = false;
            }
        } else if dirty || !shown {
            let frame = scene.frame(now, &opts);
            actions.extend(frame.actions.iter().cloned());
            surface.present(&frame)?;
            shown = true;
        }
        for action in actions {
            let screen = match &action {
                Action::Click { id, .. } | Action::Dismissed { id } | Action::Gone { id } => {
                    id.clone()
                }
            };
            let Some((conn, own)) = cards.on_screen.get(&screen).cloned() else {
                continue;
            };
            let event = match action {
                Action::Click { button, .. } => FromOverlay::Click { id: own, button },
                Action::Dismissed { .. } => FromOverlay::Dismissed { id: own },
                // The card left by itself: its id is free again.
                Action::Gone { .. } => FromOverlay::Gone { id: own },
            };
            if !matches!(event, FromOverlay::Click { .. }) {
                cards.remove(&screen);
            }
            if let Some(c) = conns.get(&conn)
                && c.try_send(event).is_err()
            {
                // It reads nothing, or its queue is full: it is hung up on, and its cards go.
                conns.remove(&conn);
            }
        }
        if !scene.is_empty() || !conns.is_empty() || live.load(Ordering::Relaxed) > 0 {
            quiet_since = surface.now();
        } else if surface.now().saturating_duration_since(quiet_since) >= idle_exit {
            return Ok(());
        }
    }
}
