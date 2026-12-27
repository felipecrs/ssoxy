//! Ask the user in a native dialog: before a screen method takes the keyboard and mouse, and to
//! guide a sign-in. Notifications ([`crate::notify`]) only tell; a dialog waits for an answer.
//!
//! Each OS asks its own way, with no extra crate:
//!
//! - Windows: `TaskDialogIndirect`, from the Common Controls 6 that every Windows since Vista ships.
//!   A binary without a manifest gets Common Controls 5, which lacks it, so ssoxy activates the
//!   manifest Windows keeps in `shell32.dll` around the call.
//! - macOS: AppleScript's `display alert`, run through `osascript`. AppKit's `NSAlert` must run on
//!   the main thread, which ssoxy's async runtime holds.
//! - Linux and the BSDs: `zenity`, else `kdialog`. The desktop portals have no question dialog.
//!
//! See docs/adr/0011-dialogs.md.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Whether ssoxy asks in dialogs.
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Ask {
    /// On, except when the `CI` environment variable is set or no desktop can show a dialog.
    Auto,
    // The same spellings `--notify` takes.
    #[value(aliases = ["on", "true", "1"])]
    Always,
    #[value(aliases = ["off", "false", "0"])]
    Never,
}

static ON: AtomicBool = AtomicBool::new(false);
static WARNED: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Turn dialogs on or off for this process. Core's run entry points call it, next to
/// [`crate::notify::init`].
pub fn init(mode: Ask) {
    ON.store(
        enabled(mode, std::env::var_os("CI").is_some()),
        Ordering::Relaxed,
    );
}

/// Closes the dialogs still open, within a fifth of a second, and shows no more, once dropped. ssoxy
/// is done when its command exits, and its async runtime would otherwise wait for an open dialog's
/// answer before letting it exit: up to ten minutes for the sign-in.
#[must_use]
pub struct CloseOnDrop;

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        close();
    }
}

/// Closes the dialogs still open, within a fifth of a second, and shows no more: ssoxy is
/// stopping, and their answers no longer matter.
pub fn close() {
    CLOSING.store(true, Ordering::Relaxed);
}

/// Whether ssoxy is stopping, so dialogs close and waits for the user end ([`CloseOnDrop`]).
pub(crate) fn closing() -> bool {
    !cfg!(test) && CLOSING.load(Ordering::Relaxed)
}

fn enabled(mode: Ask, ci: bool) -> bool {
    match mode {
        Ask::Always => true,
        Ask::Never => false,
        Ask::Auto => !ci,
    }
}

/// Whether dialogs are on for this process: `--ask` and `CI` allow them, and its entry point called
/// [`init`]. [`available`] also needs a desktop that can show one. For what only needs the user to
/// have said yes to being asked, such as the extension's popup (ADR 0061).
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether dialogs are on and this desktop can show one. When it is false, ssoxy does what it did
/// before it asked: a notification, and a screen method takes the screen after its heads-up.
pub fn available() -> bool {
    #[cfg(test)]
    return tests::fake_available();
    #[cfg(not(test))]
    {
        static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        ON.load(Ordering::Relaxed) && *CAN.get_or_init(desktop_can_show)
    }
}

/// Whether somebody can be told what ssoxy says: a terminal's stderr, a dialog, or a desktop
/// notification (`--ask never`, `--notify never` and `CI` turn the last two off). What a call that
/// needs the user waits on (a bot check, the Allow of ADR 0049); else it stops at once.
pub fn attended() -> bool {
    use std::io::IsTerminal as _;
    std::io::stderr().is_terminal() || available() || crate::notify::is_on()
}

/// A question with two answers. `yes` is the button that goes ahead.
pub struct Question<'a> {
    /// The question or instruction, one short line.
    pub heading: &'a str,
    pub text: &'a str,
    pub yes: &'a str,
    pub no: &'a str,
    /// Whether Enter means `yes`. Never when `yes` takes the screen: a dialog that appears while the
    /// user types must not be answered by a stray Enter.
    pub yes_by_default: bool,
    /// A warning rather than an information icon.
    pub warning: bool,
    /// How long it waits for an answer before it closes itself.
    pub wait: Duration,
    /// Closes it, as unanswered, once this returns true: the answer no longer matters.
    pub done: fn() -> bool,
}

/// What the user answered.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// The `no` button, or the dialog was closed.
    No,
    /// Nobody answered within the question's `wait`.
    Unanswered,
}

