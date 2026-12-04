//! A page as the browser rendered it, and the ways a site turns an agent away.
use url::Url;

/// What a tab showed once the page had loaded.
#[derive(Clone, Debug)]
pub struct Page {
    /// Where the browser ended up, after redirects and script navigations.
    pub url: Url,
    /// The main document's HTTP status, or 0 when the browser did not say.
    pub status: u16,
    pub title: String,
    /// The document's MIME type, such as `text/html` or `application/pdf`.
    pub content_type: String,
    /// The DOM at the time of reading, scripts' changes included.
    pub html: String,
    /// The app state [`Load::state`](crate::browser::Load) asked for, when the page had it.
    pub state: Option<serde_json::Value>,
    /// The text of [`Load::linked`](crate::browser::Load)'s target, when the page fetched it.
    pub linked: Option<String>,
}

impl Page {
    /// A page from saved HTML, for tests and fixtures.
    pub fn from_html(url: &str, html: impl Into<String>) -> Page {
        Page {
            url: Url::parse(url).expect("a valid fixture URL"),
            status: 200,
            title: String::new(),
            content_type: "text/html".into(),
            html: html.into(),
            state: None,
            linked: None,
        }
    }

    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }
}

/// Why a site gave no answer. Each message says what the agent, or the user, can do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A captcha or bot check. ssoxy never solves or works around one.
    Challenge { site: String, url: String },
    /// A cookie-consent page stands in front of the content.
    Consent { site: String, url: String },
    /// HTTP 429, or the site's own "slow down" page.
    RateLimited { site: String },
    /// HTTP 401 or 403 with no content.
    Denied { site: String, status: u16 },
    /// The site has to be signed in to.
    SignIn { site: String, url: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Signing in or answering a consent page is the user's to do, in their own browser
        // first: ssoxy uses it for sites that need it. `login` signs ssoxy's own profile in.
        let sign_in = |site: &str| {
            format!(
                "ask the user to sign in to {site} in their own browser, or to run \
                 `ssoxy-webtools login https://{site}` to sign in ssoxy's own profile"
            )
        };
        match self {
            Refusal::Challenge { site, url } => write!(
                f,
                "{site} showed a captcha or bot check ({}). ssoxy does not solve them or hide \
                 that its browser is automated. Don't retry {site} for a few minutes: use \
                 another engine or store.",
                short(url)
            ),
            Refusal::Consent { site, url } => write!(
                f,
                "{site} asks for cookie consent first ({}), which ssoxy does not answer for the \
                 user: ask them to answer it in their own browser, or to run `ssoxy-webtools \
                 login https://{site}` to answer it in ssoxy's own profile.",
                short(url)
            ),
            Refusal::RateLimited { site } => write!(
                f,
                "{site} asked ssoxy to slow down (rate limit). Wait a minute before the next \
                 request to {site}, or use another source."
            ),
            Refusal::Denied { site, status } => write!(
                f,
                "{site} refused the request (HTTP {status}). The page may need a signed-in \
                 session: {}.",
                sign_in(site)
            ),
            Refusal::SignIn { site, url } => write!(
                f,
                "{site} sent the browser to a sign-in page ({}): {}.",
                short(url),
                sign_in(site)
            ),
        }
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// The page the user can answer themselves: a captcha, a sign-in or a consent page.
    pub fn page(&self) -> Option<Url> {
        match self {
            Refusal::Challenge { url, .. }
            | Refusal::Consent { url, .. }
            | Refusal::SignIn { url, .. } => Url::parse(url).ok(),
            Refusal::RateLimited { .. } | Refusal::Denied { .. } => None,
        }
    }
}

/// A URL without its query, which on a bot check carries tokens that mean nothing to an agent.
fn short(url: &str) -> &str {
    url.split_once('?').map_or(url, |(u, _)| u)
}

/// Marks of a bot check in a page's HTML: Google, reCAPTCHA, hCaptcha, Cloudflare, Akamai,
/// AliExpress (Alibaba's "baxia" slider), Amazon, Mercado Livre and DuckDuckGo.
const CHALLENGE_HTML: &[&str] = &[
    "g-recaptcha",
    "h-captcha",
    "cf-turnstile",
    "challenges.cloudflare.com",
    "cf-chl-",
    "_px-captcha",
    "baxia-dialog",
    "x5secdata",
    "nc_1_n1z",
    "/errors/validateCaptcha",
    "captcha-delivery.com",
    "anomaly.js",
    "id=\"challenge-form\"",
];

