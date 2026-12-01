//! ssoxy, visible-capture method (experimental): copy the session's `Cookie` header once through
//! your browser's own DevTools, driven on screen where you can watch it, then replay it through
//! core's cookie-replay proxy. See docs/adr/0007-visible-cookie-capture.md.
//!
//! The cookie DB method reads the browser's store behind the user's back; this one gets the same
//! cookies from the browser's own UI. It opens the capture URL in a browser window, opens DevTools
//! on the Network panel, reloads, and uses DevTools' "Copy as cURL (bash)" on that request. DevTools
//! builds that command from the headers the browser actually sent, so the `Cookie` header in it
//! includes `HttpOnly` cookies, which page script can never see. The command is read off the
//! clipboard, checked to be for exactly the capture URL, and its cookies handed to core, which
//! replays them for every method, headers and body (unlike `ssoxy-ui`, which is GET only).
//!
//! It captures what the browser sends to the capture URL, nothing more: cookies scoped to another
//! path are missed, which is why the capture URL can be set. Windows only for now.
pub mod capture;
pub mod curl;

pub use capture::CaptureOptions;

use anyhow::Result;
use ssoxy_core::cookie::{CookieSource, Found, NoCookies};
use url::Url;

/// The visible capture as a core [`CookieSource`]: each load drives the browser once.
pub struct UiCookieSource {
    opts: CaptureOptions,
}

impl UiCookieSource {
    pub fn new(opts: CaptureOptions) -> Self {
        Self { opts }
    }
}

impl CookieSource for UiCookieSource {
    fn load(&self, target: &Url) -> Result<Found> {
        let Some(header) = capture::capture(&self.opts)? else {
            return Err(NoCookies(format!(
                "{} sent no cookies to {}: log in there in {}, then try again",
                capture::browser_name(self.opts.browser),
                self.opts.capture_url,
                capture::browser_name(self.opts.browser),
            ))
            .into());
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
                "{} (copied on screen from DevTools, {})",
                capture::browser_name(self.opts.browser),
                self.opts.capture_url
            ),
            cookies,
        })
    }
}