/// Shows `q` and waits for the answer. `None` when dialogs are off or none could show, so the
/// caller falls back to what ssoxy did before it asked. Blocking.
pub fn question(q: &Question) -> Option<Answer> {
    if !available() {
        return None;
    }
    if closing() {
        return Some(Answer::Unanswered);
    }
    let answer = show(q);
    if answer.is_none() && !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("ssoxy: could not show a dialog; telling you in notifications instead");
    }
    answer
}

/// Put the question on the desktop. Tests get a fake instead, so no test ever shows one.
#[cfg(not(test))]
fn show(q: &Question) -> Option<Answer> {
    show_on_desktop(q)
}

#[cfg(test)]
use tests::fake_show as show;

/// Escapes the text Pango (zenity) and Qt (kdialog) would read as markup.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(windows)]
#[cfg_attr(test, expect(dead_code))]
fn desktop_can_show() -> bool {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    // Session 0 is where services run: no one sees a window there, so a dialog would wait forever.
    let mut session = 0;
    // SAFETY: `session` outlives the call that writes it.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }.is_ok() && session != 0
}

#[cfg(windows)]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(q: &Question) -> Option<Answer> {
    use windows::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
    use windows::Win32::System::ApplicationInstallationAndServicing::{
        ACTCTXW, ActivateActCtx, CreateActCtxW, DeactivateActCtx, ReleaseActCtx,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::WindowsProgramming::{
        ACTCTX_FLAG_ASSEMBLY_DIRECTORY_VALID, ACTCTX_FLAG_RESOURCE_NAME_VALID,
    };
    use windows::Win32::UI::Controls::{
        TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TD_INFORMATION_ICON,
        TD_WARNING_ICON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDM_CLICK_BUTTON,
        TDN_CREATED, TDN_TIMER,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetWindowPos,
    };
    use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, s, w};

    const YES: i32 = 100;
    const NO: i32 = 101;
    type TaskDialogIndirect = unsafe extern "system" fn(
        *const TASKDIALOGCONFIG,
        *mut i32,
        *mut i32,
        *mut BOOL,
    ) -> HRESULT;

    struct Waiting {
        ms: usize,
        done: fn() -> bool,
        gave_up: bool,
    }

    unsafe extern "system" fn callback(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        _: LPARAM,
        data: isize,
    ) -> HRESULT {
        let msg = TASKDIALOG_NOTIFICATIONS(msg as i32);
        // SAFETY: `data` is the `Waiting` below, which outlives the dialog.
        let waiting = unsafe { &mut *(data as *mut Waiting) };
        if msg == TDN_CREATED {
            // Above other windows, so it is seen, but not focused: Windows keeps a background
            // process from taking the focus, which also keeps keys typed elsewhere out of it.
            // SAFETY: `hwnd` is the live dialog.
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
        } else if msg == TDN_TIMER
            && (wparam.0 >= waiting.ms || closing() || (waiting.done)())
            && !waiting.gave_up
        {
            // TDN_TIMER comes about every 200 ms with the time since the dialog opened.
            waiting.gave_up = true;
            // SAFETY: as above.
            unsafe {
                SendMessageW(
                    hwnd,
                    TDM_CLICK_BUTTON.0 as u32,
                    Some(WPARAM(NO as usize)),
                    None,
                )
            };
        }
        S_OK
    }

    // shell32.dll's manifest resource 124 asks for Common Controls 6, so comctl32.dll loaded under
    // it is version 6, which has TaskDialogIndirect (fafalone/cTaskDialog64#9 does the same).
    let mut dir = [0u16; 261];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if len == 0 || len >= dir.len() {
        return None;
    }
    // The full path, so the manifest never comes from a shell32.dll found elsewhere.
    let shell32: Vec<u16> = dir[..len]
        .iter()
        .copied()
        .chain("\\shell32.dll\0".encode_utf16())
        .collect();
    let context = ACTCTXW {
        cbSize: size_of::<ACTCTXW>() as u32,
        dwFlags: ACTCTX_FLAG_RESOURCE_NAME_VALID | ACTCTX_FLAG_ASSEMBLY_DIRECTORY_VALID,
        lpSource: PCWSTR(shell32.as_ptr()),
        lpAssemblyDirectory: PCWSTR(dir.as_ptr()),
        lpResourceName: PCWSTR(124 as _),
        ..Default::default()
    };
    // SAFETY: `context` and the strings it points to outlive the call.
    let activation = unsafe { CreateActCtxW(&context) }.ok()?;
    let mut cookie = 0;
    // SAFETY: `activation` is the live context created above, released below.
    if unsafe { ActivateActCtx(Some(activation), &mut cookie) }.is_err() {
        unsafe { ReleaseActCtx(activation) };
        return None;
    }
    let answer = (|| {
        // SAFETY: loading a system DLL by name; it stays loaded for the process.
        let comctl = unsafe { LoadLibraryW(w!("comctl32.dll")) }.ok()?;
        // SAFETY: the export has the signature declared above (CommCtrl.h).
        let dialog: TaskDialogIndirect =
            unsafe { std::mem::transmute(GetProcAddress(comctl, s!("TaskDialogIndirect"))?) };
        let title = crate::notify::program();
        let strings = [title.as_str(), q.heading, q.text, q.yes, q.no].map(HSTRING::from);
        let [title, heading, text, yes, no] = &strings;
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: YES,
                pszButtonText: PCWSTR(yes.as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: NO,
                pszButtonText: PCWSTR(no.as_ptr()),
            },
        ];
        let mut waiting = Waiting {
            ms: q.wait.as_millis() as usize,
            done: q.done,
            gave_up: false,
        };
        let mut config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER,
            pszWindowTitle: PCWSTR(title.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: if q.yes_by_default { YES } else { NO },
            pfCallback: Some(callback),
            lpCallbackData: &raw mut waiting as isize,
            ..Default::default()
        };
        config.Anonymous1.pszMainIcon = if q.warning {
            TD_WARNING_ICON
        } else {
            TD_INFORMATION_ICON
        };
        // Sharp on a scaled display: a binary without a manifest is otherwise stretched as a bitmap.
        // SAFETY: plain calls; the old context is restored below.
        let dpi =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let mut pressed = 0;
        // SAFETY: `config` and everything it points to (strings, buttons, `waiting`) outlive the
        // modal call.
        let shown = unsafe {
            dialog(
                &config,
                &mut pressed,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        unsafe { SetThreadDpiAwarenessContext(dpi) };
        shown.ok().ok()?;
        Some(match pressed {
            _ if waiting.gave_up => Answer::Unanswered,
            YES => Answer::Yes,
            _ => Answer::No,
        })
    })();
    // SAFETY: the activation above, undone in reverse order.
    unsafe {
        let _ = DeactivateActCtx(0, cookie);
        ReleaseActCtx(activation);
    }
    answer
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, expect(dead_code))]
fn desktop_can_show() -> bool {
    // osascript fails at once when no one is logged in to the screen, and ssoxy falls back then.
    true
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(q: &Question) -> Option<Answer> {
    use std::process::{Command, Stdio};
    // The text goes in as arguments, never into the script, so no message can break out of it.
    // `activate` brings osascript, which shows the alert, in front of the other apps.
    let kind = if q.warning {
        "warning"
    } else {
        "informational"
    };
    let default = if q.yes_by_default { q.yes } else { q.no };
    let script = format!(
        "on run argv\nactivate\ndisplay alert (item 1 of argv) message (item 2 of argv) as {kind} \
         buttons {{item 4 of argv, item 3 of argv}} default button (item 5 of argv) giving up \
         after (item 6 of argv as integer)\nend run"
    );
    let secs = q.wait.as_secs().max(1).to_string();
    let mut child = Command::new("/usr/bin/osascript")
        .args([
            "-e", &script, q.heading, q.text, q.yes, q.no, default, &secs,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Polled rather than waited on, so the alert goes when ssoxy stops; it gives up by itself.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !closing() && !(q.done)() => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Some(Answer::Unanswered);
            }
        }
    };
    if !status.success() {
        let mut err = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take()?, &mut err).ok()?;
        return alert_failed(&err);
    }
    // A line that fits the pipe's buffer.
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    Some(alert_answer(&out, q.yes))
}

