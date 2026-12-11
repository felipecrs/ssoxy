//! What a Linux desktop says about dark and light and about animations (ADR 0057), asked off the
//! overlay's main loop: the settings portal first, which every current desktop (GNOME, KDE, XFCE,
//! COSMIC) answers for `org.freedesktop.appearance` `color-scheme`; then GNOME's own settings; then
//! light and full motion. The questions are two small programs (`gdbus` or `busctl`, then
//! `gsettings`), each given a second and a half to answer, on a thread of its own, so a desktop that
//! hangs on them costs the overlay nothing but the answer. They are read-only, take fixed arguments,
//! and are found in `/usr/bin` or `/bin` only, never through `PATH` (so a directory a program of the
//! user's put first cannot stand in for them); a system that keeps them elsewhere (NixOS) gets the
//! default.
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

/// What the desktop prefers: `dark` and `reduce_motion`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub dark: bool,
    pub reduce_motion: bool,
}

const ANSWER_WITHIN: Duration = Duration::from_millis(1500);
const REFRESH: Duration = Duration::from_secs(60);

type Latest = Arc<(Mutex<Option<Prefs>>, Condvar)>;

/// The latest answer, kept fresh by a thread.
pub struct Settings(Latest);

impl Settings {
    /// Starts asking. The first answer is waited for a moment, so the first card is drawn in the
    /// right colors; without it the card is light until it comes.
    pub fn start() -> Self {
        let latest: Latest = Arc::default();
        let shared = latest.clone();
        std::thread::spawn(move || {
            loop {
                let prefs = ask();
                *shared.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(prefs);
                shared.1.notify_all();
                std::thread::sleep(REFRESH);
            }
        });
        {
            let (lock, cv) = &*latest;
            let held = lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = cv.wait_timeout_while(held, Duration::from_millis(400), |p| p.is_none());
        }
        Self(latest)
    }

    pub fn get(&self) -> Prefs {
        (*self.0.0.lock().unwrap_or_else(|e| e.into_inner())).unwrap_or(Prefs {
            dark: false,
            reduce_motion: false,
        })
    }
}

fn ask() -> Prefs {
    let dark = portal_color_scheme()
        .or_else(|| gsettings("color-scheme").and_then(|s| parse_gsettings_scheme(&s)))
        .unwrap_or(false);
    let animations = portal_bool("org.gnome.desktop.interface", "enable-animations")
        .or_else(|| gsettings("enable-animations").and_then(|s| parse_bool(&s)));
    Prefs {
        dark,
        reduce_motion: animations == Some(false),
    }
}

fn portal_color_scheme() -> Option<bool> {
    parse_scheme(&portal("org.freedesktop.appearance", "color-scheme")?)
}

fn portal_bool(namespace: &str, key: &str) -> Option<bool> {
    parse_bool(&portal(namespace, key)?)
}

/// `org.freedesktop.portal.Settings.Read`, through whichever of the two D-Bus tools is installed.
fn portal(namespace: &str, key: &str) -> Option<String> {
    run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.Read",
            namespace,
            key,
        ],
    )
    .or_else(|| {
        run(
            "busctl",
            &[
                "--user",
                "call",
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "Read",
                "ss",
                namespace,
                key,
            ],
        )
    })
}

fn gsettings(key: &str) -> Option<String> {
    run("gsettings", &["get", "org.gnome.desktop.interface", key])
}

/// Where the system keeps its programs: the only places [`run`] looks.
const SYSTEM_DIRS: [&str; 2] = ["/usr/bin", "/bin"];

fn system_program(name: &str) -> Option<PathBuf> {
    SYSTEM_DIRS
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
}

/// The program's output, or `None` if it is not installed, fails or takes longer than
/// [`ANSWER_WITHIN`].
fn run(program: &str, args: &[&str]) -> Option<String> {
    run_at(&system_program(program)?, args)
}

fn run_at(program: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + ANSWER_WITHIN;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then(|| out.trim().to_owned());
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The portal's `color-scheme`: 1 prefers dark, 2 prefers light, 0 has no preference (which is
/// `None`, so the next source is asked). `gdbus` prints `(<<uint32 1>>,)` and `busctl` `v v u 1`.
pub fn parse_scheme(out: &str) -> Option<bool> {
    let n: u32 = out
        .rsplit(|c: char| !c.is_ascii_digit())
        .find(|t| !t.is_empty())?
        .parse()
        .ok()?;
    match n {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// A boolean in either tool's text: `(<<true>>,)` or `v v b true`.
pub fn parse_bool(out: &str) -> Option<bool> {
    let word = out
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .find(|t| !t.is_empty())?;
    match word {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `gsettings get ... color-scheme`: `'prefer-dark'`, `'prefer-light'` or `'default'`.
pub fn parse_gsettings_scheme(out: &str) -> Option<bool> {
    if out.contains("dark") {
        Some(true)
    } else if out.contains("light") || out.contains("default") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_tools_print_is_read_for_the_color_scheme() {
        assert_eq!(parse_scheme("(<<uint32 1>>,)"), Some(true));
        assert_eq!(parse_scheme("v v u 2"), Some(false));
        assert_eq!(parse_scheme("(<<uint32 0>>,)"), None);
        assert_eq!(parse_scheme("nonsense"), None);
        assert_eq!(parse_gsettings_scheme("'prefer-dark'"), Some(true));
        assert_eq!(parse_gsettings_scheme("'default'"), Some(false));
    }

    #[test]
    fn what_the_tools_print_is_read_for_a_boolean() {
        assert_eq!(parse_bool("(<<true>>,)"), Some(true));
        assert_eq!(parse_bool("v v b false"), Some(false));
        assert_eq!(parse_bool("(<<uint32 1>>,)"), None);
    }

    #[test]
    fn programs_come_from_the_system_directories_and_not_the_path() {
        let sh = system_program("sh").expect("sh is a system program");
        assert!(SYSTEM_DIRS.iter().any(|d| sh.starts_with(d)));
        assert_eq!(system_program("ssoxy-no-such-program"), None);
    }

    #[test]
    fn a_program_that_hangs_is_given_up_on() {
        let started = Instant::now();
        // Not there at all, and a program that sleeps.
        assert_eq!(run("ssoxy-no-such-program", &[]), None);
        let sleep = system_program("sleep").expect("sleep is a system program");
        assert_eq!(run_at(&sleep, &["30"]), None);
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
