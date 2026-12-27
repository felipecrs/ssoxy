//! The macOS window: a borderless, non-activating `NSPanel` above everything, clear so the card's
//! alpha shows, at the top right of the screen. It never activates ssoxy, so the user keeps typing
//! where they were. The overlay runs its loop on the main thread, which AppKit needs.
//!
//! The panel is not an `NSView` subclass: the pointer is read from `NSEvent` and the button and Esc
//! from the events the panel receives. The panel is a subclass that can become the key window, so that
//! Esc works once the user has clicked the card; it still never activates ssoxy.
use super::{Env, Input, Surface, Waker};
use crate::Frame;
use objc2::{
    AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBitmapFormat,
    NSBitmapImageRep, NSColor, NSCursor, NSDeviceRGBColorSpace, NSEvent, NSEventMask, NSEventType,
    NSImage, NSImageView, NSPanel, NSScreen, NSStatusWindowLevel, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString, NSUserDefaults,
};
use std::{
    io,
    time::{Duration, Instant},
};

/// The key code of Esc, the same on every Mac keyboard.
const KEY_ESCAPE: u16 = 53;

define_class!(
    /// The overlay's panel. A borderless panel cannot become the key window, which is what receives
    /// Esc; this one can, and being non-activating it still never makes ssoxy the active app, so the
    /// user's own app keeps the focus until they click the card.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "SsoxyOverlayPanel"]
    struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const std::ffi::c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const std::ffi::c_void);
}

/// Whether this process is in a login session, which has a window server; an ssh session without
/// one cannot make an NSPanel. Asked of any thread: the client of the overlay asks it from the
/// threads of ssoxy's own work, and only the overlay process makes the window on its main thread.
pub fn display_available() -> bool {
    // SAFETY: returns a CFDictionary this code owns, or null with no session; it is released here.
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    if session.is_null() {
        return false;
    }
    // SAFETY: `session` is a Core Foundation object that was returned retained.
    unsafe { CFRelease(session) };
    true
}

pub struct Window {
    mtm: MainThreadMarker,
    app: Retained<NSApplication>,
    panel: Retained<KeyPanel>,
    view: Retained<NSImageView>,
    size: NSSize,
    shown: bool,
    /// Whether the hand is the cursor over the card.
    pointing: bool,
    pointer: Option<(f32, f32)>,
    env: (Env, Instant),
}

impl Window {
    pub fn new() -> io::Result<Self> {
        // Without a window server (an ssh session) AppKit has nothing to talk to: an error, and the
        // overlay does not start.
        if !display_available() {
            return Err(io::Error::other("no window server in this session"));
        }
        let mtm = MainThreadMarker::new().ok_or_else(|| {
            io::Error::other("the overlay window must be made on the main thread")
        })?;
        let app = NSApplication::sharedApplication(mtm);
        // An accessory app has no Dock icon and no menu bar, and never becomes the active app by itself.
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let this = mtm.alloc::<KeyPanel>().set_ivars(());
        // SAFETY: the superclass's designated initializer, with valid arguments, on the main thread.
        let panel: Retained<KeyPanel> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        // `setFloatingPanel` sets the floating level (3), so the level comes after it.
        panel.setFloatingPanel(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setHidesOnDeactivate(false);
        panel.setAcceptsMouseMovedEvents(true);
        // SAFETY: the panel is ours and nothing else holds it, so it is not released twice.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect);
        panel.setContentView(Some(&view));
        let env = (read_env(mtm), Instant::now());
        Ok(Self {
            mtm,
            app,
            panel,
            view,
            size: NSSize::new(1.0, 1.0),
            shown: false,
            pointing: false,
            pointer: None,
            env,
        })
    }

    /// The pointer in the card's own coordinates (points from its top left), if it is over it.
    fn pointer_in_card(&self) -> Option<(f32, f32)> {
        let at = NSEvent::mouseLocation();
        let frame = self.panel.frame();
        let (x, y) = (
            at.x - frame.origin.x,
            frame.origin.y + frame.size.height - at.y,
        );
        (self.shown && x >= 0.0 && y >= 0.0 && x < frame.size.width && y < frame.size.height)
            .then_some((x as f32, y as f32))
    }
}

/// The screen the card is on: the primary one, with the menu bar. `mainScreen` follows the
/// keyboard focus, which would move a card to another display, under the pointer (ADR 0095).
fn primary_screen(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    NSScreen::screens(mtm).firstObject()
}

fn read_env(mtm: MainThreadMarker) -> Env {
    let scale = primary_screen(mtm).map_or(1.0, |s| s.backingScaleFactor() as f32);
    // "Dark" only when set: a light Mac has no such key.
    let style = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("AppleInterfaceStyle"));
    let dark = style.is_some_and(|s| s.to_string() == "Dark");
    let reduce_motion = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    Env {
        scale,
        dark,
        reduce_motion,
    }
}

