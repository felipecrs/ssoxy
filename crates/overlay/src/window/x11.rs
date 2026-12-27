//! The X11 window (also GNOME and KDE on Wayland, through XWayland): a 32-bit ARGB window a compositor
//! blends, `override-redirect` so no window manager places, decorates or focuses it, typed as a
//! notification and kept above. A click gives it the keyboard focus, and then Esc closes the card.
//! Wayland without XWayland has no window yet (ADR 0057).
use super::{Env, Input, Surface, TITLE, Waker, desktop::Settings};
use crate::Frame;
use std::{
    io,
    os::fd::AsRawFd,
    sync::Arc,
    time::{Duration, Instant},
};
use x11rb::{
    connection::{Connection, RequestConnection as _},
    protocol::{Event, randr::ConnectionExt as _, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

const ESCAPE_KEYSYM: u32 = 0xff1b;
/// The glyphs of the `cursor` font: the arrow and the hand.
const GLYPH_ARROW: u16 = 68;
const GLYPH_HAND: u16 = 60;

pub fn display_available() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty())
}

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

pub struct Window {
    conn: Arc<RustConnection>,
    screen_num: usize,
    /// What the desktop prefers, asked on a thread of its own ([`desktop`](super::desktop)).
    settings: Settings,
    /// Whether a compositor blends the window's alpha: without one the transparent corners would be
    /// black, and the card is drawn opaque instead.
    composited: bool,
    /// The bottom right corner of the primary monitor's work area, found when the window is mapped
    /// and again when the environment is read, not on every frame.
    anchor: Option<(i32, i32)>,
    /// Where the window was last put: x, y, width, height.
    geometry: (i32, i32, u32, u32),
    /// What had the keyboard before a click gave it to the card, to give back when the card leaves.
    prev_focus: Option<(Window32, InputFocus)>,
    win: Window32,
    depth: u8,
    gc: Gcontext,
    root: Window32,
    screen_size: (u16, u16),
    wake_atom: Atom,
    escape: Option<Keycode>,
    cursors: [Cursor; 2],
    pointing: bool,
    size: (u32, u32),
    mapped: bool,
    scale: f32,
    env: (Env, Instant),
    /// What was last drawn, so an expose can draw it again.
    last: Vec<u8>,
}

/// `x11rb`'s window id, named so it does not collide with this file's [`Window`].
type Window32 = u32;

