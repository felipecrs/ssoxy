//! Stops a takeover when the user types or clicks. While a screen method drives the browser, a
//! short-lived thread watches the keyboard and mouse, and the drivers [`check`] before every burst
//! of keys, so once the user moves, ssoxy sends nothing more and fails with [`Interrupted`].
//!
//! ssoxy's own keys carry enigo's marker (`enigo::EVENT_MARKER`): the `dwExtraInfo` of each
//! `SendInput` event on Windows, the `kCGEventSourceUserData` field on macOS. Any other event is the
//! user's, including one another program injects (an on-screen keyboard, a remote desktop, the
//! e2e tests). Windows watches with low-level keyboard and mouse hooks, macOS with an event tap.
//! Linux drives the desktop through the RemoteDesktop portal, which shows nothing of the user's
//! input, so there only the focus checks before each burst stop a takeover. See
//! docs/adr/0011-dialogs.md.
use anyhow::Result;
use ssoxy_core::takeover::Interrupted;
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the user typed or clicked since the watch began.
static TOUCHED: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State::Off);

enum State {
    Off,
    /// A takeover began, but ssoxy has sent no key yet.
    Ready,
    /// Watching since the first [`check`]; `None` where the platform can't.
    On(#[expect(dead_code)] Option<imp::Hooks>),
}

/// A takeover in progress: [`check`] watches the keyboard and mouse from its first call until this
/// drops.
#[must_use]
pub struct Watch(());

/// Begins a takeover. The watch itself starts at the first [`check`], right before ssoxy's first
/// key: what the user does before that, such as moving the mouse off the dialog they just
/// answered, lands nowhere ssoxy types.
pub fn watch() -> Watch {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::Ready;
    TOUCHED.store(false, Ordering::Relaxed);
    Watch(())
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Taken out under the lock, and dropped (which stops the watching thread) outside it.
        let _stopped = std::mem::replace(
            &mut *STATE.lock().unwrap_or_else(|e| e.into_inner()),
            State::Off,
        );
    }
}

/// Call before each burst of keys: fails with [`Interrupted`] once the user typed or clicked since
/// the first call of this takeover. Outside a [`watch`], it passes.
pub fn check() -> Result<()> {
    {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        match *state {
            State::Off => return Ok(()),
            State::Ready => *state = State::On(imp::start()),
            State::On(_) => {}
        }
    }
    if TOUCHED.load(Ordering::Relaxed) {
        return Err(Interrupted.into());
    }
    Ok(())
}

/// An input event, in the terms [`Judge`] needs on every platform.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(any(test, windows, target_os = "macos")), expect(dead_code))]
enum Input {
    /// A key went down, or a modifier did.
    Press,
    /// A key or button went up, or anything else that does not count.
    Release,
    /// A mouse button went down.
    Button,
    Wheel,
    /// The pointer moved to `x`, `y`.
    Move {
        x: f64,
        y: f64,
    },
}

/// How far, in pixels, the pointer may drift before a move counts: a mouse knocked on the desk, or
/// a touchpad's jitter.
const SLACK: f64 = 8.0;

/// Tells the user's input from ssoxy's own and from noise.
#[derive(Default)]
struct Judge {
    /// Where the pointer was at the first move seen.
    from: Option<(f64, f64)>,
}

impl Judge {
    /// Whether `input` is the user's. ssoxy's own (`own`) never is, nor a key or button let go (one
    /// held from before the watch), nor a move within [`SLACK`] of where the pointer started.
    fn users(&mut self, input: Input, own: bool) -> bool {
        if own {
            return false;
        }
        match input {
            Input::Release => false,
            Input::Move { x, y } => {
                let (fx, fy) = *self.from.get_or_insert((x, y));
                (x - fx).abs().max((y - fy).abs()) > SLACK
            }
            Input::Press | Input::Button | Input::Wheel => true,
        }
    }
}

thread_local! {
    /// The watching thread's judge; each watch runs on a thread of its own.
    static JUDGE: RefCell<Judge> = RefCell::default();
}

