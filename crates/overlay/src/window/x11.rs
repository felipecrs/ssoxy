//! The X11 window (also GNOME and KDE on Wayland, through XWayland): a 32-bit ARGB window a compositor
//! blends, `override-redirect` so no window manager places, decorates or focuses it, typed as a
//! notification and kept above. A click gives it the keyboard focus, and then Esc closes the card.
//! Wayland without XWayland has no window yet (ADR 0057).
use super::{Env, Input, Surface, TITLE, Waker};
use crate::Frame;
use std::{
    io,
    os::fd::AsRawFd,
    sync::Arc,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{Event, xproto::*},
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
        let env = (read_env(&conn, root), Instant::now());
        Ok(Self {
            conn,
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

    fn work_area(&self) -> (i32, i32) {
        // `_NET_WORKAREA` is the screen without panels: x, y, width, height of the first desktop.
        let area = (|| {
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
            (v.len() == 4).then(|| ((v[0] + v[2]) as i32, (v[1] + v[3]) as i32))
        })();
        area.unwrap_or((i32::from(self.screen_size.0), i32::from(self.screen_size.1)))
    }

    fn draw(&self) {
        if self.last.is_empty() {
            return;
        }
        let _ = self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            self.win,
            self.gc,
            self.size.0 as u16,
            self.size.1 as u16,
            0,
            0,
            0,
            self.depth,
            &self.last,
        );
        let _ = self.conn.flush();
    }

    fn translate(&self, event: Event, out: &mut Vec<Input>) {
        match event {
            Event::Expose(e) if e.count == 0 => self.draw(),
            Event::MotionNotify(m) => out.push(Input::Moved(Some((
                f32::from(m.event_x) / self.scale,
                f32::from(m.event_y) / self.scale,
            )))),
            Event::LeaveNotify(_) => out.push(Input::Moved(None)),
            Event::ButtonPress(b) if b.detail == 1 => {
                // A click gives the card the keyboard, so Esc closes it. Nothing else takes the focus.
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

/// How the desktop wants things drawn. `Xft.dpi` is the scale; GNOME's settings are the theme and
/// the animations switch; `SSOXY_REDUCE_MOTION=1` asks for calm on any desktop.
fn read_env(conn: &RustConnection, root: Window32) -> Env {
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
    let gsetting = |key: &str| -> Option<String> {
        let out = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", key])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let dark =
        gsetting("color-scheme").is_none_or(|s| !s.contains("default") && !s.contains("light"));
    let reduce_motion = gsetting("enable-animations").is_some_and(|s| s == "false")
        || std::env::var_os("SSOXY_REDUCE_MOTION").is_some_and(|v| v == "1");
    Env {
        scale,
        dark,
        reduce_motion,
    }
}

impl Surface for Window {
    fn env(&mut self) -> Env {
        if self.env.1.elapsed() > Duration::from_secs(60) {
            self.env = (read_env(&self.conn, self.root), Instant::now());
            self.scale = self.env.0.scale;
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

    fn wait(&mut self, timeout: Duration) -> Vec<Input> {
        let mut out = Vec::new();
        let mut ready = false;
        loop {
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                ready = true;
                self.translate(event, &mut out);
            }
            if ready || timeout.is_zero() {
                return out;
            }
            let mut fd = libc::pollfd {
                fd: self.conn.stream().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd, and the timeout is in milliseconds.
            let n =
                unsafe { libc::poll(&mut fd, 1, timeout.as_millis().min(i32::MAX as u128) as i32) };
            if n <= 0 {
                return out;
            }
            // Something arrived: read it, and return what it was (a wake-up gives no input).
            ready = true;
        }
    }

    fn present(&mut self, frame: &Frame) {
        if frame.width <= 1 && frame.height <= 1 {
            if self.mapped {
                let _ = self.conn.unmap_window(self.win);
                let _ = self.conn.flush();
                self.mapped = false;
                self.last.clear();
            }
            return;
        }
        if frame.pointing != self.pointing {
            self.pointing = frame.pointing;
            let cursor = self.cursors[usize::from(self.pointing)];
            let _ = self.conn.change_window_attributes(
                self.win,
                &ChangeWindowAttributesAux::new().cursor(cursor),
            );
        }
        // The pixels as the server wants them: premultiplied BGRA, little-endian ARGB.
        self.last.clear();
        self.last.reserve(frame.pixels.len() * 4);
        for p in &frame.pixels {
            self.last.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
        let (x, y) = self.work_area();
        let aux = ConfigureWindowAux::new()
            .x(x - frame.width as i32)
            .y(y - frame.height as i32)
            .width(frame.width)
            .height(frame.height)
            .stack_mode(StackMode::ABOVE);
        let _ = self.conn.configure_window(self.win, &aux);
        self.size = (frame.width, frame.height);
        if !self.mapped {
            let _ = self.conn.map_window(self.win);
            self.mapped = true;
        }
        self.draw();
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }
}
