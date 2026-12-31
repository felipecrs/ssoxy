//! `screenshot`: a picture of a page, or of one element of it (ADR 0069). The page loads as
//! `fetch`'s does, under the same checks for a captcha, a sign-in or a consent page, and with the
//! user's session where `fetch` would copy it in, but always in ssoxy's own browser: the user's
//! browser gives a picture only through the `debugger` permission, which the extension never
//! asks for. Under `extension` with no `render`, ssoxy starts a browser of its own for this tool
//! alone ([`Web::with_pictures`]). With `ShotFormat::Svg`, an `<svg>` element comes back as an SVG
//! file of its own instead (ADR 0097).
use super::{Answer, Loaded, Web, note};
use crate::browser::{Browse, Load, SHOT_SIDE, SVG_ANSWER, SVG_FILE, Shoot, ShotFormat, Via};
use crate::failure::{Code, Failure};
use crate::markdown::{self, Extract};
use anyhow::Result;
use serde::Serialize;
use url::Url;

/// The window sizes a picture may be laid out in: a phone's width to a 4K screen's.
pub const SIZE: std::ops::RangeInclusive<u32> = 200..=3840;
/// The most characters of a selector.
const SELECTOR_MAX: usize = 300;

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Screenshot {
    /// Where the page ended up, after redirects.
    pub url: String,
    pub title: String,
    /// The selector the picture is of, when it is of an element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// `image/png`, `image/jpeg` or `image/svg+xml`.
    pub mime: String,
    /// The picture's size in pixels.
    pub width: u32,
    pub height: u32,
    /// Its size in bytes.
    pub bytes: usize,
    /// Where the command line saved it. The MCP tool sends a PNG or JPEG itself, as image content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The SVG, as the MCP tool sends it: the page's markup made to stand alone, with no script,
    /// event handler or outside address. The command line saves it to `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
    /// How the page was loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The picture's bytes: never in the JSON.
    #[serde(skip)]
    pub image: Vec<u8>,
}

impl Screenshot {
    pub fn markdown(&self) -> String {
        let of = match &self.selector {
            Some(selector) => format!("`{}` on <{}>", super::net(selector), super::net(&self.url)),
            None => format!("<{}>", super::net(&self.url)),
        };
        let size = format!(
            "{}×{} {}, {} KB",
            self.width,
            self.height,
            (self
                .mime
                .trim_start_matches("image/")
                .trim_end_matches("+xml"))
            .to_uppercase(),
            self.bytes.div_ceil(1024)
        );
        match &self.path {
            Some(path) => format!("Saved a picture of {of} ({size}) to {path}"),
            None => format!("A picture of {of} ({size})"),
        }
    }
}