impl Window {
    pub fn new() -> io::Result<Self> {
        let (conn, n) = x11rb::connect(None).map_err(err)?;
        let conn = Arc::new(conn);
        let screen = &conn.setup().roots[n];
        let root = screen.root;
        let screen_size = (screen.width_in_pixels, screen.height_in_pixels);
        // A 32-bit TrueColor visual: with a compositor, the alpha channel is the card's transparency.
        let (depth, visual) = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| d.visuals.iter().map(move |v| (d.depth, v)))
            .find(|(_, v)| v.class == VisualClass::TRUE_COLOR)
            .map(|(d, v)| (d, v.visual_id))
            .ok_or_else(|| io::Error::other("the X server has no 32-bit visual"))?;
        let atom = |name: &str| -> io::Result<Atom> {
            Ok(conn
                .intern_atom(false, name.as_bytes())
                .map_err(err)?
                .reply()
                .map_err(err)?
                .atom)
        };
        let wake_atom = atom("SSOXY_OVERLAY_WAKE")?;
        let cmap = conn.generate_id().map_err(err)?;
        conn.create_colormap(ColormapAlloc::NONE, cmap, root, visual)
            .map_err(err)?;
        let win = conn.generate_id().map_err(err)?;
        conn.create_window(
            depth,
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &CreateWindowAux::new()
                .background_pixel(0)
                .border_pixel(0)
                .colormap(cmap)
                .override_redirect(1)
                .event_mask(
                    EventMask::EXPOSURE
                        | EventMask::POINTER_MOTION
                        | EventMask::LEAVE_WINDOW
                        | EventMask::BUTTON_PRESS
                        | EventMask::BUTTON_RELEASE
                        | EventMask::KEY_PRESS,
                ),
        )
        .map_err(err)?;
        conn.change_property8(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            TITLE.as_bytes(),
        )
        .map_err(err)?;
        conn.change_property8(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"ssoxy-overlay\0ssoxy-overlay\0",
        )
        .map_err(err)?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atom("_NET_WM_WINDOW_TYPE")?,
            AtomEnum::ATOM,
            &[atom("_NET_WM_WINDOW_TYPE_NOTIFICATION")?],
        )
        .map_err(err)?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atom("_NET_WM_STATE")?,
            AtomEnum::ATOM,
            &[
                atom("_NET_WM_STATE_ABOVE")?,
                atom("_NET_WM_STATE_SKIP_TASKBAR")?,
                atom("_NET_WM_STATE_SKIP_PAGER")?,
                atom("_NET_WM_STATE_STICKY")?,
            ],
        )
        .map_err(err)?;
        // WM_HINTS with the input flag set to false: a window manager that looks at it does not focus the card.
        conn.change_property32(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            &[1, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .map_err(err)?;
        let gc = conn.generate_id().map_err(err)?;
        conn.create_gc(gc, win, &CreateGCAux::new()).map_err(err)?;
        let font = conn.generate_id().map_err(err)?;
        conn.open_font(font, b"cursor").map_err(err)?;
        let mut cursors = [0; 2];
        for (c, glyph) in cursors.iter_mut().zip([GLYPH_ARROW, GLYPH_HAND]) {
            *c = conn.generate_id().map_err(err)?;
            conn.create_glyph_cursor(
                *c,
                font,
                font,
                glyph,
                glyph + 1,
                0,
                0,
                0,
                0xffff,
                0xffff,
                0xffff,
            )
            .map_err(err)?;
        }
        conn.change_window_attributes(win, &ChangeWindowAttributesAux::new().cursor(cursors[0]))
            .map_err(err)?;
        let escape = escape_keycode(&conn);
        conn.flush().map_err(err)?;
        let settings = Settings::start();
        let env = (read_env(&conn, root, &settings), Instant::now());
        let composited = compositor_runs(&conn, n);
        Ok(Self {
            conn,
            screen_num: n,
            settings,
            composited,
            anchor: None,
            geometry: (0, 0, 0, 0),
            prev_focus: None,
            win,
            depth,
            gc,
            root,
            screen_size,
            wake_atom,
            escape,
            cursors,
            pointing: false,
            size: (1, 1),
            mapped: false,
            scale: env.0.scale,
            env,
            last: Vec::new(),
        })
    }

    /// The bottom right corner of the primary monitor's work area (the monitor without panels), as
    /// far as the desktop says: `_NET_WORKAREA` is the union over all monitors, so it is cut to the
    /// primary monitor's rectangle (RandR), and the whole screen stands in for what is not known.
    fn find_anchor(&self) -> (i32, i32) {
        let rect = |x: i32, y: i32, w: i32, h: i32| (x, y, x + w, y + h);
        let screen = rect(
            0,
            0,
            i32::from(self.screen_size.0),
            i32::from(self.screen_size.1),
        );
        let work = (|| {
            let atom = self
                .conn
                .intern_atom(false, b"_NET_WORKAREA")
                .ok()?
                .reply()
                .ok()?
                .atom;
            let reply = self
                .conn
                .get_property(false, self.root, atom, AtomEnum::CARDINAL, 0, 4)
                .ok()?
                .reply()
                .ok()?;
            let v: Vec<u32> = reply.value32()?.collect();
            (v.len() == 4).then(|| rect(v[0] as i32, v[1] as i32, v[2] as i32, v[3] as i32))
        })();
        let monitor = (|| {
            let monitors = self
                .conn
                .randr_get_monitors(self.root, true)
                .ok()?
                .reply()
                .ok()?
                .monitors;
            let m = monitors.iter().find(|m| m.primary).or(monitors.first())?;
            Some(rect(
                i32::from(m.x),
                i32::from(m.y),
                i32::from(m.width),
                i32::from(m.height),
            ))
        })();
        let area = match (monitor, work) {
            (Some(m), Some(w)) => {
                let cut = (m.0.max(w.0), m.1.max(w.1), m.2.min(w.2), m.3.min(w.3));
                if cut.0 < cut.2 && cut.1 < cut.3 {
                    cut
                } else {
                    m
                }
            }
            (Some(m), None) => m,
            (None, Some(w)) => w,
            (None, None) => screen,
        };
        (area.2, area.3)
    }

    /// The window's pixels as the server wants them, in strips that fit a request (a card at a high
    /// scale is larger than the 256 KiB a server takes without BIG-REQUESTS).
    fn draw(&self) -> io::Result<()> {
        if self.last.is_empty() {
            return Ok(());
        }
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let row = w * 4;
        let most = self.conn.maximum_request_bytes().saturating_sub(64);
        let rows = (most / row.max(1)).clamp(1, h);
        for (n, strip) in self.last.chunks(rows * row).enumerate() {
            self.conn
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    self.win,
                    self.gc,
                    w as u16,
                    (strip.len() / row) as u16,
                    0,
                    (n * rows) as i16,
                    0,
                    self.depth,
                    strip,
                )
                .map_err(err)?;
        }
        self.conn.flush().map_err(err)
    }

    fn translate(&mut self, event: Event, out: &mut Vec<Input>) -> io::Result<()> {
        match &event {
            Event::ButtonPress(b) | Event::ButtonRelease(b) => eprintln!(
                "DBG x11 button type={} at=({},{}) root=({},{}) mapped={} geometry={:?}",
                b.response_type,
                b.event_x,
                b.event_y,
                b.root_x,
                b.root_y,
                self.mapped,
                self.geometry
            ),
            Event::MotionNotify(m) => eprintln!("DBG x11 motion ({},{})", m.event_x, m.event_y),
            Event::LeaveNotify(l) => eprintln!(
                "DBG x11 leave mode={:?} detail={:?} at=({},{})",
                l.mode, l.detail, l.event_x, l.event_y
            ),
            _ => {}
        }
        match event {
            Event::Expose(e) if e.count == 0 => self.draw()?,
            Event::MotionNotify(m) => out.push(Input::Moved(Some((
                f32::from(m.event_x) / self.scale,
                f32::from(m.event_y) / self.scale,
            )))),
            Event::LeaveNotify(_) => out.push(Input::Moved(None)),
            Event::ButtonPress(b) if b.detail == 1 => {
                // A click gives the card the keyboard, so Esc closes it. Nothing else takes the focus,
                // and the one that had it gets it back when the card leaves.
                if self.prev_focus.is_none()
                    && let Some(now) = self
                        .conn
                        .get_input_focus()
                        .ok()
                        .and_then(|c| c.reply().ok())
                    && now.focus != self.win
                {
                    self.prev_focus = Some((now.focus, now.revert_to));
                }
                let _ = self.conn.set_input_focus(
                    InputFocus::POINTER_ROOT,
                    self.win,
                    x11rb::CURRENT_TIME,
                );
                out.push(Input::Moved(Some((
                    f32::from(b.event_x) / self.scale,
                    f32::from(b.event_y) / self.scale,
                ))));
                out.push(Input::Button(true));
            }
            Event::ButtonRelease(b) if b.detail == 1 => out.push(Input::Button(false)),
            Event::KeyPress(k) if Some(k.detail) == self.escape => out.push(Input::Escape),
            _ => {}
        }
        Ok(())
    }
}

