//! The overlay card, as the rest of ssoxy uses it (ADR 0057): show a card, close it, and ask what the
//! user did with it. The card is drawn by the overlay process (`ssoxy overlay`, in the
//! `ssoxy-overlay` crate), which this module starts when the first card is shown and finds again
//! after: one per user, shared by every ssoxy process.
//!
//! The overlay never decides anything. A click or a dismissal comes back here as an [`Event`], and
//! the caller does what it means. A caller that gets `false` from [`show`] has no overlay (no
//! display, `--notify never`, `CI`, `SSOXY_NO_OPEN`, or the overlay would not start) and does what it
//! did before there was one: stderr has the line, and a dialog asks where a question is needed.
//!
//! Tests never reach the real overlay: they get a fake that keeps what was shown and plays back what
//! the test scripted ([`tests::fake`]).
pub use ssoxy_overlay::{ButtonKind, Card, Phase};
use std::time::{Duration, Instant};

/// The id of a card of `kind` (`signin`, `allow`) for `host`: short and made of nothing the overlay
/// would change, whatever the host, so the overlay hands it back as it came. The host is on the card
/// as its own words.
pub fn card_id(kind: &str, host: &str) -> String {
    let hash = host.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |a, b| {
        (a ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{kind}-{hash:016x}")
}

/// What the user did with a card.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Clicked(ButtonKind),
    /// The × or Esc: the user does not want the card, and for a wait it is "stop waiting".
    Dismissed,
}

/// How long ssoxy leaves a failed overlay alone before it tries again.
const DOWN_FOR: Duration = Duration::from_secs(30);

/// Whether a card can be shown now: notifications are on ([`crate::notify::is_on`], which `--notify
/// never` and `CI` turn off), no `SSOXY_NO_OPEN`, a desktop to draw on, and the overlay has not just
/// failed. Cheap, so a caller asks before it builds a card.
pub fn available() -> bool {
    crate::notify::is_on() && {
        #[cfg(test)]
        {
            tests::fake_available()
        }
        #[cfg(not(test))]
        {
            real::available()
        }
    }
}

/// Shows `card`, or replaces the one with its id. False when there is no overlay to show it on.
pub fn show(card: &Card) -> bool {
    #[cfg(test)]
    return tests::fake_show(card);
    #[cfg(not(test))]
    return real::show(card);
}

/// Why no card would be shown now, in words, or `None` when one would: for the dashboard, which
/// asks from outside a run, where [`available`] would say no because nothing turned notifications
/// on. `notify` is the mode a run would have (`SSOXY_NOTIFY`, or the file's; empty or unknown is
/// `auto`). The environment is read once: it does not change under a dashboard.
pub fn off_because(notify: Option<&str>) -> Option<&'static str> {
    static ENV: std::sync::OnceLock<(bool, bool, bool)> = std::sync::OnceLock::new();
    let &(no_open, ci, display) = ENV.get_or_init(|| {
        (
            crate::browser::no_open(),
            std::env::var_os("CI").is_some(),
            ssoxy_overlay::window::display_available(),
        )
    });
    let mode = notify
        .and_then(|n| <crate::notify::Notify as clap::ValueEnum>::from_str(n, true).ok())
        .unwrap_or(crate::notify::Notify::Auto);
    off_for(mode, no_open, ci, display)
}

fn off_for(
    mode: crate::notify::Notify,
    no_open: bool,
    ci: bool,
    display: bool,
) -> Option<&'static str> {
    use crate::notify::Notify;
    match mode {
        Notify::Never => Some("notify is never"),
        _ if no_open => Some("SSOXY_NO_OPEN is set"),
        Notify::Auto if ci => Some("CI is set"),
        _ if !display => Some("no display"),
        _ => None,
    }
}

/// Whether an overlay process of this user is running now, found without connecting to it (a
/// connection would hold the overlay up): for the dashboard, which only looks.
pub fn running() -> bool {
    ssoxy_overlay::ipc::listening()
}

/// Whether the overlay that showed the cards is still there. False when it exited or crashed: the
/// cards on screen are gone, and a caller that keeps one up shows it again with [`show`], which
/// starts an overlay if it can.
pub fn alive() -> bool {
    #[cfg(test)]
    return tests::fake_alive();
    #[cfg(not(test))]
    return real::alive();
}

