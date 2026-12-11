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
#[cfg_attr(test, expect(dead_code))]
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
    let _ = id;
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

#[cfg(not(test))]
mod real {
    use super::*;
    use ssoxy_overlay::{client::Client, protocol::FromOverlay, window::display_available};
    use std::sync::{Arc, Mutex, MutexGuard};

    enum State {
        /// Not tried yet.
        Fresh,
        Up(Arc<Client>),
        /// Failed at this time: not tried again for [`DOWN_FOR`].
        Down(Instant),
    }

    /// Held only to read or change which client there is, never across a connection or a write: a
    /// thread that waits for the overlay does not hold up the others.
    static STATE: Mutex<State> = Mutex::new(State::Fresh);
    /// Held while one thread connects (which can start the overlay), so that two do not.
    static CONNECTING: Mutex<()> = Mutex::new(());
    static EVENTS: Mutex<Events> = Mutex::new(Events(std::collections::VecDeque::new()));

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn available() -> bool {
        // Like `--no-open`, `SSOXY_NO_OPEN` keeps every window off the desktop.
        if crate::browser::no_open() {
            return false;
        }
        match &*lock(&STATE) {
            State::Down(at) if at.elapsed() < DOWN_FOR => false,
            State::Up(c) if !c.is_alive() => true,
            _ => display_available(),
        }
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

    /// The client that is up, if there is one.
    fn up() -> Option<Arc<Client>> {
        match &*lock(&STATE) {
            State::Up(c) if c.is_alive() => Some(c.clone()),
            _ => None,
        }
    }

    /// The client to use, connecting first if there is none. `None` when the overlay cannot be had,
    /// which is remembered for [`DOWN_FOR`].
    fn client() -> Option<Arc<Client>> {
        if let Some(c) = up() {
            return Some(c);
        }
        let _connecting = lock(&CONNECTING);
        // Another thread may have connected while this one waited.
        if let Some(c) = up() {
            return Some(c);
        }
        match connect() {
            Some(c) => {
                *lock(&STATE) = State::Up(c.clone());
                Some(c)
            }
            None => {
                *lock(&STATE) = State::Down(Instant::now());
                None
            }
        }
    }

    pub fn show(card: &Card) -> bool {
        if !available() {
            return false;
        }
        // A client whose overlay went away is made again, once, unless the overlay is there and
        // does not answer: that is down, and the wait goes on without a card.
        for _ in 0..2 {
            let Some(c) = client() else {
                return false;
            };
            if c.show(card) {
                return true;
            }
            let hung = c.timed_out();
            {
                let mut state = lock(&STATE);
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
        *lock(&STATE) = State::Down(Instant::now());
        false
    }

    pub fn alive() -> bool {
        up().is_some()
    }

    pub fn close(id: &str) {
        if let Some(c) = up() {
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