fn escape_keycode(conn: &RustConnection) -> Option<Keycode> {
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .ok()?
        .reply()
        .ok()?;
    let per = usize::from(map.keysyms_per_keycode);
    map.keysyms
        .chunks(per.max(1))
        .position(|k| k.first() == Some(&ESCAPE_KEYSYM))
        .map(|i| min + i as u8)
}

/// Whether a compositor owns `_NET_WM_CM_S<screen>`, which is what a window's alpha needs.
fn compositor_runs(conn: &RustConnection, screen: usize) -> bool {
    (|| {
        let atom = conn
            .intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let owner = conn.get_selection_owner(atom).ok()?.reply().ok()?.owner;
        Some(owner != x11rb::NONE)
    })()
    // Not known: draw as if there were one, which is what nearly every desktop has.
    .unwrap_or(true)
}

/// How the desktop wants things drawn. `Xft.dpi` is the scale; the theme and the animations switch
/// come from [`Settings`] (the settings portal, then GNOME's settings), and
/// `SSOXY_REDUCE_MOTION=1`, which the overlay's loop reads, asks for calm on any desktop.
fn read_env(conn: &RustConnection, root: Window32, settings: &Settings) -> Env {
    let scale = (|| {
        let reply = conn
            .get_property(
                false,
                root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                16384,
            )
            .ok()?
            .reply()
            .ok()?;
        let text = String::from_utf8_lossy(&reply.value).into_owned();
        let dpi: f32 = text
            .lines()
            .find_map(|l| l.strip_prefix("Xft.dpi:"))?
            .trim()
            .parse()
            .ok()?;
        Some((dpi / 96.0).clamp(1.0, 4.0))
    })()
    .unwrap_or(1.0);
    let prefs = settings.get();
    Env {
        scale,
        dark: prefs.dark,
        reduce_motion: prefs.reduce_motion,
    }
}