/// The answer in what `display alert` printed: `button returned:<label>, gave up:<bool>`. Anything
/// but the `yes` label is no, so a closed or odd alert never goes ahead.
#[cfg(any(test, target_os = "macos"))]
fn alert_answer(out: &str, yes: &str) -> Answer {
    if out.trim_end().ends_with("gave up:true") {
        Answer::Unanswered
    } else if out.starts_with(&format!("button returned:{yes}, gave up:")) {
        Answer::Yes
    } else {
        Answer::No
    }
}

/// What a failed `osascript` printed on stderr. "User canceled. (-128)" is the user's No: Apple
/// documents `display alert` as having no cancel button unless the script names one, but a Cancel
/// press that raises it anyway must not turn into a notification. Any other failure is an alert
/// that could not show.
#[cfg(any(test, target_os = "macos"))]
fn alert_failed(stderr: &str) -> Option<Answer> {
    stderr.contains("(-128)").then_some(Answer::No)
}

/// What zenity's or kdialog's exit means. 0 is the first button, 1 the second or (zenity) a closed
/// window, 2 a closed kdialog; `swapped` is a kdialog whose labels swapped (see `show_on_desktop`).
/// `None`, a tool that could not show the question, lets the next tool ask, or ssoxy notify: an
/// exit code beyond those, a signal (kdialog aborts with no display), or zenity's exit 1 when GTK
/// cannot open the display, which its `stderr` names (`Failed to open display` in GTK 4,
/// `cannot open display` in GTK 3).
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn tool_answer(code: Option<i32>, swapped: bool, stderr: &str) -> Option<Answer> {
    match (code, swapped) {
        (Some(1), false) if stderr.contains("open display") => None,
        (Some(0), false) | (Some(1), true) => Some(Answer::Yes),
        (Some(0..=2), _) => Some(Answer::No),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg_attr(test, expect(dead_code))]
fn desktop_can_show() -> bool {
    let display = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
    display && ["zenity", "kdialog"].iter().any(|p| on_path(p).is_some())
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg_attr(test, expect(dead_code))]
fn on_path(program: &str) -> Option<std::path::PathBuf> {
    // Never one in the current directory: it would answer for the user.
    crate::shim::find_program(program, &std::env::var_os("PATH")?)
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(q: &Question) -> Option<Answer> {
    use std::process::{Command, Stdio};
    use std::time::Instant;
    // Bold heading over the text, the way GNOME and KDE lay out their own questions.
    let markup = format!(
        "<b>{}</b>\n\n{}",
        escape_markup(q.heading),
        escape_markup(q.text)
    );
    let title = crate::notify::program();
    let zenity = || {
        let mut c = Command::new(on_path("zenity")?);
        // No icon option: zenity 4 renamed zenity 3's `--icon-name`, and either one refuses the
        // other's.
        c.args(["--question", "--title", &title, "--text", &markup])
            .args(["--ok-label", q.yes, "--cancel-label", q.no]);
        if !q.yes_by_default {
            c.arg("--default-cancel");
        }
        Some((c, false))
    };
    // kdialog has no option for the default button and always makes its yes button the default
    // (Enter answered yes in kdialog 23.08), so when no should be the default, the no label goes
    // on that button and the answers swap.
    let swap = !q.yes_by_default;
    let kdialog = || {
        let (first, second) = if swap { (q.no, q.yes) } else { (q.yes, q.no) };
        let mut c = Command::new(on_path("kdialog")?);
        c.args(["--title", &title])
            .args(["--yes-label", first, "--no-label", second])
            .arg(if q.warning {
                "--warningyesno"
            } else {
                "--yesno"
            })
            .arg(markup.replace('\n', "<br>"));
        Some((c, swap))
    };
    // Each desktop's own first, as the user knows it.
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
    let order: [&dyn Fn() -> Option<(Command, bool)>; 2] = match kde {
        true => [&kdialog, &zenity],
        false => [&zenity, &kdialog],
    };
    for make in order {
        let Some((mut command, swapped)) = make() else {
            continue;
        };
        // stderr says why a tool could not show the question; a few warnings fit the pipe.
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: prctl(2) is async-signal-safe and allocates nothing. The dialog goes when the
        // thread that started it does, which waits for it below, or when ssoxy dies.
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let Ok(mut child) = command.spawn() else {
            continue;
        };
        let deadline = Instant::now() + q.wait;
        let answer = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let mut stderr = String::new();
                    if let Some(mut pipe) = child.stderr.take() {
                        let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
                    }
                    break tool_answer(status.code(), swapped, &stderr);
                }
                Ok(None) if Instant::now() < deadline && !closing() && !(q.done)() => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Some(Answer::Unanswered);
                }
            }
        };
        if answer.is_some() {
            return answer;
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use clap::ValueEnum;
    use std::cell::RefCell;

    // Per test thread, so a test that answers dialogs never answers another test's.
    thread_local! {
        static ANSWERS: RefCell<Option<Vec<Answer>>> = const { RefCell::new(None) };
        static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) fn fake_available() -> bool {
        ANSWERS.with(|a| a.borrow().is_some())
    }

    pub(crate) fn fake_show(q: &Question) -> Option<Answer> {
        ASKED.with(|a| a.borrow_mut().push(format!("{}: {}", q.heading, q.text)));
        if (q.done)() {
            return Some(Answer::Unanswered);
        }
        ANSWERS.with(|a| {
            let mut a = a.borrow_mut();
            let a = a.as_mut()?;
            (!a.is_empty()).then(|| a.remove(0))
        })
    }

    /// Turns dialogs on for this thread, answered with `answers` in order; once they run out, no
    /// dialog can show.
    pub(crate) fn answering(answers: &[Answer]) {
        ANSWERS.set(Some(answers.to_vec()));
        ASKED.take();
    }

    /// The questions this thread was asked, as `heading: text`.
    pub(crate) fn asked() -> Vec<String> {
        ASKED.with(|a| a.borrow().clone())
    }

    #[test]
    fn auto_asks_except_on_ci() {
        assert!(enabled(Ask::Auto, false));
        assert!(!enabled(Ask::Auto, true));
        assert!(enabled(Ask::Always, true));
        assert!(!enabled(Ask::Never, false));
    }

    #[test]
    fn takes_the_spellings_notify_takes() {
        for on in ["always", "on", "true", "1"] {
            assert_eq!(Ask::from_str(on, true), Ok(Ask::Always), "{on}");
        }
        for off in ["never", "off", "false", "0"] {
            assert_eq!(Ask::from_str(off, true), Ok(Ask::Never), "{off}");
        }
    }

    #[test]
    fn markup_in_a_linux_dialog_is_escaped() {
        assert_eq!(escape_markup("a <b> & c"), "a &lt;b&gt; &amp; c");
    }

    #[test]
    fn only_the_yes_button_goes_ahead_in_a_linux_dialog() {
        use Answer::*;
        // zenity: 0 the yes button, 1 the no button or a closed window.
        assert_eq!(tool_answer(Some(0), false, ""), Some(Yes));
        let gtk_noise = "(zenity:51): Gtk-WARNING **: Unable to acquire session bus";
        assert_eq!(tool_answer(Some(1), false, gtk_noise), Some(No));
        // kdialog with the labels swapped: its yes button (0) shows the no label.
        assert_eq!(tool_answer(Some(0), true, ""), Some(No));
        assert_eq!(tool_answer(Some(1), true, ""), Some(Yes));
        assert_eq!(tool_answer(Some(2), true, ""), Some(No));
        assert_eq!(tool_answer(Some(2), false, ""), Some(No));
        // Could not ask: the next tool, or a notification.
        for gtk in [
            "(zenity:14): Gtk-WARNING **: 22:06:35.207: Failed to open display",
            "(zenity:9): Gtk-WARNING **: cannot open display: :99",
        ] {
            assert_eq!(tool_answer(Some(1), false, gtk), None, "{gtk}");
        }
        assert_eq!(tool_answer(None, true, ""), None, "kdialog aborted");
        assert_eq!(
            tool_answer(Some(255), false, ""),
            None,
            "an option zenity 3 lacks"
        );
    }

    #[test]
    fn only_the_yes_button_goes_ahead_in_a_macos_alert() {
        let alert = |out: &str| alert_answer(out, "Use the screen");
        let pressed = |label: &str| format!("button returned:{label}, gave up:false\n");
        assert_eq!(alert(&pressed("Use the screen")), Answer::Yes);
        assert_eq!(alert(&pressed("Not now")), Answer::No);
        assert_eq!(alert(&pressed("Use the screen too")), Answer::No);
        assert_eq!(
            alert("button returned:, gave up:true\n"),
            Answer::Unanswered
        );
        assert_eq!(alert(""), Answer::No);
        let canceled = "0:180: execution error: User canceled. (-128)\n";
        assert_eq!(alert_failed(canceled), Some(Answer::No));
        assert_eq!(
            alert_failed("execution error: No user interaction allowed. (-1713)"),
            None
        );
    }
}
