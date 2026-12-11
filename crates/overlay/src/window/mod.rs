//! Where the card goes on screen: one small native file per OS (ADR 0057). Each puts the pixels of a
//! [`crate::Frame`] in a transparent, always-on-top window at a corner, without taking the focus, and
//! turns the pointer and Esc into [`Input`]. egui, the cards and the timing are in the rest of the
//! crate; nothing here decides anything.
//!
//! A window may only be opened by the overlay process (`ssoxy overlay`), and tests never do: they draw
//! into buffers. The end-to-end tests that do open one run only in CI's VMs and containers.
use crate::Frame;
use std::{
    io,
    time::{Duration, Instant},
};

#[cfg(all(unix, not(target_os = "macos")))]
mod desktop;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

/// What the user did in the window.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Input {
    /// The pointer moved to this point (logical pixels, from the window's top left), or left the window.
    Moved(Option<(f32, f32)>),
    /// The primary button went down (`true`) or up.
    Button(bool),
    Escape,
}

/// What the desktop says about how to draw, read again every few seconds.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Env {
    pub scale: f32,
    pub dark: bool,
    pub reduce_motion: bool,
}

impl Default for Env {
    fn default() -> Self {
        Self {
            scale: 1.0,
            dark: true,
            reduce_motion: false,
        }
    }
}

/// A way to wake the thread that waits in [`Surface::wait`] from another, so a message from a client is
/// drawn at once.
pub type Waker = Box<dyn Fn() + Send + Sync>;

pub trait Surface {
    fn env(&mut self) -> Env;
    fn waker(&self) -> Waker;
    /// Waits up to `timeout` for input or a wake-up, and returns the input. An error means the window
    /// system is gone (the X connection closed): the overlay ends, and its clients fall back.
    fn wait(&mut self, timeout: Duration) -> io::Result<Vec<Input>>;
    /// The time the loop keeps its animations and its idle exit by: the clock, unless a test runs the
    /// loop on a clock of its own.
    fn now(&self) -> Instant {
        Instant::now()
    }
    /// Whether [`Surface::waker`] ends a wait, so a wait may be long. False where the loop must look
    /// for the pointer itself.
    fn wakes(&self) -> bool {
        true
    }
    /// Puts `frame` on screen, or takes the window down when it is empty (`frame.width == 1`).
    fn present(&mut self, frame: &Frame) -> io::Result<()>;
    /// The window's title and class, for the end-to-end tests to find it by.
    fn title() -> &'static str
    where
        Self: Sized,
    {
        TITLE
    }
}

/// The title of the overlay's window. A test looks for it.
pub const TITLE: &str = "ssoxy overlay";

/// Whether this session has a desktop to draw on: a Windows session that is not a service's, a
/// macOS login session, or an X11 server to connect to. Without one the overlay never starts, and ssoxy
/// says on stderr what it would have shown.
pub fn display_available() -> bool {
    #[cfg(windows)]
    return windows::display_available();
    #[cfg(target_os = "macos")]
    return macos::display_available();
    #[cfg(all(unix, not(target_os = "macos")))]
    return x11::display_available();
    #[cfg(not(any(windows, unix)))]
    return false;
}

/// Opens the window system. The window itself is made when the first card is shown.
pub fn open() -> io::Result<Box<dyn Surface>> {
    #[cfg(windows)]
    return Ok(Box::new(windows::Window::new()?));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::Window::new()?));
    #[cfg(all(unix, not(target_os = "macos")))]
    return Ok(Box::new(x11::Window::new()?));
    #[cfg(not(any(windows, unix)))]
    return Err(io::Error::other("no window system for this OS"));
}
