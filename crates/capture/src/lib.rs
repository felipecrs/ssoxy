//! ssoxy, visible-capture method (experimental): copy the session's `Cookie` header once through
//! your browser's own DevTools, driven on screen where you can watch it, then replay it through
//! core's cookie-replay proxy. See docs/adr/0007-visible-cookie-capture.md.
//!
//! The cookie DB method reads the browser's store behind the user's back; this one gets the same
//! cookies from the browser's own UI. It opens the capture URL in a browser window, opens DevTools
//! on the Network panel, reloads, and reads the page's request as DevTools shows it: on Windows and
//! macOS through "Copy as cURL" and the clipboard, on Linux from the Headers pane over
//! AT-SPI. DevTools shows the headers the browser actually sent, so the `Cookie` header includes
//! `HttpOnly` cookies, which page script can never see. The request is checked to be for the
//! capture URL's site, and its cookies handed to core, which replays them for every method, headers
//! and body.
//!
//! It captures what the browser sends to the page the capture URL leads to, nothing more: cookies
//! scoped to another path are missed, which is why the capture URL can be set. Windows, macOS and
//! Linux (Wayland).
pub mod capture;
pub mod curl;

pub use capture::CaptureOptions;

use anyhow::Result;
use capture::Captured;
use ssoxy_core::cookie::{CookieSource, Found, NoCookies};
use ssoxy_core::expiry::login::SignIn;
use ssoxy_core::takeover::{self, Interrupted};
use ssoxy_core::{ask, notify};
use ssoxy_ui::screen::hands;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use url::Url;

/// The visible capture as a core [`CookieSource`]: each load drives the browser once.
pub struct CaptureSource {
    opts: CaptureOptions,
    /// Where the screen lock is: the folder named, or `state` in ssoxy's data folder.
    state_dir: Option<PathBuf>,
    /// Whether a capture has run: the first one is ssoxy starting, when it reads at start.
    captured: AtomicBool,
}

impl CaptureSource {
    pub fn new(opts: CaptureOptions, state_dir: Option<PathBuf>) -> Self {
        Self {
            opts,
            state_dir,
            captured: AtomicBool::new(false),
        }
    }
}

impl CookieSource for CaptureSource {
    /// A request's header holds names and values and no flags.
    fn reports_flags(&self) -> bool {
        false
    }

    fn load(&self, target: &Url) -> Result<Found> {
        let first = !self.captured.swap(true, Ordering::Relaxed) && self.read_at_start();
        let site = self.opts.capture_url.origin().ascii_serialization();
        let name = self.opts.browser.name();
        // One ssoxy process on the screen at a time, and only once the user agreed. A Not now
        // reaches core as `Declined`: the request that needed a session fails, and the next one
        // asks again a minute on.
        let _screen = takeover::lock(self.state_dir.as_deref())?;
        let what = format!("copy your {site} session");
        takeover::consent(
            &what,
            &format!(
                "To copy your {site} session, ssoxy will open a {name} window with \
                 DevTools and copy the request DevTools shows, for about {CAPTURE_SECS} seconds. \
                 Don't type or click until it says it's done."
            ),
            &format!(
                "about to type into {name} for a few seconds to copy your {site} session; leave \
                 the keyboard and mouse alone until ssoxy says it is done"
            ),
        )?;
        // Until the user lets the capture finish: Try again counts as their consent.
        let found = loop {
            let watch = hands::watch();
            let found = self.copy(target);
            drop(watch);
            match &found {
                Err(e) if e.is::<Interrupted>() => {
                    ssoxy_core::eprintln!("ssoxy: could not copy the {site} session: {e:#}");
                }
                _ => break found,
            }
            takeover::try_again(
                &what,
                &format!(
                    "ssoxy stopped typing into {name} as soon as you used the keyboard or \
                     mouse, so its keys would not land in what you were doing. Try again to copy \
                     your {site} session, about {CAPTURE_SECS} seconds, and don't type or click \
                     until it says it's done."
                ),
            )?;
        };
        match &found {
            // At start core prints the same names on stderr ("sending N cookie(s)"), so only the
            // desktop gets this one.
            Ok(found) if first => notify::desktop("is done", &copied(found, &site, name)),
            Ok(found) => notify::tell("is done", &copied(found, &site, name)),
            // Core reports a failure: the first one stops ssoxy, and a later one is a failed
            // refresh, which it prints and, unless the session is just logged out, notifies.
            Err(_) => {}
        }
        found
    }