impl Answer for Screenshot {
    fn markdown(&self) -> String {
        Screenshot::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl<B: Browse> Web<B> {
    /// A picture of the page at `url`, as `shoot` says. Always taken in ssoxy's own browser:
    /// under the user's browser, by `with_pictures`' one.
    pub async fn screenshot(&self, url: &str, shoot: Shoot) -> Result<Screenshot> {
        if self.browser.via() == Via::User {
            return match &self.pictures {
                Some(own) => Box::pin(own.screenshot(url, shoot))
                    .await
                    .map_err(user_only),
                None => Err(Failure::new(
                    Code::Unsupported,
                    "ssoxy takes pictures in a browser of its own, and none is installed",
                )
                .agent(
                    "Ask the user (see `user`), or read the page as text with `fetch`.",
                )
                .user(
                    "Install a Chromium-based browser (Chrome, Edge, Brave, Brave Origin, Chromium or Vivaldi), \
                     or pass --render with the one you have and SSOXY_BROWSER_PATH with where it is.",
                )
                .into()),
            };
        }
        self.in_call(async {
            let url = Url::parse(url).map_err(|e| {
                Failure::new(Code::InvalidInput, format!("`{url}` is not a URL: {e}"))
            })?;
            check(&shoot)?;
            let backend = self.sites.backend(&url);
            let load = Load {
                ready: shoot.selector.clone(),
                shoot: Some(Box::new(shoot.clone())),
                show_private: shoot.show_private,
                ..Load::default()
            };
            let (_, page) = Box::pin(self.visit(&url, load, backend, |p| {
                // As `fetch` has it: a page with a body of text is no captcha or sign-in that only
                // mentions one. A picture has no text to count, so the page's own does.
                let text = markdown::convert(&p.html, &p.url, Extract::Page, &[]);
                let found = p.shot.is_some() && text.markdown.chars().count() > 1500;
                ((), Ok(found))
            }))
            .await?;
            let host = page.host().to_owned();
            let Some(shot) = page.shot else {
                let f = match &shoot.selector {
                    Some(selector) => Failure::new(
                        Code::NotFound,
                        format!(
                            "nothing on {} matches `{}`, or what matches has no size",
                            crate::page::short(page.url.as_str()),
                            crate::page::line(selector, SELECTOR_MAX)
                        ),
                    )
                    .agent(
                        "Read the page with `fetch`, or see its structure with `probe`, for a \
                         selector that matches, or leave `selector` out.",
                    ),
                    None => Failure::new(Code::Other, "the browser took no picture"),
                };
                return Err(f.host(host).into());
            };
            if page.status >= 400 {
                note(format!(
                    "{host} answered HTTP {}: the picture is of the page it sent.",
                    page.status
                ));
            }
            if shot.cut {
                note(format!(
                    "the page or element is larger than {SHOT_SIDE} pixels: the picture is of \
                     its top left."
                ));
            }
            if let (Some(why), Some(selector)) = (&shot.no_svg, &shoot.selector) {
                return Err(Failure::new(
                    Code::Unsupported,
                    format!(
                        "what `{}` matches on {} has no SVG: {why}",
                        crate::page::line(selector, SELECTOR_MAX),
                        crate::page::short(page.url.as_str()),
                    ),
                )
                .agent(
                    "Take the PNG (`format: png`, or an `--output` that ends in `.png`), or name an \
                     `<svg>` in `selector`.",
                )
                .host(host)
                .into());
            }
            let svg = (shoot.format == ShotFormat::Svg).then(|| String::from_utf8_lossy(&shot.data));
            if let Some(svg) = &svg {
                too_large(svg.len(), shoot.file).map_err(|f| f.host(host.clone()))?;
            }
            let svg = svg.filter(|_| !shoot.file).map(|s| s.into_owned());
            for left_out in shot.left_out {
                note(left_out);
            }
            Ok(Screenshot {
                url: crate::page::address(&page.url, super::URL_MAX),
                title: crate::page::line(&page.title, super::TITLE_MAX),
                selector: shoot.selector,
                mime: shot.mime.to_owned(),
                width: shot.width,
                height: shot.height,
                bytes: shot.data.len(),
                path: None,
                svg,
                via: self.loaded().await,
                warnings: self.warnings(),
                image: shot.data,
            })
        })
        .await
    }
}

/// A site that loads only in the user's own browser is no picture: the answer of the browser of
/// ssoxy's own says to use the extension method, which is what the user has.
fn user_only(e: anyhow::Error) -> anyhow::Error {
    let Some(f) = e
        .downcast_ref::<Failure>()
        .filter(|f| f.code == Code::ExtensionRequired)
    else {
        return e;
    };
    let host = f.host.clone().unwrap_or_default();
    // Who turns them away, as the refusal named it: the site, and its host when that differs.
    let who = (f.message.split_once(": ")).map_or(
        format!("{host} turns automated browsers away"),
        |(who, _)| who.to_owned(),
    );
    Failure::new(
        Code::Unsupported,
        format!(
            "{who}: ssoxy loads it only in the user's own browser, and takes a picture only in a \
             browser of its own."
        ),
    )
    .host(host)
    .agent("Read the page with `fetch`, which loads it in the user's browser.")
    .into()
}

/// Fails for an SVG of more `bytes` than what takes it holds: a file, or an agent's answer.
fn too_large(bytes: usize, file: bool) -> Result<(), Failure> {
    let (most, holds, agent) = match file {
        true => (
            SVG_FILE,
            "a file",
            "Name a smaller `<svg>`, or take the PNG.",
        ),
        false => (
            SVG_ANSWER,
            "an answer",
            "Take the PNG, name a smaller `<svg>`, or save it with `ssoxy web screenshot \
             --output chart.svg`, which takes a larger one.",
        ),
    };
    if bytes <= most {
        return Ok(());
    }
    Err(Failure::new(
        Code::Unsupported,
        format!(
            "the SVG is {} KB, and an SVG in {holds} is at most {} KB",
            bytes.div_ceil(1024),
            most / 1024
        ),
    )
    .agent(agent))
}

/// `shoot`'s limits, as an argument's failure says them.
fn check(shoot: &Shoot) -> Result<()> {
    let wrong = |what: String| -> anyhow::Error { Failure::new(Code::InvalidInput, what).into() };
    for (name, size) in [("width", shoot.width), ("height", shoot.height)] {
        if !SIZE.contains(&size) {
            let (low, high) = (SIZE.start(), SIZE.end());
            return Err(wrong(format!(
                "`{name}` is {size}: it must be from {low} to {high}"
            )));
        }
    }
    if shoot.format == ShotFormat::Svg && shoot.selector.is_none() {
        return Err(wrong(
            "an SVG is of one `<svg>` element: name it in `selector`".into(),
        ));
    }
    if let Some(selector) = &shoot.selector {
        let chars = selector.chars().count();
        if selector.trim().is_empty() || chars > SELECTOR_MAX {
            return Err(wrong(format!(
                "`selector` must be a CSS selector of 1 to {SELECTOR_MAX} characters"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_of_the_users_browser_only_is_unsupported_for_a_picture() {
        let refused = |message: &str| -> anyhow::Error {
            Failure::new(Code::ExtensionRequired, message)
                .host("www.google.com")
                .into()
        };
        let named = "Google Shopping turns automated browsers away (on www.google.com): use it";
        let got = user_only(refused(named));
        let f = got.downcast_ref::<Failure>().unwrap();
        assert_eq!(f.code, Code::Unsupported);
        assert_eq!(f.host.as_deref(), Some("www.google.com"));
        assert!(
            f.message.starts_with(
                "Google Shopping turns automated browsers away (on www.google.com): ssoxy loads"
            ),
            "{}",
            f.message
        );
        // A refusal that names no site says the host.
        let got = user_only(refused("use the extension method"));
        let f = got.downcast_ref::<Failure>().unwrap();
        assert!(
            f.message
                .starts_with("www.google.com turns automated browsers away: ssoxy loads"),
            "{}",
            f.message
        );
        // Any other failure is as it was.
        let other: anyhow::Error = Failure::new(Code::NotFound, "nothing").into();
        let got = user_only(other);
        assert_eq!(got.downcast_ref::<Failure>().unwrap().code, Code::NotFound);
    }
}
