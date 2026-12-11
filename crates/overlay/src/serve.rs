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
    collections::{HashMap, HashSet},
    io::{self, BufReader, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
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
/// How often a loop with no waker looks at its input when nothing moves.
const POLL: Duration = Duration::from_millis(50);

enum Event {
    New(u64, Conn),
    Message(u64, ToOverlay),
    Gone(u64),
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
pub fn serve(
    mut surface: Box<dyn Surface>,
    mut listener: Listener,
    idle: Duration,
) -> io::Result<()> {
    let (tx, rx) = mpsc::channel::<Event>();
    let wake = Arc::new(surface.waker());
    let live = Arc::new(AtomicUsize::new(0));
    {
        let (tx, wake, live) = (tx.clone(), wake.clone(), live.clone());
        std::thread::spawn(move || {
            let mut next = 0u64;
            while let Ok(conn) = listener.accept() {
                if live.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                    continue;
                }
                next += 1;
                live.fetch_add(1, Ordering::Relaxed);
                let id = next;
                let Ok(reader) = conn.try_clone() else {
                    continue;
                };
                let _ = tx.send(Event::New(id, conn));
                let (tx, wake, live) = (tx.clone(), wake.clone(), live.clone());
                std::thread::spawn(move || {
                    read_messages(id, reader, &tx, &wake);
                    live.fetch_sub(1, Ordering::Relaxed);
                    let _ = tx.send(Event::Gone(id));
                    wake();
                });
            }
        });
    }
    main_loop(surface.as_mut(), &rx, idle)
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

fn send(conn: &mut Conn, message: &FromOverlay) -> bool {
    let mut line = protocol::encode(message);
    line.push('\n');
    conn.write_all(line.as_bytes())
        .and_then(|()| conn.flush())
        .is_ok()
}

/// A card's id on the screen: the connection's number and the client's own id.
fn namespaced(conn: u64, id: &str) -> String {
    format!("{conn}:{}", id.chars().take(48).collect::<String>())
}

fn split(id: &str) -> Option<(u64, &str)> {
    let (conn, rest) = id.split_once(':')?;
    Some((conn.parse().ok()?, rest))
}

fn main_loop(
    surface: &mut dyn Surface,
    rx: &mpsc::Receiver<Event>,
    idle_exit: Duration,
) -> io::Result<()> {
    let start = Instant::now();
    let mut scene = Scene::new();
    let mut conns: HashMap<u64, Conn> = HashMap::new();
    let mut cards: HashMap<u64, HashSet<String>> = HashMap::new();
    let mut quiet_since = Instant::now();
    let mut shown = false;
    loop {
        let env = surface.env();
        let opts = Options {
            scale: env.scale,
            dark: env.dark,
            reduce_motion: env.reduce_motion,
        };
        let idle = if cfg!(windows) {
            Duration::from_secs(1)
        } else {
            POLL
        };
        let timeout = scene
            .next_frame_in(start.elapsed(), env.reduce_motion)
            .map_or(idle, |d| d.min(idle));
        let inputs = surface.wait(timeout);
        let now = start.elapsed();
        let mut actions: Vec<Action> = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::New(id, mut conn) => {
                    if send(&mut conn, &FromOverlay::Hello { v: VERSION }) {
                        conns.insert(id, conn);
                    }
                }
                Event::Message(id, ToOverlay::Show { mut card }) => {
                    let own = cards.entry(id).or_default();
                    card.id = namespaced(id, &card.id);
                    if own.contains(&card.id) || own.len() < MAX_CARDS_PER_CONNECTION {
                        own.insert(card.id.clone());
                        scene.show(card, now);
                    }
                }
                Event::Message(id, ToOverlay::Close { id: card }) => {
                    let name = namespaced(id, &card);
                    if let Some(own) = cards.get_mut(&id) {
                        own.remove(&name);
                    }
                    scene.close(&name, now);
                }
                Event::Message(..) => {}
                Event::Gone(id) => {
                    conns.remove(&id);
                    for card in cards.remove(&id).unwrap_or_default() {
                        scene.sender_gone(&card, now);
                    }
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
        actions.extend(scene.tick(now));
        if scene.is_empty() {
            if shown {
                // The last card left: take the window down.
                surface.present(&scene.frame(now, &opts));
                shown = false;
            }
        } else {
            let frame = scene.frame(now, &opts);
            actions.extend(frame.actions.iter().cloned());
            surface.present(&frame);
            shown = true;
        }
        for action in actions {
            let (id, event) = match action {
                Action::Click { id, button } => (id.clone(), FromOverlay::Click { id, button }),
                Action::Dismissed { id } => (id.clone(), FromOverlay::Dismissed { id }),
                Action::Gone { id } => (id.clone(), FromOverlay::Gone { id }),
            };
            let Some((conn, own)) = split(&id) else {
                continue;
            };
            let event = match event {
                FromOverlay::Click { button, .. } => FromOverlay::Click {
                    id: own.to_owned(),
                    button,
                },
                FromOverlay::Dismissed { .. } => FromOverlay::Dismissed { id: own.to_owned() },
                FromOverlay::Gone { .. } => FromOverlay::Gone { id: own.to_owned() },
                other => other,
            };
            if let Some(c) = conns.get_mut(&conn)
                && !send(c, &event)
            {
                conns.remove(&conn);
            }
        }
        if !scene.is_empty() || !conns.is_empty() {
            quiet_since = Instant::now();
        } else if quiet_since.elapsed() >= idle_exit {
            return Ok(());
        }
    }
}