impl Surface for Window {
    fn env(&mut self) -> Env {
        if self.env.1.elapsed() > Duration::from_secs(5) {
            self.env = (read_env(self.mtm), Instant::now());
        }
        self.env.0
    }

    fn waker(&self) -> Waker {
        // The loop looks again every 50 ms on its own, which is quick enough for a card to appear.
        Box::new(|| {})
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<Vec<Input>> {
        // What AppKit hands out is released at the end of each turn, not when the process ends.
        Ok(autoreleasepool(|_| self.wait_in_pool(timeout)))
    }

    /// Nothing wakes the event loop from another thread here, so it looks every 50 ms.
    fn wakes(&self) -> bool {
        false
    }

    fn present(&mut self, frame: &Frame) -> io::Result<()> {
        autoreleasepool(|_| self.present_in_pool(frame))
    }
}

impl Window {
    fn wait_in_pool(&mut self, timeout: Duration) -> Vec<Input> {
        let mut out = Vec::new();
        let until = NSDate::dateWithTimeIntervalSinceNow(timeout.as_secs_f64());
        let mut date = Some(&*until);
        let past = NSDate::distantPast();
        // SAFETY: the default run loop mode constant is valid for the life of the process.
        let mode = unsafe { NSDefaultRunLoopMode };
        // The first event may wait; then take what else is already there.
        while let Some(event) = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            date,
            mode,
            true,
        ) {
            date = Some(&past);
            match event.r#type() {
                NSEventType::LeftMouseDown => {
                    out.push(Input::Moved(self.pointer_in_card()));
                    out.push(Input::Button(true));
                }
                NSEventType::LeftMouseUp => out.push(Input::Button(false)),
                NSEventType::KeyDown if event.keyCode() == KEY_ESCAPE => out.push(Input::Escape),
                _ => {}
            }
            self.app.sendEvent(&event);
        }
        let now = self.pointer_in_card();
        if now != self.pointer {
            self.pointer = now;
            out.insert(0, Input::Moved(now));
        }
        out
    }

    fn present_in_pool(&mut self, frame: &Frame) -> io::Result<()> {
        if frame.width <= 1 && frame.height <= 1 {
            if self.shown {
                self.panel.orderOut(None::<&AnyObject>);
                self.shown = false;
            }
            return Ok(());
        }
        let scale = f64::from(self.env.0.scale.max(1.0));
        let size = NSSize::new(
            f64::from(frame.width) / scale,
            f64::from(frame.height) / scale,
        );
        // SAFETY: no planes are given, so AppKit allocates the bitmap; the arguments describe 8-bit RGBA
        // rows of `width` pixels, premultiplied (the default format).
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                frame.width as isize,
                frame.height as isize,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                NSBitmapFormat::empty(),
                (frame.width * 4) as isize,
                32,
            )
        };
        let Some(rep) = rep else { return Ok(()) };
        let data = rep.bitmapData();
        if data.is_null() {
            return Ok(());
        }
        // SAFETY: the bitmap is `width * height * 4` bytes, and `pixels` has that many pixels.
        unsafe {
            let dst = std::slice::from_raw_parts_mut(data, frame.pixels.len() * 4);
            for (i, p) in frame.pixels.iter().enumerate() {
                dst[i * 4..i * 4 + 4].copy_from_slice(p);
            }
        }
        let image = NSImage::initWithSize(NSImage::alloc(), size);
        image.addRepresentation(&rep);
        self.view.setImage(Some(&image));
        self.size = size;
        let area = primary_screen(self.mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(1440.0, 900.0),
            ));
        // The top right corner of the screen without the menu bar and the Dock.
        let origin = NSPoint::new(
            area.origin.x + area.size.width - size.width,
            area.origin.y + area.size.height - size.height,
        );
        self.panel.setFrame_display(NSRect::new(origin, size), true);
        // The hand over a button, as every other app has it.
        if frame.pointing != self.pointing {
            self.pointing = frame.pointing;
            if frame.pointing {
                NSCursor::pointingHandCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
        }
        if !self.shown {
            // Without activating ssoxy: the user's app keeps the keyboard.
            self.panel.orderFrontRegardless();
            self.shown = true;
        }
        Ok(())
    }
}