/// Called by the platform's watcher for every event it sees.
#[cfg_attr(not(any(windows, target_os = "macos")), expect(dead_code))]
fn saw(input: Input, own: bool) {
    if JUDGE.with_borrow_mut(|j| j.users(input, own)) {
        TOUCHED.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
mod imp {
    //! Low-level keyboard and mouse hooks on a thread of their own, which runs the message loop
    //! they need. Windows calls them before any window gets the event, and gives each at most a
    //! second (LowLevelHooksTimeout); they only read the event.
    use super::{Input, saw};
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
        PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
        WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_USER, WM_XBUTTONDOWN,
    };

    /// The hooks' thread, which unhooks once it ends.
    pub struct Hooks {
        thread: u32,
        handle: Option<JoinHandle<()>>,
    }

    pub fn start() -> Option<Hooks> {
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("ssoxy-watch".into())
            .spawn(move || {
                let mut msg = MSG::default();
                // SAFETY: plain Win32 calls on this thread; the hook procedures below only read the
                // structs Windows passes them.
                unsafe {
                    // Gives the thread its message queue, so the WM_QUIT of the drop is not lost.
                    let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                    let module = GetModuleHandleW(None).ok().map(Into::into);
                    let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    let hooked = keys.is_ok() && mouse.is_ok();
                    let _ = tx.send(hooked.then(|| GetCurrentThreadId()));
                    // 0 is WM_QUIT, -1 an error.
                    while hooked && GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
                    for hook in [keys, mouse].into_iter().flatten() {
                        let _ = UnhookWindowsHookEx(hook);
                    }
                }
            })
            .ok()?;
        let Ok(Some(thread)) = rx.recv() else {
            let _ = handle.join();
            return None;
        };
        Some(Hooks {
            thread,
            handle: Some(handle),
        })
    }

    impl Drop for Hooks {
        fn drop(&mut self) {
            // SAFETY: posts to the hooks' thread, which has a queue by now.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn own(extra: usize) -> bool {
        extra == enigo::EVENT_MARKER as usize
    }

    unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: with HC_ACTION, `lparam` points at the event's KBDLLHOOKSTRUCT.
            let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let input = match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => Input::Press,
                _ => Input::Release,
            };
            saw(input, own(event.dwExtraInfo));
        }
        // SAFETY: passes the event on unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: with HC_ACTION, `lparam` points at the event's MSLLHOOKSTRUCT.
            let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            let input = match wparam.0 as u32 {
                WM_MOUSEMOVE => Input::Move {
                    x: event.pt.x.into(),
                    y: event.pt.y.into(),
                },
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Input::Wheel,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Input::Button,
                _ => Input::Release,
            };
            saw(input, own(event.dwExtraInfo));
        }
        // SAFETY: passes the event on unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    //! An event tap on a thread of its own, which runs the run loop the tap needs. The tap is an
    //! active one that passes every event on untouched: macOS grants that with the Accessibility
    //! permission ssoxy already needs to type, where a listen-only tap would also need Input
    //! Monitoring.
    use super::{Input, saw};
    use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
        CGEventTapPlacement, CGEventTapProxy, CGEventType,
    };
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::JoinHandle;

    pub struct Hooks {
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    thread_local! {
        /// The tap, for the callback to turn back on if macOS turned it off.
        static TAP: RefCell<Option<CFRetained<CFMachPort>>> = const { RefCell::new(None) };
    }

    const WATCHED: [CGEventType; 10] = [
        CGEventType::KeyDown,
        CGEventType::FlagsChanged,
        CGEventType::LeftMouseDown,
        CGEventType::RightMouseDown,
        CGEventType::OtherMouseDown,
        CGEventType::ScrollWheel,
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
    ];

    pub fn start() -> Option<Hooks> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("ssoxy-watch".into())
            .spawn(move || {
                let mask = WATCHED.iter().fold(0, |mask, kind| mask | 1 << kind.0);
                // SAFETY: the callback below matches CGEventTapCallBack and keeps no pointer.
                let tap = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::SessionEventTap,
                        CGEventTapPlacement::HeadInsertEventTap,
                        CGEventTapOptions::Default,
                        mask,
                        Some(callback),
                        std::ptr::null_mut(),
                    )
                };
                let Some(tap) = tap else {
                    let _ = tx.send(false);
                    return;
                };
                let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0);
                // SAFETY: a constant CoreFoundation exports.
                let mode = unsafe { kCFRunLoopDefaultMode };
                let (Some(source), Some(run_loop)) = (source, CFRunLoop::current()) else {
                    tap.invalidate();
                    let _ = tx.send(false);
                    return;
                };
                run_loop.add_source(Some(&source), mode);
                TAP.set(Some(tap.clone()));
                let _ = tx.send(true);
                // In short turns, so the drop's stop is seen within a tenth of a second.
                while !stopping.load(Ordering::Relaxed) {
                    CFRunLoop::run_in_mode(mode, 0.1, false);
                }
                CGEvent::tap_enable(&tap, false);
                tap.invalidate();
            })
            .ok()?;
        if rx.recv() != Ok(true) {
            let _ = handle.join();
            return None;
        }
        Some(Hooks {
            stop,
            handle: Some(handle),
        })
    }

    impl Drop for Hooks {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    unsafe extern "C-unwind" fn callback(
        _: CGEventTapProxy,
        kind: CGEventType,
        event: NonNull<CGEvent>,
        _: *mut c_void,
    ) -> *mut CGEvent {
        if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput
        {
            TAP.with_borrow(|tap| {
                if let Some(tap) = tap {
                    CGEvent::tap_enable(tap, true);
                }
            });
            return event.as_ptr();
        }
        // SAFETY: macOS passes a live event for the length of the call.
        let e = Some(unsafe { event.as_ref() });
        let own = CGEvent::integer_value_field(e, CGEventField::EventSourceUserData)
            == enigo::EVENT_MARKER as i64;
        let modifiers = CGEventFlags::MaskShift
            | CGEventFlags::MaskControl
            | CGEventFlags::MaskAlternate
            | CGEventFlags::MaskCommand;
        let input = match kind {
            CGEventType::KeyDown => Input::Press,
            // A modifier went down, not up: one held from before the watch may be let go.
            CGEventType::FlagsChanged if CGEvent::flags(e).intersects(modifiers) => Input::Press,
            CGEventType::FlagsChanged => Input::Release,
            CGEventType::ScrollWheel => Input::Wheel,
            CGEventType::LeftMouseDown
            | CGEventType::RightMouseDown
            | CGEventType::OtherMouseDown => Input::Button,
            _ => {
                let at = CGEvent::location(e);
                Input::Move { x: at.x, y: at.y }
            }
        };
        saw(input, own);
        event.as_ptr()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub struct Hooks;

    pub fn start() -> Option<Hooks> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_keys_and_let_go_keys_do_not_count() {
        let mut judge = Judge::default();
        assert!(!judge.users(Input::Press, true));
        assert!(!judge.users(Input::Release, false));
        assert!(judge.users(Input::Press, false));
        assert!(judge.users(Input::Button, false));
        assert!(judge.users(Input::Wheel, false));
    }

    #[test]
    fn a_move_counts_once_past_the_slack() {
        let mut judge = Judge::default();
        let at = |x, y| Input::Move { x, y };
        assert!(!judge.users(at(100.0, 100.0), false));
        assert!(!judge.users(at(100.0 + SLACK, 100.0 - SLACK), false));
        assert!(!judge.users(at(500.0, 500.0), true), "ssoxy's own");
        assert!(judge.users(at(100.0, 101.0 + SLACK), false));
    }

    #[test]
    fn check_passes_outside_a_takeover_and_before_the_user_moves() {
        TOUCHED.store(true, Ordering::Relaxed);
        let watch = watch();
        assert!(
            !TOUCHED.load(Ordering::Relaxed),
            "each takeover starts afresh"
        );
        drop(watch);
        TOUCHED.store(true, Ordering::Relaxed);
        assert!(check().is_ok(), "no takeover, no watch");
        TOUCHED.store(false, Ordering::Relaxed);
    }
}