impl Surface for Window {
    fn env(&mut self) -> Env {
        if self.env.1.elapsed() > Duration::from_secs(60) {
            self.env = (
                read_env(&self.conn, self.root, &self.settings),
                Instant::now(),
            );
            self.scale = self.env.0.scale;
            self.composited = compositor_runs(&self.conn, self.screen_num);
            // A monitor or a panel may have moved.
            self.anchor = None;
        } else {
            // The theme the portal gave since, which is not a round trip to the server.
            let prefs = self.settings.get();
            self.env.0.dark = prefs.dark;
            self.env.0.reduce_motion = prefs.reduce_motion;
        }
        self.env.0
    }

    fn waker(&self) -> Waker {
        let (conn, win, atom) = (self.conn.clone(), self.win, self.wake_atom);
        // A client message to our own window ends the poll in `wait`. It needs no reply, so another
        // thread never reads from the socket the main thread polls.
        Box::new(move || {
            let event = ClientMessageEvent::new(32, win, atom, [0u32; 5]);
            let _ = conn.send_event(false, win, EventMask::NO_EVENT, event);
            let _ = conn.flush();
        })
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<Vec<Input>> {
        let mut out = Vec::new();
        let mut ready = false;
        loop {
            // An error here is the connection: the server went away, and nothing more will come. It
            // ends the overlay, and does not leave the loop to poll an end of file for ever.
            while let Some(event) = self.conn.poll_for_event().map_err(err)? {
                ready = true;
                self.translate(event, &mut out)?;
            }
            if ready || timeout.is_zero() {
                return Ok(out);
            }
            let mut fd = libc::pollfd {
                fd: self.conn.stream().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd, and the timeout is in milliseconds.
            let n =
                unsafe { libc::poll(&mut fd, 1, timeout.as_millis().min(i32::MAX as u128) as i32) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    return Ok(out);
                }
                return Err(e);
            }
            if n == 0 {
                return Ok(out);
            }
            if fd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err(io::Error::other("the X connection failed"));
            }
            // Something arrived: read it, and return what it was (a wake-up gives no input). An end
            // of file shows as an error from `poll_for_event` on the next turn.
            ready = true;
        }
    }

    fn present(&mut self, frame: &Frame) -> io::Result<()> {
        if frame.width <= 1 && frame.height <= 1 {
            if self.mapped {
                self.conn.unmap_window(self.win).map_err(err)?;
                self.mapped = false;
                self.last.clear();
                // The keyboard goes back to what had it, unless the user has moved it since.
                if let Some((was, revert)) = self.prev_focus.take()
                    && self
                        .conn
                        .get_input_focus()
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .is_some_and(|now| now.focus == self.win)
                {
                    let _ = self.conn.set_input_focus(revert, was, x11rb::CURRENT_TIME);
                }
                self.conn.flush().map_err(err)?;
            }
            return Ok(());
        }
        if frame.pointing != self.pointing {
            self.pointing = frame.pointing;
            let cursor = self.cursors[usize::from(self.pointing)];
            self.conn
                .change_window_attributes(
                    self.win,
                    &ChangeWindowAttributesAux::new().cursor(cursor),
                )
                .map_err(err)?;
        }
        // The pixels as the server wants them: premultiplied BGRA, little-endian ARGB. Without a
        // compositor the alpha would show as black, so the card is put over the theme's own ground.
        let ground: [u32; 3] = if self.env.0.dark {
            [0x1c, 0x1c, 0x21]
        } else {
            [0xf5, 0xf5, 0xf7]
        };
        self.last.clear();
        self.last.reserve(frame.pixels.len() * 4);
        for p in &frame.pixels {
            if self.composited {
                self.last.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            } else {
                let behind = 255 - u32::from(p[3]);
                let over = |c: u8, g: u32| (u32::from(c) + g * behind / 255).min(255) as u8;
                self.last.extend_from_slice(&[
                    over(p[2], ground[2]),
                    over(p[1], ground[1]),
                    over(p[0], ground[0]),
                    255,
                ]);
            }
        }
        let (x, y) = match self.anchor {
            Some(a) => a,
            None => {
                let a = self.find_anchor();
                self.anchor = Some(a);
                a
            }
        };
        let geometry = (
            x - frame.width as i32,
            y - frame.height as i32,
            frame.width,
            frame.height,
        );
        if geometry != self.geometry {
            let aux = ConfigureWindowAux::new()
                .x(geometry.0)
                .y(geometry.1)
                .width(frame.width)
                .height(frame.height)
                .stack_mode(StackMode::ABOVE);
            self.conn.configure_window(self.win, &aux).map_err(err)?;
            self.geometry = geometry;
        }
        self.size = (frame.width, frame.height);
        if !self.mapped {
            self.conn.map_window(self.win).map_err(err)?;
            self.mapped = true;
        }
        self.draw()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }
}