/// Paths sites send a suspected bot to.
const CHALLENGE_PATH: &[&str] = &["/sorry/", "/captcha", "punish", "/challenge"];

/// Paths of sign-in pages a site sends a visitor it does not know to. Mercado Livre sends every
/// browser without its session cookie to `account-verification`.
const SIGNIN_PATH: &[&str] = &["account-verification", "/login", "/signin"];

/// Turns a page that is not the content asked for into the [`Refusal`] that says so. `site` names
/// the site in messages; `has_content` tells a page that merely mentions a captcha (an article
/// about them, a search result) from one that is nothing else.
pub fn check(page: &Page, has_content: bool) -> Result<(), Refusal> {
    let site = page.host().trim_start_matches("www.").to_owned();
    let url = page.url.to_string();
    let host = page.host();
    if host.starts_with("consent.") {
        return Err(Refusal::Consent { site, url });
    }
    if host.starts_with("accounts.") || host.starts_with("login.") || host.starts_with("signin.") {
        return Err(Refusal::SignIn { site, url });
    }
    if has_content {
        return Ok(());
    }
    let path = page.url.path().to_ascii_lowercase();
    if SIGNIN_PATH.iter().any(|p| path.contains(p)) {
        return Err(Refusal::SignIn { site, url });
    }
    if CHALLENGE_PATH.iter().any(|p| path.contains(p)) {
        return Err(Refusal::Challenge { site, url });
    }
    if page.status == 429 {
        return Err(Refusal::RateLimited { site });
    }
    let title = page.title.to_ascii_lowercase();
    if CHALLENGE_HTML.iter().any(|m| page.html.contains(m))
        || [
            "just a moment",
            "attention required",
            "access denied",
            "robot check",
            // Fastly's bot check, on PyPI among others.
            "client challenge",
        ]
        .iter()
        .any(|t| title.contains(t))
    {
        return Err(Refusal::Challenge { site, url });
    }
    if matches!(page.status, 401 | 403) {
        return Err(Refusal::Denied {
            site,
            status: page.status,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(url: &str, html: &str) -> Page {
        Page::from_html(url, html)
    }

    #[test]
    fn tells_refusals_apart() {
        let sorry = page("https://www.google.com/sorry/index?continue=x", "");
        assert!(matches!(
            check(&sorry, false),
            Err(Refusal::Challenge { .. })
        ));
        let consent = page("https://consent.google.com/m?continue=x", "");
        assert!(matches!(
            check(&consent, false),
            Err(Refusal::Consent { .. })
        ));
        let ml = page(
            "https://www.mercadolivre.com.br/gz/account-verification?go=x",
            "",
        );
        assert!(matches!(check(&ml, false), Err(Refusal::SignIn { .. })));
        let cf = page("https://shop.test/", "<div class=\"cf-turnstile\"></div>");
        let ddg = page(
            "https://html.duckduckgo.com/html/?q=x",
            "<form id=\"challenge-form\" action=\"//duckduckgo.com/anomaly.js?sv=html\">",
        );
        assert!(matches!(check(&ddg, false), Err(Refusal::Challenge { .. })));
        assert!(matches!(check(&cf, false), Err(Refusal::Challenge { .. })));
        let mut fastly = page("https://pypi.org/search/?q=x", "");
        fastly.title = "Client Challenge".into();
        assert!(matches!(
            check(&fastly, false),
            Err(Refusal::Challenge { .. })
        ));
        let mut limited = page("https://shop.test/", "");
        limited.status = 429;
        assert_eq!(
            check(&limited, false),
            Err(Refusal::RateLimited {
                site: "shop.test".into()
            })
        );
    }

    #[test]
    fn a_page_with_its_content_is_not_a_challenge() {
        let article = page("https://blog.test/captchas", "<p>about g-recaptcha</p>");
        assert_eq!(check(&article, true), Ok(()));
        assert!(check(&article, false).is_err());
    }
}