/// Takes the card down, when it shows a wait that is over. A card that says how it ended is left to
/// leave by itself.
pub fn close(id: &str) {
    #[cfg(test)]
    tests::fake_close(id);
    #[cfg(not(test))]
    real::close(id);
}

/// The first thing the user did with card `id` that nobody has taken yet.
pub fn event(id: &str) -> Option<Event> {
    #[cfg(test)]
    return tests::fake_event(id);
    #[cfg(not(test))]
    return real::event(id);
}

/// Drops what the user did with card `id` before now: a new wait on the same site starts clean, and
/// does not stop at the × of the one before.
pub fn forget(id: &str) {
    #[cfg(not(test))]
    real::forget(id);
    #[cfg(test)]
    tests::fake_forget(id);
}

/// What the user did with the cards, until a caller takes it.
#[derive(Default)]
struct Events(std::collections::VecDeque<(String, Event)>);

impl Events {
    /// Events of no card that exists are not kept for long: a card nobody asks about would grow this.
    const MOST: usize = 64;

    fn push(&mut self, id: String, event: Event) {
        if self.0.len() >= Self::MOST {
            self.0.pop_front();
        }
        self.0.push_back((id, event));
    }

    fn take(&mut self, id: &str) -> Option<Event> {
        let at = self.0.iter().position(|(i, _)| i == id)?;
        self.0.remove(at).map(|(_, e)| e)
    }

    fn forget(&mut self, id: &str) {
        self.0.retain(|(i, _)| i != id);
    }
}

