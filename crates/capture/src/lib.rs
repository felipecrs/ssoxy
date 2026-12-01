//! ssoxy, visible-capture method (experimental): copy the session's `Cookie` header once through
//! your browser's own DevTools, driven on screen where you can watch it, then replay it through
//! core's cookie-replay proxy. See docs/adr/0007-visible-cookie-capture.md.
//!
//! The cookie DB method reads the browser's store behind the user's back; this one gets the same
//! cookies from the browser's own UI. It opens the capture URL in a browser window, opens DevTools
//! on the Network panel, reloads, and uses DevTools' "Copy as cURL (bash)" on the page's request.
//! DevTools builds that command from the headers the browser actually sent, so the `Cookie` header
//! in it includes `HttpOnly` cookies, which page script can never see. The command is read off the
//! clipboard, checked to be for the capture URL's site, and its cookies handed to core, which replays
//! them for every method, headers and body (unlike `ssoxy-ui`, which is GET only).
//!
//! It captures what the browser sends to the page the capture URL leads to, nothing more: cookies
//! scoped to another path are missed, which is why the capture URL can be set. Windows and macOS.
pub mod capture;
pub mod curl;

pub use capture::CaptureOptions;

use anyhow::{Result, bail};
use capture::{Captured, browser_name};
use ssoxy_core::cookie::{CookieSource, Found, NoCookies};
use ssoxy_core::notify;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

/// The least time between two captures. A capture takes the keyboard for a few seconds, and core
/// asks for a new one on every auth failure past its own 3 s cooldown, so without this a logged-out
/// session would take the keyboard back every few seconds, while the user is typing their password
/// into the login page ssoxy opened.
const RECAPTURE_AFTER: Duration = Duration::from_secs(60);

/// The visible capture as a core [`CookieSource`]: each load drives the browser once.
pub struct CaptureSource {
    opts: CaptureOptions,
    /// When the last capture ended. The lock also keeps two captures from ever running at once:
    /// core lets a refresh run on detached when its request is cancelled.
    last: Mutex<Option<Instant>>,
}

impl CaptureSource {
    pub fn new(opts: CaptureOptions) -> Self {
        Self {
            opts,
            last: Mutex::new(None),
        }
    }
}

impl CookieSource for CaptureSource {
    fn load(&self, target: &Url) -> Result<Found> {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = *last
            && at.elapsed() < RECAPTURE_AFTER
        {
            bail!(
                "the session was copied {}s ago and still fails; ssoxy waits {}s between captures \
                 so it does not keep taking the keyboard",
                at.elapsed().as_secs(),
                RECAPTURE_AFTER.as_secs()
            );
        }
        let first = last.is_none();
        let site = self.opts.capture_url.origin().ascii_serialization();
        let name = browser_name(self.opts.browser);
        notify::heads_up(&format!(
            "about to use the keyboard and mouse for a few seconds to copy your {site} session \
             from {name}; let go of them until ssoxy says it is done"
        ));
        let found = self.copy(target);
        *last = Some(Instant::now());
        match &found {
            Ok(found) => {
                let names: Vec<_> = found.cookies.iter().map(|c| c.name.as_str()).collect();
                notify::tell(
                    "is done",
                    &format!(
                        "copied {} cookie(s) for {site} from {name}: {}; the keyboard and mouse \
                         are yours again",
                        names.len(),
                        names.join(", ")
                    ),
                );
            }
            // The first capture's failure stops ssoxy, which reports it; a later one only fails the
            // request that asked for it, so say why here.
            Err(e) if !first => {
                notify::tell(
                    "failed",
                    &format!(
                        "could not copy the session again: {}; the keyboard and mouse are yours \
                         again",
                        notify::first_line(e)
                    ),
                );
            }
            Err(_) => {}
        }
        found
    }

    fn open_login(&self, login_url: &Url) {
        capture::open_login(&self.opts, login_url);
    }
}

impl CaptureSource {
    /// Drive the browser once and turn what DevTools copied into cookies for `target`.
    fn copy(&self, target: &Url) -> Result<Found> {
        let name = browser_name(self.opts.browser);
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
    use ssoxy_core::config::BrowserKind;

    #[test]
    fn a_second_capture_within_the_minute_is_refused_without_driving_the_browser() {
        let target = Url::parse("http://127.0.0.1:1/").unwrap();
        let source = CaptureSource {
            opts: CaptureOptions {
                browser: BrowserKind::Chrome,
                capture_url: target.clone(),
                timeout: 1,
                launch: true,
                user_data_dir: None,
            },
            last: Mutex::new(Some(Instant::now())),
        };
        // Refused before any browser is touched: the error names the wait, not a browser step.
        let err = source.load(&target).err().expect("refused").to_string();
        assert!(err.contains("waits 60s between captures"), "{err}");
    }
}