    fn open_login(&self, login_url: &Url) {
        capture::open_login(&self.opts, login_url);
    }

    /// Continue captures right away, so it counts as the user's consent, and the dialog says so.
    fn sign_in(&self) -> SignIn {
        SignIn {
            browser: self.opts.browser.name().to_owned(),
            after: Some(format!(
                "ssoxy then uses your screen for about {CAPTURE_SECS} seconds to copy the \
                 session: don't type or click until it says it's done."
            )),
            takes_screen: true,
            ..SignIn::default()
        }
    }

    /// Every read takes the keyboard, so with no session at start ssoxy stops (ADR 0007) rather
    /// than run a command whose requests would capture again. Only without dialogs does it read at
    /// start.
    fn start_logged_out(&self) -> bool {
        false
    }

    /// With dialogs on, the first request asks for the screen, not ssoxy's start: the question
    /// waits for the lock and the answer longer than an MCP host waits for a server to start.
    fn read_at_start(&self) -> bool {
        !ask::available()
    }

    /// A capture takes the keyboard for a few seconds: a logged-out session must not take it back
    /// every few seconds while the user types their password into the login page ssoxy opened.
    fn reread_after(&self) -> Duration {
        Duration::from_secs(60)
    }
}

/// About how long a capture holds the screen, which the questions quote: ADR 0007 measured 4 to 7
/// seconds.
const CAPTURE_SECS: u64 = 10;

/// The done report: the takeaway first, since a notification cuts long text, then the cookie names,
/// never their values.
fn copied(found: &Found, site: &str, browser: &str) -> String {
    let names: Vec<_> = found.cookies.iter().map(|c| c.name.as_str()).collect();
    format!(
        "the keyboard and mouse are yours again; copied {} cookie(s) for {site} from {browser}: {}",
        names.len(),
        names.join(", ")
    )
}

impl CaptureSource {
    /// Drive the browser once and turn what DevTools copied into cookies for `target`.
    fn copy(&self, target: &Url) -> Result<Found> {
        let name = self.opts.browser.name();
        let header = match capture::capture(&self.opts)? {
            Captured::Cookies(header) => header,
            Captured::NoCookies => {
                return Err(NoCookies(format!(
                    "{name} sent no cookies to {}: log in there, then try again",
                    self.opts.capture_url
                ))
                .into());
            }
            Captured::Redirected(to) => {
                return Err(NoCookies(format!(
                    "{} sent {name} to {}, so the session is logged out: log in, then try again",
                    self.opts.capture_url,
                    to.ascii_serialization()
                ))
                .into());
            }
        };
        let cookies = curl::cookies_from_header(&header, target);
        if cookies.is_empty() {
            return Err(NoCookies(format!(
                "the Cookie header DevTools copied for {} held no name=value pair",
                self.opts.capture_url
            ))
            .into());
        }
        Ok(Found {
            warnings: Vec::new(),
            profile: format!(
                "{name} (copied on screen from DevTools, {})",
                self.opts.capture_url
            ),
            cookies,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_done_report_names_cookies_and_never_shows_values() {
        let target = Url::parse("https://app.test/").unwrap();
        let found = Found {
            warnings: Vec::new(),
            profile: "Chrome".into(),
            cookies: curl::cookies_from_header("sid=s3cr3t; theme=dark-v4lue", &target),
        };
        let msg = copied(&found, "https://app.test", "Chrome");
        assert!(
            msg.starts_with("the keyboard and mouse are yours again"),
            "{msg}"
        );
        assert!(msg.ends_with(": sid, theme"), "{msg}");
        assert!(!msg.contains("s3cr3t") && !msg.contains("v4lue"), "{msg}");
    }
}