/// Waits up to `timeout` for the user to do something with card `id`.
pub fn wait_event(id: &str, timeout: Duration) -> Option<Event> {
    let until = Instant::now() + timeout;
    loop {
        if let Some(e) = event(id) {
            return Some(e);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// The connection to the overlay, kept for the process: made when the first card is shown, made
/// again when the overlay went away. Generic over what it keeps so that a test can drive it with a
/// connection of its own.
mod link {
    use super::*;
    use ssoxy_overlay::client::{Client, Shown};
    use std::sync::{Arc, Mutex, MutexGuard};

    pub trait Link {
        fn offer(&self, card: &Card) -> Shown;
        fn is_alive(&self) -> bool;
        fn timed_out(&self) -> bool;
    }

    impl Link for Client {
        fn offer(&self, card: &Card) -> Shown {
            Client::offer(self, card)
        }
        fn is_alive(&self) -> bool {
            Client::is_alive(self)
        }
        fn timed_out(&self) -> bool {
            Client::timed_out(self)
        }
    }

    enum State<L> {
        /// Not tried yet.
        Fresh,
        Up(Arc<L>),
        /// Failed at this time: not tried again for [`DOWN_FOR`].
        Down(Instant),
    }

    pub struct Slot<L> {
        /// Held only to read or change which client there is, never across a connection or a write:
        /// a thread that waits for the overlay does not hold up the others.
        state: Mutex<State<L>>,
        /// Held while one thread connects (which can start the overlay), so that two do not.
        connecting: Mutex<()>,
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    impl<L: Link> Slot<L> {
        pub const fn new() -> Self {
            Self {
                state: Mutex::new(State::Fresh),
                connecting: Mutex::new(()),
            }
        }

        /// False while the overlay is known to be down, and so not worth asking the desktop about.
        pub fn is_down(&self) -> bool {
            matches!(&*lock(&self.state), State::Down(at) if at.elapsed() < DOWN_FOR)
        }

        /// Whether a card can be shown now. `no_open` (`--no-open` or `SSOXY_NO_OPEN`) keeps every
        /// window off the desktop, the overlay's too; `display` is asked only when it can matter.
        pub fn available(&self, no_open: bool, display: impl FnOnce() -> bool) -> bool {
            if no_open || self.is_down() {
                return false;
            }
            // A client that went away is made again by the next card, which asks the desktop then.
            // The guard is dropped before the desktop is asked: `display` may wait on a window
            // system that does not answer, and every other thread needs the state meanwhile.
            let went_away = matches!(&*lock(&self.state), State::Up(c) if !c.is_alive());
            went_away || display()
        }

        /// The client that is up, if there is one.
        pub fn up(&self) -> Option<Arc<L>> {
            match &*lock(&self.state) {
                State::Up(c) if c.is_alive() => Some(c.clone()),
                _ => None,
            }
        }

        /// The client to use, connecting first if there is none. `None` when the overlay cannot be
        /// had, which is remembered for [`DOWN_FOR`].
        fn client(&self, connect: &dyn Fn() -> Option<Arc<L>>) -> Option<Arc<L>> {
            if let Some(c) = self.up() {
                return Some(c);
            }
            let _connecting = lock(&self.connecting);
            // Another thread may have connected while this one waited.
            if let Some(c) = self.up() {
                return Some(c);
            }
            match connect() {
                Some(c) => {
                    *lock(&self.state) = State::Up(c.clone());
                    Some(c)
                }
                None => {
                    *lock(&self.state) = State::Down(Instant::now());
                    None
                }
            }
        }

        pub fn show(&self, card: &Card, connect: &dyn Fn() -> Option<Arc<L>>) -> bool {
            // A client whose overlay went away is made again, once, unless the overlay is there and
            // does not answer: that is down, and the wait goes on without a card.
            for _ in 0..2 {
                let Some(c) = self.client(connect) else {
                    return false;
                };
                match c.offer(card) {
                    Shown::Yes => return true,
                    // The overlay is fine and has all it takes from this process: another
                    // connection would end the waits that are on screen. The caller does without
                    // this card, and the line is what the user gets in its place.
                    refused @ (Shown::Full | Shown::BadId) => {
                        let mut line = String::from(if refused == Shown::Full {
                            "ssoxy: too many waits are on screen to show another card"
                        } else {
                            "ssoxy: the overlay cannot show a card with this id"
                        });
                        if !card.host.is_empty() {
                            line.push_str(&format!(" (for {})", card.host));
                        }
                        eprintln!("{line}");
                        return false;
                    }
                    Shown::Down => {}
                }
                let hung = c.timed_out();
                {
                    let mut state = lock(&self.state);
                    if matches!(&*state, State::Up(now) if Arc::ptr_eq(now, &c)) {
                        *state = if hung {
                            State::Down(Instant::now())
                        } else {
                            State::Fresh
                        };
                    }
                }
                if hung {
                    return false;
                }
            }
            *lock(&self.state) = State::Down(Instant::now());
            false
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// A connection that takes `room` cards and refuses the rest, as the client does at its cap.
        struct Capped {
            room: usize,
            offered: AtomicUsize,
            alive: bool,
        }

        impl Link for Capped {
            fn offer(&self, _: &Card) -> Shown {
                if self.offered.fetch_add(1, Ordering::Relaxed) < self.room {
                    Shown::Yes
                } else {
                    Shown::Full
                }
            }
            fn is_alive(&self) -> bool {
                self.alive
            }
            fn timed_out(&self) -> bool {
                false
            }
        }

        #[test]
        fn a_refused_card_does_not_make_the_overlay_forget_the_waits_on_screen() {
            let slot = Slot::<Capped>::new();
            let made = AtomicUsize::new(0);
            let conn = Arc::new(Capped {
                room: 8,
                offered: AtomicUsize::new(0),
                alive: true,
            });
            let connect = || {
                made.fetch_add(1, Ordering::Relaxed);
                Some(conn.clone())
            };
            for n in 0..8 {
                let card = Card::new(
                    &format!("w{n}"),
                    "a.example.com",
                    "Brave",
                    Phase::WaitingSignIn,
                );
                assert!(slot.show(&card, &connect), "card {n}");
            }
            let ninth = Card::new("w8", "i.example.com", "Brave", Phase::WaitingSignIn);
            assert!(!slot.show(&ninth, &connect), "the ninth is refused");
            // One connection for all nine: the eight are still the same client's, and the caller
            // sees `up` still true, so it does not show the refused card again.
            assert_eq!(made.load(Ordering::Relaxed), 1);
            assert_eq!(
                conn.offered.load(Ordering::Relaxed),
                9,
                "asked once, not retried"
            );
            assert!(Arc::ptr_eq(&slot.up().expect("still up"), &conn));
            assert!(!slot.is_down());
        }

        #[test]
        fn no_open_keeps_the_overlay_off_whatever_the_desktop_says() {
            let slot = Slot::<Capped>::new();
            // The flag alone: the desktop is not even asked.
            assert!(!slot.available(true, || unreachable!("the desktop is asked")));
            assert!(slot.available(false, || true));
            assert!(!slot.available(false, || false));
            // A failed overlay is left alone for a while.
            assert!(!slot.show(&Card::new("a", "h", "b", Phase::Opening), &|| None));
            assert!(!slot.available(false, || true));
        }

        #[test]
        fn a_connection_that_went_away_is_made_again_once() {
            let slot = Slot::<Capped>::new();
            let made = AtomicUsize::new(0);
            let connect = || {
                made.fetch_add(1, Ordering::Relaxed);
                Some(Arc::new(Capped {
                    room: usize::MAX,
                    offered: AtomicUsize::new(0),
                    alive: true,
                }))
            };
            let card = Card::new("a", "a.example.com", "Brave", Phase::WaitingSignIn);
            assert!(slot.show(&card, &connect));
            assert!(slot.show(&card, &connect));
            assert_eq!(made.load(Ordering::Relaxed), 1);
            // No overlay to connect to: down, and not asked again at once.
            let slot = Slot::<Capped>::new();
            assert!(!slot.show(&card, &|| None));
            assert!(slot.is_down());
        }
    }
}

#[cfg(not(test))]
mod real {
    use super::link::Slot;
    use super::*;
    use ssoxy_overlay::{client::Client, protocol::FromOverlay, window::display_available};
    use std::sync::{Arc, Mutex, MutexGuard};

    static SLOT: Slot<Client> = Slot::new();
    static EVENTS: Mutex<Events> = Mutex::new(Events(std::collections::VecDeque::new()));

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn available() -> bool {
        SLOT.available(crate::browser::no_open(), display_available)
    }

    fn connect() -> Option<Arc<Client>> {
        let exe = std::env::current_exe().ok()?;
        let handler = Arc::new(|e: FromOverlay| {
            let (id, event) = match e {
                FromOverlay::Click { id, button } => (id, Event::Clicked(button)),
                FromOverlay::Dismissed { id } => (id, Event::Dismissed),
                _ => return,
            };
            lock(&EVENTS).push(id, event);
        });
        Client::connect(&exe, handler).ok().map(Arc::new)
    }

    pub fn show(card: &Card) -> bool {
        available() && SLOT.show(card, &connect)
    }

    pub fn alive() -> bool {
        SLOT.up().is_some()
    }

    pub fn close(id: &str) {
        if let Some(c) = SLOT.up() {
            c.close(id);
        }
    }

    pub fn event(id: &str) -> Option<Event> {
        lock(&EVENTS).take(id)
    }

    pub fn forget(id: &str) {
        lock(&EVENTS).forget(id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        cell::Cell,
        collections::VecDeque,
        sync::{Mutex, MutexGuard},
    };

    #[test]
    fn a_card_is_off_for_the_first_reason_that_applies() {
        use crate::notify::Notify::{Always, Auto, Never};
        assert_eq!(off_for(Never, true, true, false), Some("notify is never"));
        assert_eq!(
            off_for(Always, true, false, true),
            Some("SSOXY_NO_OPEN is set")
        );
        assert_eq!(off_for(Auto, false, true, true), Some("CI is set"));
        // `always` does not mind CI, and no display is no card for any mode.
        assert_eq!(off_for(Always, false, true, true), None);
        assert_eq!(off_for(Always, false, false, false), Some("no display"));
        assert_eq!(off_for(Auto, false, false, true), None);
    }

    /// The overlay of a test: what it was shown and what the user will do.
    #[derive(Default)]
    pub struct Fake {
        /// Every card shown, in order, replacements included.
        pub shown: Vec<Card>,
        pub closed: Vec<String>,
        /// What the user does, handed out to whoever asks for card `id`.
        pub events: VecDeque<(String, Event)>,
        /// Shows nothing and says so, as an overlay that could not start.
        pub down: bool,
        /// How long showing a card takes, as an overlay slow to start.
        pub delay: Duration,
        /// The overlay went away: the next [`show`] starts one again, unless it is `down`.
        pub dead: bool,
        /// The ids [`forget`] was called with, in order.
        pub forgotten: Vec<String>,
    }

    /// The fake, shared by the threads a test starts (notifications are shown on a thread of their
    /// own). One test at a time holds it ([`SERIAL`]); the others have no overlay.
    static FAKE: Mutex<Option<Fake>> = Mutex::new(None);
    static SERIAL: Mutex<()> = Mutex::new(());

    thread_local! {
        /// Whether this thread's test has put an overlay in place: [`available`] is false for the
        /// others, whatever a test running beside them holds.
        static HERE: Cell<bool> = const { Cell::new(false) };
        /// This is the thread that shows a notice for a test's thread: the switch for notifications
        /// is the test thread's own, and was checked before this thread started.
        static NOTICE: Cell<bool> = const { Cell::new(false) };
        /// `--no-open` or `SSOXY_NO_OPEN` is given ([`crate::browser::no_open`]; in a test that is
        /// always so, which would hide every card, so a test says it with [`forbid_windows`]).
        static FORBID: Cell<bool> = const { Cell::new(false) };
    }

    fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Puts a fake overlay in place until the guard drops.
    #[must_use]
    pub struct Guard(#[expect(dead_code)] MutexGuard<'static, ()>);

    pub fn fake(f: Fake) -> Guard {
        let serial = lock(&SERIAL);
        // Notifications are on in a test that has an overlay, unless it turns them off.
        crate::notify::init(crate::notify::Notify::Always);
        *lock(&FAKE) = Some(f);
        HERE.set(true);
        Guard(serial)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            HERE.set(false);
            FORBID.set(false);
            *lock(&FAKE) = None;
        }
    }

    /// Reads or changes the fake.
    pub fn with<R>(f: impl FnOnce(&mut Fake) -> R) -> R {
        f(lock(&FAKE).as_mut().expect("a fake overlay"))
    }

    /// Pretends `--no-open` was given, as for the real overlay ([`available`]).
    pub fn forbid_windows(on: bool) {
        FORBID.set(on);
    }

    pub fn fake_available() -> bool {
        HERE.get() && !FORBID.get() && lock(&FAKE).as_ref().is_some_and(|f| !f.down)
    }

    /// Whether this thread belongs to a test that has an overlay: the thread that shows a notice
    /// takes it from the one that started it.
    pub fn here() -> (bool, bool) {
        (HERE.get(), FORBID.get())
    }

    pub fn set_notice_thread((here, forbid): (bool, bool)) {
        HERE.set(here);
        FORBID.set(forbid);
        NOTICE.set(true);
    }

    pub fn fake_show(card: &Card) -> bool {
        // Only a test that has an overlay shows on it: a test running beside it, with none, must not
        // put its cards on the other's. As the real overlay, nothing shows while notifications are
        // off (the thread a notice is shown on checked that already).
        if !HERE.get() || FORBID.get() || (!NOTICE.get() && !crate::notify::is_on()) {
            return false;
        }
        let delay = lock(&FAKE).as_ref().map(|f| f.delay).unwrap_or_default();
        std::thread::sleep(delay);
        match lock(&FAKE).as_mut() {
            Some(f) if !f.down => {
                f.dead = false;
                f.shown.push(card.clone());
                true
            }
            _ => false,
        }
    }

    pub fn fake_alive() -> bool {
        lock(&FAKE).as_ref().is_some_and(|f| !f.dead && !f.down)
    }

    /// Notes the call, and leaves what the test scripted: that is the user's future, not the past.
    pub fn fake_forget(id: &str) {
        if !HERE.get() {
            return;
        }
        if let Some(f) = lock(&FAKE).as_mut() {
            f.forgotten.push(id.to_owned());
        }
    }

    pub fn fake_close(id: &str) {
        if !HERE.get() {
            return;
        }
        if let Some(f) = lock(&FAKE).as_mut() {
            f.closed.push(id.to_owned());
        }
    }

    pub fn fake_event(id: &str) -> Option<Event> {
        let mut fake = lock(&FAKE);
        let events = &mut fake.as_mut()?.events;
        let at = events.iter().position(|(i, _)| i == id)?;
        events.remove(at).map(|(_, e)| e)
    }

    #[test]
    fn what_the_user_did_is_taken_once_and_forgotten_on_request() {
        let mut events = Events::default();
        events.push("a".into(), Event::Dismissed);
        events.push("b".into(), Event::Clicked(ButtonKind::StopWaiting));
        events.forget("a");
        assert_eq!(events.take("a"), None, "a new wait does not hear an old ×");
        assert_eq!(
            events.take("b"),
            Some(Event::Clicked(ButtonKind::StopWaiting))
        );
        assert_eq!(events.take("b"), None);
        for n in 0..200 {
            events.push(format!("c{n}"), Event::Dismissed);
        }
        assert!(
            events.0.len() <= Events::MOST,
            "cards nobody asks about do not pile up"
        );
    }
}
