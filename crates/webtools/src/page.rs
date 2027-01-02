//! A page as the browser rendered it, and the ways a site turns an agent away.
use crate::browser::Scope;
use std::sync::Arc;
use url::Url;

/// The characters (spaces aside) of `main` or `article` text, forms left out, that make a page its
/// own content.
const ARTICLE: usize = 200;
/// The characters of `main` or `article` text that make a page its content even with a captcha's
/// widget outside any form: a check's whole page says far less (Google's about 1,000, in
/// tests/fixtures/google-sorry.html), and Mercado Livre's signed-in search, with a stray
/// reCAPTCHA element, about 27,000.
const PAGE: usize = 2_000;

/// What loaded a page. Under `extension`, the user's browser (ADR 0030), or the quiet tier with no
/// session for a site the user hasn't allowed there (ADR 0066); under the methods that use ssoxy's
/// own browser, the quiet tier first (ADR 0058).
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// An HTTP request with Chrome's TLS and HTTP/2 fingerprint, for a page whose content is in
    /// the response: no page was rendered.
    Quiet,
    /// A browser: the user's through the extension, or ssoxy's own, which renders the page.
    #[default]
    Browser,
}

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
    /// The response body of a page that is no web page (JSON, XML, plain text): what `fetch`
    /// answers with, since the browser, or a viewer extension, draws it as something else. `None`
    /// for a web page, and when it was redrawn and the extension is too old to send it.
    pub body: Option<String>,
    /// The text of [`Load::linked`](crate::browser::Load)'s target, when the page fetched it.
    pub linked: Option<String>,
    /// What replaying [`Load::page_request`](crate::browser::Load) in the page gave: the body of
    /// the site's own request as text, or why the browser couldn't; or the answer
    /// [`Load::capture`](crate::browser::Load) recorded, as JSON. `None` when neither was asked,
    /// or the browser did not answer it (an older extension).
    pub request: Option<Result<String, String>>,
    /// What the page reported of itself when [`Load::probe`](crate::browser::Load) asked, exactly
    /// as the extension sent it: untrusted, for [`crate::probe`] to read and bound. `None` when it
    /// was not asked, or the browser did not answer it (an older extension).
    pub probe: Option<serde_json::Value>,
    /// The tab, left open in the user's browser because the page needs them: see
    /// [`Browse::front`](crate::browser::Browse::front).
    pub held: Option<u64>,
    /// In a look ([`Peek::Check`](crate::browser::Peek::Check)): the document's ready state and
    /// the length of its text, its shadow trees' too, which change while a page fills in. Empty
    /// otherwise.
    pub state: String,
    /// What loaded it.
    pub tier: Tier,
    /// The quiet tier's response headers, lowercase, one `name: value` line each, and `cookie
    /// <name>` for each cookie it set (never a value): what [`Mark::headers`] reads. Empty for a
    /// page a browser loaded, which shows no headers.
    pub headers: String,
    /// A picture of the page, when [`Load::shoot`](crate::browser::Load) asked for one and
    /// ssoxy's own browser took it. `None` when it was not asked, or the element it asked for was
    /// not there.
    pub shot: Option<Box<Picture>>,
    /// The bytes of a PDF the quiet client fetched, for its text (ADR 0098). A tab never opens
    /// on a file (ADR 0096), so a browser gives none.
    pub pdf: Option<Pdf>,
    /// Read with no session because the extension refused its site (ADR 0066, 0094).
    pub anonymous: bool,
}

/// A PDF as ssoxy fetched it. Its `Debug` says how large it is, not what it holds.
#[derive(Clone)]
pub struct Pdf(pub Arc<Vec<u8>>);

impl std::fmt::Debug for Pdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes of PDF", self.0.len())
    }
}

/// A picture of a page, as ssoxy's own browser took it: the bytes of a PNG or a JPEG, or an
/// `<svg>` element of the page as an SVG file of its own (ADR 0097).
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub data: Vec<u8>,
    /// `image/png`, `image/jpeg` or `image/svg+xml`.
    pub mime: &'static str,
    /// Its size in pixels, one per CSS pixel.
    pub width: u32,
    pub height: u32,
    /// The page or the element was larger than ssoxy takes, so the picture is its top left.
    pub cut: bool,
    /// What it doesn't hold, as the answer says it: of a part that scrolls on its own, for
    /// `full_page`, or what an SVG can't carry.
    pub left_out: Vec<String>,
    /// Why an SVG was asked for and there is none; `data` is then empty.
    pub no_svg: Option<String>,
}

/// Its size and format, not its bytes: a `{:?}` of a page would print a megabyte of them.
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Picture({} {}x{}, {} bytes)",
            self.mime,
            self.width,
            self.height,
            self.data.len()
        )
    }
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
            body: None,
            linked: None,
            request: None,
            probe: None,
            held: None,
            state: String::new(),
            tier: Tier::Browser,
            headers: String::new(),
            shot: None,
            pdf: None,
            anonymous: false,
        }
    }

    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }
}

/// Whether the MIME type is text that is no web page: JSON, XML, plain text. `snapshot` in
/// `background.js` has the same test.
pub(crate) fn is_text(mime: &str) -> bool {
    !mime.contains("html")
        && mime != "text/event-stream"
        && (mime.starts_with("text/") || mime.ends_with("json") || mime.ends_with("xml"))
}

/// Why a site gave no answer. Each message says what the agent, or the user, can do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A captcha or bot check, and what told it: `title "just a moment"`. ssoxy never solves or
    /// works around one.
    Challenge {
        site: String,
        url: String,
        by: String,
    },
    /// A cookie-consent page stands in front of the content.
    Consent { site: String, url: String },
    /// HTTP 429, or the site's own "slow down" page.
    RateLimited { site: String },
    /// HTTP 401 or 403 with no content.
    Denied { site: String, status: u16 },
    /// The site has to be signed in to.
    SignIn { site: String, url: String },
    /// The page is for the site's subscribers only, and the user's account isn't one.
    Subscription { site: String, url: String },
    /// Read with nothing found, and without what its site waits for (`wait`), or without the
    /// data its results come from (no `wait`): the page hadn't finished, or shows something
    /// else. Never an empty result.
    Unfinished {
        site: String,
        url: String,
        wait: Option<String>,
    },
    /// Reading the data its results come from stopped at [`crate::embedded::BUDGET`] without
    /// finding them.
    TooLong { site: String, url: String },
}

/// The [`Failure`](crate::failure::Failure) it is, as one text.
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::failure::Failure::from(self).fmt(f)
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// The site that refused, as messages name it.
    pub fn site(&self) -> &str {
        match self {
            Refusal::Challenge { site, .. }
            | Refusal::Consent { site, .. }
            | Refusal::RateLimited { site }
            | Refusal::Denied { site, .. }
            | Refusal::SignIn { site, .. }
            | Refusal::Subscription { site, .. }
            | Refusal::Unfinished { site, .. }
            | Refusal::TooLong { site, .. } => site,
        }
    }

    /// What the site showed, for the user: "a captcha".
    pub fn what(&self) -> &'static str {
        match self {
            Refusal::Challenge { .. } => "a captcha or bot check",
            Refusal::Consent { .. } => "a cookie-consent page",
            Refusal::SignIn { .. } => "a sign-in page",
            Refusal::Subscription { .. } => "a page for subscribers only",
            Refusal::RateLimited { .. } => "a rate limit",
            Refusal::Denied { .. } => "a refusal",
            Refusal::Unfinished { .. } => "a page that didn't finish loading",
            Refusal::TooLong { .. } => "a page too long to read",
        }
    }

    /// The page the user can answer themselves: a captcha, a sign-in or a consent page.
    pub fn page(&self) -> Option<Url> {
        match self {
            Refusal::Challenge { url, .. }
            | Refusal::Consent { url, .. }
            | Refusal::SignIn { url, .. } => Url::parse(url).ok(),
            Refusal::RateLimited { .. }
            | Refusal::Subscription { .. }
            | Refusal::Denied { .. }
            | Refusal::Unfinished { .. }
            | Refusal::TooLong { .. } => None,
        }
    }
}

/// A URL without its query, which on a bot check carries tokens that mean nothing to an agent.
/// The most of a URL's path a refusal quotes.
const PATH_MAX: usize = 200;

/// `url` as a refusal quotes it: its scheme, host and port, never a user name or password (a
/// page can make those megabytes long), and its path cut to [`PATH_MAX`] characters (as can
/// `pushState`), without the query. The host stays whole, as a cut one could hide the real
/// domain behind a look-alike start.
pub(crate) fn short(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) if u.has_host() => {
            let host = &u[url::Position::BeforeHost..url::Position::AfterPort];
            format!("{}://{host}{}", u.scheme(), cut(u.path(), PATH_MAX))
        }
        // `data:`, `about:`, or not a URL: all of it is path.
        _ => cut(url.split_once('?').map_or(url, |(u, _)| u), PATH_MAX),
    }
}

/// `text` on one line, its runs of white space one space each, cut to `max` characters.
pub(crate) fn line(text: &str, max: usize) -> String {
    cut(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// The first `max` characters of `text`, and `…` when there were more.
pub(crate) fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_owned(),
    }
}

/// `url` as an agent is shown where a page ended up: whole, query included, but never its user
/// name or password, and cut to `max` characters after the host, as a page can make either
/// megabytes long.
pub(crate) fn address(url: &Url, max: usize) -> String {
    match url.has_host() {
        true => format!(
            "{}://{}{}",
            url.scheme(),
            &url[url::Position::BeforeHost..url::Position::AfterPort],
            cut(&url[url::Position::AfterPort..], max)
        ),
        false => cut(url.as_str(), max),
    }
}

/// How pages that need the user look: hosts, paths, HTML and titles that mark a captcha, a
/// sign-in or a consent page. Data, from the catalog's `challenges` (https://ssoxy.felipecrs.com/web/sites/#pages-that-need-you): a shared
/// list in `challenges.jsonc`, and each site file's own.
#[derive(Clone, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
pub struct Marks {
    #[serde(default)]
    pub captcha: Mark,
    #[serde(default)]
    pub sign_in: Mark,
    #[serde(default)]
    pub consent: Mark,
    /// A page the site shows only to its subscribers, in place of the content.
    #[serde(default)]
    pub subscription: Mark,
    /// The hosts of the sites only the user's browser opens (ADR 0085), which ssoxy's quiet client
    /// never follows a redirect into. From the sites themselves, not from `challenges`.
    #[serde(skip)]
    pub user_only: Scope,
}

/// One kind of page, by any of: the start of its host, a piece of its path (lowercase), of its
/// HTML, or of its title (lowercase).
#[derive(Clone, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
pub struct Mark {
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub html: Vec<String>,
    #[serde(default)]
    pub titles: Vec<String>,
    /// A piece of what a response says of itself (lowercase): a header line (`cf-mitigated:
    /// challenge`) or a cookie's name (`cookie datadome`), as a bot-management product sets them.
    /// Only the quiet tier has them. They mean a check when the response is an error or shows no
    /// text of its own, because a protected site also sets them on its ordinary pages.
    #[serde(default)]
    pub headers: Vec<String>,
}

/// A page's DOM without what a reader doesn't read as its text: forms, scripts, links, styles.
fn readable(html: &str) -> dom_query::Document {
    let doc = dom_query::Document::from(html);
    doc.select("form, script, link, style").remove();
    doc
}

/// The characters, spaces aside, of the outermost `main` and `article` elements of a
/// [`readable`] page: nested ones are in their text already.
fn characters(doc: &dom_query::Document) -> usize {
    (doc.select("main, article").nodes().iter())
        .filter(|n| !n.ancestors_it(None).any(|a| a.is("main, article")))
        .map(|n| count(&n.text()))
        .sum()
}

/// The characters of `text`, spaces aside.
fn count(text: &str) -> usize {
    text.split_whitespace().map(|w| w.chars().count()).sum()
}

/// `html` parsed as a browser that runs scripts parses it: what a `noscript` holds stays in it,
/// even in the head, where a parser without scripts moves its text into the body.
pub(crate) fn scripted(html: &str) -> dom_query::Document {
    use html5ever::tendril::TendrilSink;
    let opts = html5ever::ParseOpts {
        tree_builder: html5ever::tree_builder::TreeBuilderOpts {
            scripting_enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    html5ever::parse_document(dom_query::Document::default(), opts).one(html)
}

/// The characters, spaces aside, a [`scripted`] page shows as its own: not in its scripts, its
/// navigation, links, buttons and form fields, what it hides, or the page's own header and
/// footer. Those are the ones marked as the banner or content info, and the ones outside the
/// page's parts: a section's header is the section's, as ARIA has it. Text in a form counts:
/// some pages are one form.
fn own_characters(doc: &dom_query::Document) -> usize {
    remove_surroundings(doc);
    doc.select("a").remove();
    count(&doc.select("body").text())
}

/// Removes what [`own_characters`] leaves out, but for the links.
fn remove_surroundings(doc: &dom_query::Document) {
    doc.select(
        "script, style, link, template, noscript, [hidden], [aria-hidden=true], nav, \
         [role=navigation], button, select, textarea, [role=banner], [role=contentinfo]",
    )
    .remove();
    remove_page_header_footer(doc);
}

/// Removes the page's own `header` and `footer`: those outside its parts. A section's header is
/// the section's, as ARIA has it.
pub(crate) fn remove_page_header_footer(doc: &dom_query::Document) {
    let parts = dom_query::Matcher::new(
        "main, article, section, aside, [role=main], [role=region], [role=article], \
         [role=complementary]",
    )
    .expect("a valid selector");
    for n in doc.select("header, footer").nodes() {
        if !n.ancestors_it(None).any(|a| a.is_match(&parts)) {
            n.remove_from_parent();
        }
    }
}

/// The blocks of sites' pages that hold the user's name or where they live: each site's
/// [`private`](crate::sites::Site::private) selectors, on the hosts of its `session`.
#[derive(Debug, Default)]
pub struct Private(pub(crate) Vec<(Scope, Vec<String>)>);

impl Private {
    /// The selectors of what is private on `url`'s page.
    pub(crate) fn on(&self, url: &Url) -> Vec<&str> {
        let host = url.host_str().unwrap_or_default();
        let here = self.0.iter().filter(|(hosts, _)| hosts.allows(host));
        here.flat_map(|(_, s)| s.iter().map(String::as_str))
            .collect()
    }

    /// Takes the text, and the attributes but `class` and `id`, out of what is private in `page`'s
    /// HTML, so that no reader of it gets them. The elements stay: a signed-in mark or a `ready`
    /// selector that looks for one still finds it.
    pub(crate) fn blank(&self, page: &mut Page) {
        let selectors = self.on(&page.url);
        // Text that quotes markup is no page to rewrite: `fetch` answers with its body.
        if selectors.is_empty() || is_text(&page.content_type) {
            return;
        }
        let doc = scripted(&page.html);
        let found: Vec<_> = selectors
            .iter()
            .filter_map(|s| doc.try_select(s))
            .flat_map(|s| s.nodes().to_vec())
            .collect();
        if found.is_empty() {
            return;
        }
        for block in found {
            let below: Vec<_> = block.descendants_it().collect();
            for n in below.into_iter().chain([block]) {
                match n.is_element() && !n.has_name("template") {
                    true => n.retain_attrs(&["class", "id"]),
                    false => n.remove_from_parent(),
                }
            }
        }
        // Not `doc.html()`: it escapes what a `noscript` holds, which was read as raw text.
        use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
        let opts = SerializeOpts {
            scripting_enabled: true,
            traversal_scope: TraversalScope::IncludeNode,
            create_missing_parent: false,
        };
        let mut html = Vec::new();
        let root = dom_query::SerializableNodeRef::from(doc.root());
        page.html = match serialize(&mut html, &root, opts) {
            Ok(()) => String::from_utf8_lossy(&html).into_owned(),
            // No page rather than one with the blocks still in it.
            Err(_) => String::new(),
        };
    }
}

/// [`characters`] of `html`: how much main or article text the captcha test sees.
pub(crate) fn main_characters(html: &str) -> usize {
    characters(&readable(html))
}

impl Mark {
    /// The host mark `page` is on, if any.
    fn host(&self, page: &Page) -> Option<&String> {
        (self.hosts.iter()).find(|h| page.host().starts_with(h.as_str()))
    }

    /// The path mark `path` holds, if any.
    fn path(&self, path: &str) -> Option<&String> {
        self.paths.iter().find(|p| at_path(p, path))
    }

    fn body(&self, page: &Page, title: &str) -> bool {
        self.html.iter().any(|m| page.html.contains(m.as_str()))
            || self.titles.iter().any(|t| title.contains(t.as_str()))
    }

    /// [`Mark::body`] for a captcha, saying what told it. An article whose only widget sits in
    /// a form (a comment or contact form's reCAPTCHA or Turnstile) is the page asked for, not a
    /// check, and so is a long one with a stray widget elsewhere. The widget's loader (a
    /// script, a stylesheet) doesn't count either: a check shows on the page.
    fn captcha(&self, page: &Page, title: &str) -> Option<String> {
        if let Some(t) = self.titles.iter().find(|t| title.contains(t.as_str())) {
            return Some(format!("title {t:?}"));
        }
        let m = self.html.iter().find(|m| page.html.contains(m.as_str()))?;
        let doc = readable(&page.html);
        let chars = characters(&doc);
        if chars >= PAGE {
            return None;
        }
        let shown = || {
            let html = doc.html();
            self.html.iter().find(|m| html.contains(m.as_str()))
        };
        match chars < ARTICLE {
            true => Some(m),
            false => shown(),
        }
        .map(|m| format!("HTML {m:?} beside {chars} characters of main or article text"))
    }

    /// What a bot-management product's header or cookie says of a response that is an error or
    /// shows no text of its own: a check. A page with text keeps its content, and a `404` is not
    /// one.
    fn signal(&self, page: &Page) -> Option<String> {
        let m = self
            .headers
            .iter()
            .find(|m| page.headers.contains(m.as_str()))?;
        let blocked = matches!(page.status, 401 | 403 | 405 | 429 | 503);
        // A PDF has no HTML to be bare of: ssoxy got the file, cookie or not.
        let bare = (200..300).contains(&page.status)
            && !page.content_type.ends_with("pdf")
            && own_characters(&scripted(&page.html)) == 0;
        (blocked || bare).then(|| format!("response {m:?}"))
    }

    fn add(&mut self, other: Mark) {
        for (mine, theirs) in [
            (&mut self.hosts, other.hosts),
            (&mut self.paths, other.paths),
            (&mut self.html, other.html),
            (&mut self.titles, other.titles),
            (&mut self.headers, other.headers),
        ] {
            for m in theirs {
                if !mine.contains(&m) {
                    mine.push(m);
                }
            }
        }
    }
}

impl Marks {
    /// Adds another file's marks to these.
    pub fn add(&mut self, other: Marks) {
        self.captcha.add(other.captcha);
        self.sign_in.add(other.sign_in);
        self.consent.add(other.consent);
        self.subscription.add(other.subscription);
    }

    /// Each kind of page with its marks, one line each, for a person to read; empty kinds left
    /// out.
    pub fn summary(&self) -> Vec<String> {
        let kinds = [
            ("captcha", &self.captcha),
            ("sign_in", &self.sign_in),
            ("consent", &self.consent),
            ("subscribers-only", &self.subscription),
        ];
        kinds
            .into_iter()
            .filter_map(|(kind, m)| {
                let parts: Vec<String> = [
                    ("hosts", &m.hosts),
                    ("paths", &m.paths),
                    ("html", &m.html),
                    ("titles", &m.titles),
                    ("headers", &m.headers),
                ]
                .into_iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(key, v)| format!("{key} {v:?}"))
                .collect();
                (!parts.is_empty()).then(|| format!("{kind}: {}", parts.join(", ")))
            })
            .collect()
    }

    /// An empty mark matches every page: refused.
    pub fn check_marks(&self) -> anyhow::Result<()> {
        for m in [
            &self.captcha,
            &self.sign_in,
            &self.consent,
            &self.subscription,
        ] {
            if [&m.hosts, &m.paths, &m.html, &m.titles, &m.headers]
                .iter()
                .any(|v| v.iter().any(|s| s.trim().is_empty()))
            {
                anyhow::bail!("`challenges` has an empty mark, which would match every page");
            }
        }
        Ok(())
    }

    /// Every HTML marker, of captchas, sign-ins and consent pages alike.
    pub fn html(&self) -> Vec<String> {
        [&self.captcha.html, &self.sign_in.html, &self.consent.html]
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// The paths that mark a page that will never show the content: no need to wait for it.
    /// Matched as [`at_path`] does.
    pub fn stops(&self) -> Vec<String> {
        [&self.captcha.paths, &self.sign_in.paths]
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// Whether a look at a tab ([`Peek::Check`](crate::browser::Peek): the HTML markers it
    /// holds in place of its HTML) needs the user only because of a captcha's HTML marker. Only
    /// the whole page tells a check from a comment form's widget.
    pub fn by_captcha_html(&self, look: &Page) -> bool {
        let bare = Page {
            html: String::new(),
            ..look.clone()
        };
        self.captcha
            .html
            .iter()
            .any(|m| look.html.contains(m.as_str()))
            && self.needs_user(look)
            && !self.needs_user(&bare)
    }

    /// Whether `page` is one the user can answer in their browser: a captcha, a sign-in or a
    /// consent page.
    pub fn needs_user(&self, page: &Page) -> bool {
        self.check(page, false)
            .err()
            .is_some_and(|e| e.page().is_some())
    }

    /// Turns a page that is not the content asked for into the [`Refusal`] that says so.
    /// `has_content` tells a page that merely mentions a captcha (an article about them, a
    /// search result) from one that is nothing else.
    pub fn check(&self, page: &Page, has_content: bool) -> Result<(), Refusal> {
        let site = page.host().trim_start_matches("www.").to_owned();
        let url = page.url.to_string();
        if self.consent.host(page).is_some() {
            return Err(Refusal::Consent { site, url });
        }
        if self.sign_in.host(page).is_some() {
            return Err(Refusal::SignIn { site, url });
        }
        let path = page.url.path().to_ascii_lowercase();
        let title = page.title.to_lowercase();
        if has_content {
            return Ok(());
        }
        if self.sign_in.path(&path).is_some()
            || self.sign_in.body(page, &title)
            || authorization_request(&page.url)
        {
            return Err(Refusal::SignIn { site, url });
        }
        if self.subscription.path(&path).is_some() || self.subscription.body(page, &title) {
            return Err(Refusal::Subscription { site, url });
        }
        if let Some(p) = self.captcha.path(&path) {
            let by = format!("path {p:?}");
            return Err(Refusal::Challenge { site, url, by });
        }
        if page.status == 429 {
            return Err(Refusal::RateLimited { site });
        }
        let by = (self.captcha.captcha(page, &title))
            .or_else(|| (self.captcha.host(page)).map(|h| format!("host {h:?}")));
        if let Some(by) = by.or_else(|| self.captcha.signal(page)) {
            return Err(Refusal::Challenge { site, url, by });
        }
        if self.consent.path(&path).is_some() || self.consent.body(page, &title) {
            return Err(Refusal::Consent { site, url });
        }
        if matches!(page.status, 401 | 403) {
            return Err(Refusal::Denied {
                site,
                status: page.status,
            });
        }
        Ok(())
    }
}

/// Whether `url` is an OAuth authorization request ([RFC 6749, 4.1.1]: `response_type` and
/// `client_id`) or a SAML one ([SAML bindings, 3.4]: `SAMLRequest`). A page still at one once
/// loaded is the identity provider asking the user to sign in or consent, as with a session it
/// redirects straight back. It tells a first page that asks only for a user name, which no
/// password field, host or path gives away.
///
/// [RFC 6749, 4.1.1]: https://www.rfc-editor.org/rfc/rfc6749.html#section-4.1.1
/// [SAML bindings, 3.4]: https://docs.oasis-open.org/security/saml/v2.0/saml-bindings-2.0-os.pdf
fn authorization_request(url: &Url) -> bool {
    let has = |name: &str| url.query_pairs().any(|(k, _)| k == name);
    has("SAMLRequest") || has("response_type") && has("client_id")
}

/// [`Refusal::Unfinished`] for a page read with nothing `found` that holds no element of the
/// site's `wait` selector and no text of its own (a blank page, a footer alone). A page that
/// shows text of its own without the results, such as "no results for …", is an empty result,
/// and so is a loading screen that shows any text of its own.
pub fn finished(page: &Page, found: bool, wait: Option<&str>) -> Result<(), Refusal> {
    let Some(wait) = wait.filter(|_| !found) else {
        return Ok(());
    };
    let doc = scripted(&page.html);
    if doc.try_select(wait).is_some() {
        return Ok(());
    }
    if own_characters(&doc) > 0 {
        return Ok(());
    }
    Err(unfinished(page, Some(wait.to_owned())))
}

/// Whether a page the quiet tier fetched says that it needs its scripts, so that ssoxy's own
/// browser should load it. It must say so itself, because the browser is never the way around a
/// check: it came with success, no mark names a check, a sign-in or a consent page (`verdict` is
/// ok, or only [`Refusal::Unfinished`]), it holds none of what was asked for, and it shows a
/// reason in its markup: a `<noscript>` that asks for JavaScript, or an empty app root
/// (`#root`, `#app`, `#__next`, `#__nuxt`) with scripts to fill it, on a page that shows next to
/// no text of its own. On a page with under [`PAGE`] characters in all, what counts is the text
/// where the content is (`main`, else the body), links included, when a `noscript` in `main` asks
/// for JavaScript, or an empty custom element there waits for a module script. Any other response
/// that is no web page is read by the browser its own way (JSON), where a tab shows it: what a tab
/// would download, such as a PDF or an archive, never gets one. Any other short answer, a blank page, an empty `202` or a script-only stub that
/// says nothing, may be a check no mark knows: it stays the answer, and the caller says it was
/// short (ADR 0058).
pub fn needs_scripts(
    page: &Page,
    found: &Result<bool, Refusal>,
    verdict: &Result<(), Refusal>,
) -> bool {
    if page.tier != Tier::Quiet || !(200..300).contains(&page.status) {
        return false;
    }
    // A check, a sign-in, a consent page or a block vetoes it first, whatever the content type: a
    // JSON answer that carries a bot-management cookie is a check as much as a page is.
    if !matches!(verdict, Ok(()) | Err(Refusal::Unfinished { .. })) {
        return false;
    }
    // A tab on what it doesn't show puts the file in the user's downloads.
    if !page.content_type.contains("html") {
        return crate::quiet::shown(&page.content_type);
    }
    found != &Ok(true) && asks_for_scripts(&page.html)
}

/// Whether `page` holds a password field: a sign-in form no mark may name. Of any tier.
pub fn asks_for_password(page: &Page) -> bool {
    page.content_type.contains("html")
        && scripted(&page.html).select("input[type=password]").exists()
}

/// Whether a response of the quiet tier is an HTML page that shows no text of its own.
pub fn shows_nothing(page: &Page) -> bool {
    page.tier == Tier::Quiet && blank(page)
}

/// Whether `page` is HTML that shows no text of its own. Of any tier.
pub(crate) fn blank(page: &Page) -> bool {
    page.content_type.contains("html") && own_characters(&scripted(&page.html)) == 0
}

/// Whether `html` shows the signs of a page its scripts fill in, and next to no text without them.
fn asks_for_scripts(html: &str) -> bool {
    let doc = scripted(html);
    let asks = |sel: &str| (doc.select(sel).text().to_lowercase()).contains("javascript");
    let noscript = asks("noscript");
    // The content says so itself, as a search page's results do (Sphinx).
    let main_asks = asks("main noscript, [role=main] noscript");
    let root = doc
        .select("#root, #app, #__next, #__nuxt, #app-root")
        .nodes()
        .iter()
        .any(|n| n.text().trim().is_empty())
        && doc.select("script[type=module], script[src]").exists();
    // Components with nothing in them, not even a server-rendered shadow root, that a module
    // script would draw (`<site-search></site-search>`). Read before `template`s are removed.
    let module = doc.select("script[type=module]").exists();
    let empty: Vec<_> = (doc.select("body *").nodes().iter())
        .filter(|n| {
            module
                && n.node_name().is_some_and(|name| name.contains('-'))
                && n.element_children().is_empty()
                && n.text().trim().is_empty()
        })
        .map(|n| n.id)
        .collect();
    // All the page's text, links included: one with that much is there, whatever its signs.
    doc.select("script, style, noscript").remove();
    let all = count(&doc.select("body").text());
    remove_surroundings(&doc);
    // Where the content is, when the page says: a footer outside it is not the content. Its links
    // are: a page that lists them has its content.
    let main = doc.select("main, [role=main]");
    let content = match main.exists() {
        true => main,
        false => doc.select("body"),
    };
    let listed = count(&content.text());
    if (noscript || root) && own_characters(&doc) < ARTICLE {
        return true;
    }
    all < PAGE
        && listed < ARTICLE
        && (main_asks || (content.select("*").nodes().iter()).any(|n| empty.contains(&n.id)))
}

/// [`Refusal::Unfinished`] for `page`: without `wait`, it lacked the data its results come from.
pub fn unfinished(page: &Page, wait: Option<String>) -> Refusal {
    Refusal::Unfinished {
        site: page.host().trim_start_matches("www.").to_owned(),
        url: page.url.to_string(),
        wait,
    }
}

/// Why `page` gave no list from its scripts' data, as a refusal.
pub fn unread(page: &Page, why: crate::embedded::Unread) -> Refusal {
    match why {
        crate::embedded::Unread::Missing => unfinished(page, None),
        crate::embedded::Unread::TooLong => Refusal::TooLong {
            site: page.host().trim_start_matches("www.").to_owned(),
            url: page.url.to_string(),
        },
    }
}

/// Whether `path` holds the segments of the mark `mark` in a row, case aside: `/sorry/` matches
/// `/sorry/index`, `/login` matches `/en/login` but not `/docs/login-flow`.
pub fn at_path(mark: &str, path: &str) -> bool {
    let want: Vec<String> = segments(mark).collect();
    let have: Vec<String> = segments(path).collect();
    !want.is_empty() && have.windows(want.len()).any(|w| w == want)
}

/// Whether `path` starts with the segments of `allowed`, exactly as written: `/search` allows
/// `/search` and `/search/x`, not `/amp/s/x/search`, `/Search` or `/%73earch`. An allowlist
/// fails closed on any spelling it doesn't list.
pub fn under_path(allowed: &str, path: &str) -> bool {
    let want: Vec<&str> = allowed.split('/').filter(|s| !s.is_empty()).collect();
    let mut have = path.split('/').filter(|s| !s.is_empty());
    !want.is_empty() && want.iter().all(|w| have.next() == Some(*w))
}

/// `path` with its percent-encoded unreserved characters (letters, digits, `-._~`) decoded, as
/// a server reads them: `/%67oto` is `/goto`. A denylist matches this.
pub fn decode_unreserved(path: &str) -> String {
    let b = path.as_bytes();
    let mut out = String::with_capacity(path.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(Some(h)), Some(Some(l))) =
                (b.get(i + 1).map(|c| hex(*c)), b.get(i + 2).map(|c| hex(*c)))
            && let c = (h * 16 + l) as u8 as char
            && (c.is_ascii_alphanumeric() || "-._~".contains(c))
        {
            out.push(c);
            i += 3;
        } else {
            out.push(path[i..].chars().next().unwrap_or_default());
            i += path[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

fn segments(path: &str) -> impl Iterator<Item = String> + '_ {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

/// [`at_path`] in JavaScript, for the probes that run in a page: `atPath(stops, path)`.
pub const AT_PATH_JS: &str = "((stops, path) => { \
    const segs = p => p.toLowerCase().split('/').filter(Boolean); const have = segs(path); \
    return stops.some(m => { const want = segs(m); \
    return want.length > 0 && have.some((_, i) => want.every((w, j) => have[i + j] === w)); }); })";

#[cfg(test)]
mod tests {
    use super::*;

    const SPA: &str = "<!doctype html><title>Shop</title><noscript>You need to enable JavaScript to run this app.</noscript><div id=root></div><script type=module src=/app.js></script>";

    /// A private block keeps its elements, so what looks for them still finds them, and none of
    /// its text or attributes but `class` and `id`. Another host's page is left as it is.
    #[test]
    fn a_private_block_keeps_only_its_elements() {
        let private = Private(vec![(
            Scope::new(["shop.test".to_owned()]),
            vec!["#account".to_owned()],
        )]);
        let html = "<div id=account aria-label=\"Alex\"><a class=name href=/u/alex title=Alex>\
                    <img alt=Alex>Alex</a><!--Alex--><template>Alex</template></div><p>Price</p>\
                    <script>x = {\"a\": \"<b> & </p>\"}</script><noscript><p>&amp;</p></noscript>";
        let mut page = Page::from_html("https://shop.test/p", html);
        private.blank(&mut page);
        assert!(
            !page.html.contains("Alex") && !page.html.contains("alex"),
            "{}",
            page.html
        );
        // What a site's results are read from survives the rewrite as it was.
        for kept in [
            "Price",
            r#"x = {"a": "<b> & </p>"}"#,
            "<noscript><p>&amp;</p></noscript>",
        ] {
            assert!(page.html.contains(kept), "{}", page.html);
        }
        let doc = scripted(&page.html);
        assert!(doc.select("#account a.name img").exists(), "{}", page.html);
        let mut other = Page::from_html("https://other.test/p", html);
        private.blank(&mut other);
        assert_eq!(other.html, html);
    }

    #[test]
    fn a_quiet_page_is_loaded_again_in_a_browser_only_when_it_says_it_needs_scripts() {
        let quiet = |status, kind: &str, html: &str| Page {
            status,
            content_type: kind.into(),
            tier: Tier::Quiet,
            ..Page::from_html("https://shop.test/", html)
        };
        let needs = |p: &Page| needs_scripts(p, &Ok(false), &Ok(()));
        // A noscript that asks for JavaScript, and an empty app root with scripts.
        assert!(needs(&quiet(200, "text/html", SPA)));
        let root = "<body><div id=__next></div><script src=/a.js></script></body>";
        assert!(needs(&quiet(200, "text/html", root)));
        let wall = "<body><noscript>Please turn on JavaScript.</noscript></body>";
        assert!(needs(&quiet(200, "text/html", wall)));
        // A page that shows nothing and says nothing may be a check no mark knows.
        let stub = "<html><body><script>var a=1</script></body></html>";
        assert!(!needs(&quiet(200, "text/html", stub)));
        assert!(!needs(&quiet(202, "text/html", "")));
        assert!(!needs(&quiet(200, "text/html", "<div id=root></div>")));
        // A short real page and a page of no results are the answer.
        let short = "<main><h1>Terms</h1><p>We sell kettles.</p></main>";
        assert!(!needs(&quiet(200, "text/html", short)));
        let none =
            "<main><p>No results for kettle.</p></main><noscript><img src=/p.gif></noscript>";
        assert!(!needs(&quiet(200, "text/html", none)));
        // Text of its own beside the signs: the page is there.
        let text = format!("<main>{}</main>{SPA}", "A kettle for sale. ".repeat(30));
        assert!(!needs(&quiet(200, "text/html", &text)));
        // A footer's text outside `main` is not the page's content (a Sphinx search page).
        let footer = format!("<div>{}</div>", "Licensed text. ".repeat(30));
        let search = format!(
            "<main><h1>Search</h1><noscript>Please activate JavaScript.</noscript></main>{footer}"
        );
        assert!(needs(&quiet(200, "text/html", &search)));
        // A component its scripts draw, with next to nothing else (MDN's search).
        let empty = "<body><h1>Search</h1><site-search></site-search>\
                     <script type=module src=/a.js></script></body>";
        assert!(needs(&quiet(200, "text/html", empty)));
        // Not one the server rendered into, nor without scripts to draw it.
        let ssr = "<body><h1>Search</h1><site-search><template shadowrootmode=open><p>x</p>\
                   </template></site-search><script type=module src=/a.js></script></body>";
        assert!(!needs(&quiet(200, "text/html", ssr)));
        let none = "<body><h1>Search</h1><site-search></site-search></body>";
        assert!(!needs(&quiet(200, "text/html", none)));
        // Server-rendered pages stay: a list of links with an icon in the header, and a page
        // whose text, however short its `main`, is there.
        let links = "<a href=/k>A long title of an article about kettles</a>".repeat(3);
        let icon = format!(
            "<header><x-icon></x-icon></header><main>{links}</main><script type=module src=/a.js></script>"
        );
        assert!(!needs(&quiet(200, "text/html", &icon)));
        // A `main` that lists links has its content, whatever empty component sits in it.
        let listing = format!(
            "<main>{}<x-icon></x-icon></main><script type=module src=/a.js></script>",
            links.repeat(4)
        );
        assert!(!needs(&quiet(200, "text/html", &listing)));
        let long = "<div>A kettle for sale. </div>".repeat(150);
        let results = format!(
            "<main><p>No results.</p><noscript>Enable JavaScript to sort.</noscript></main>{long}"
        );
        assert!(!needs(&quiet(200, "text/html", &results)));
        let banner = format!(
            "<noscript>Enable JavaScript.</noscript><main><p>No results.</p></main>{footer}"
        );
        assert!(!needs(&quiet(200, "text/html", &banner)));
        // Found: it has its content, whatever else it holds.
        let spa = quiet(200, "text/html", SPA);
        assert!(!needs_scripts(&spa, &Ok(true), &Ok(())));
        // A check, a sign-in or a block is the answer, whatever else is missing.
        let challenge = Refusal::Challenge {
            site: "shop.test".into(),
            url: "https://shop.test/".into(),
            by: "title".into(),
        };
        assert!(!needs_scripts(&spa, &Ok(false), &Err(challenge)));
        let denied = Refusal::Denied {
            site: "s".into(),
            status: 403,
        };
        assert!(!needs_scripts(&spa, &Ok(false), &Err(denied)));
        let sign_in = Refusal::SignIn {
            site: "s".into(),
            url: "u".into(),
        };
        assert!(!needs_scripts(&spa, &Ok(false), &Err(sign_in)));
        // Never the page the site's `wait` found missing, without a sign of scripts.
        let unfinished = || Refusal::Unfinished {
            site: "shop.test".into(),
            url: "https://shop.test/".into(),
            wait: Some("main".into()),
        };
        assert!(needs_scripts(&spa, &Ok(false), &Err(unfinished())));
        assert!(!needs_scripts(
            &quiet(200, "text/html", stub),
            &Ok(false),
            &Err(unfinished())
        ));
        // An error status is the site's answer; the browser would get the same.
        assert!(!needs(&quiet(404, "text/html", SPA)));
        assert!(!needs(&quiet(500, "text/html", SPA)));
        // A response that is no web page is read by the browser, which shows it its own way; a
        // PDF it would only download.
        assert!(needs(&quiet(200, "application/json", "")));
        assert!(!needs_scripts(
            &quiet(200, "application/pdf", ""),
            &Ok(true),
            &Ok(())
        ));
        // Nor anything else a tab would download, however it names the type.
        for kind in [
            "application/octet-stream,application/pdf",
            "application/x-pdf",
            "application/zip",
            "application/octet-stream",
            "text/csv",
        ] {
            assert!(!needs(&quiet(200, kind, "")), "{kind}");
        }
        // Unless a mark calls it a check: that vetoes it, whatever the content type.
        let json = Page {
            headers: "cookie _abck".into(),
            ..quiet(200, "application/json", "")
        };
        let marks = Marks {
            captcha: Mark {
                headers: vec!["cookie _abck".into()],
                hosts: vec!["captcha.".into()],
                ..Mark::default()
            },
            ..Marks::default()
        };
        let verdict = marks.check(&json, false);
        assert!(
            matches!(verdict, Err(Refusal::Challenge { .. })),
            "{verdict:?}"
        );
        assert!(!needs_scripts(&json, &Ok(false), &verdict));
        // The same from a captcha host, which is a check by its host.
        let host = Page {
            tier: Tier::Quiet,
            ..Page::from_html("https://captcha.shop.test/x", "")
        };
        let verdict = marks.check(&host, false);
        assert!(
            matches!(verdict, Err(Refusal::Challenge { .. })),
            "{verdict:?}"
        );
        assert!(!needs_scripts(&host, &Ok(false), &verdict));
        // A shell that asks for scripts and carries the cookie is a check, not a shell: the false
        // `needs_user` on the safe side, which `web.quiet: false` is the way out of.
        let shell = Page {
            headers: "cookie _abck".into(),
            ..quiet(200, "text/html", SPA)
        };
        let verdict = marks.check(&shell, false);
        assert!(
            matches!(verdict, Err(Refusal::Challenge { .. })),
            "{verdict:?}"
        );
        assert!(!needs_scripts(&shell, &Ok(false), &verdict));
        // A page the browser loaded is never loaded again by this rule.
        let rendered = Page {
            tier: Tier::Browser,
            ..quiet(200, "text/html", SPA)
        };
        assert!(!needs(&rendered));
    }

    #[test]
    fn a_bot_management_header_or_cookie_on_a_blocked_or_bare_response_is_a_check() {
        let marks = Marks {
            captcha: Mark {
                headers: vec!["cf-mitigated: challenge".into(), "cookie _abck".into()],
                ..Mark::default()
            },
            ..Marks::default()
        };
        let page = |status, headers: &str, html: &str| Page {
            status,
            headers: headers.into(),
            tier: Tier::Quiet,
            ..Page::from_html("https://shop.test/", html)
        };
        let stub = "<html><body><script src=/x.js></script></body></html>";
        // A response a product blocked or left bare is a check, whatever its status.
        let b = page(403, "cf-mitigated: challenge", "<p>Blocked</p>");
        assert!(matches!(
            marks.check(&b, false),
            Err(Refusal::Challenge { .. })
        ));
        let b = page(200, "cookie _abck", stub);
        assert!(shows_nothing(&b));
        assert!(matches!(
            marks.check(&b, false),
            Err(Refusal::Challenge { .. })
        ));
        let b = page(202, "cookie _abck", "");
        assert!(matches!(
            marks.check(&b, false),
            Err(Refusal::Challenge { .. })
        ));
        // The same cookie on a page with text of its own, or on a 404, is an ordinary page.
        let b = page(
            200,
            "cookie _abck",
            "<main><p>No results for kettle.</p></main>",
        );
        assert!(marks.check(&b, false).is_ok());
        assert!(marks.check(&page(404, "cookie _abck", stub), false).is_ok());
        // A PDF is no bare page: Akamai sets its cookies on one too.
        let b = Page {
            content_type: "application/octet-stream,application/pdf".into(),
            ..page(200, "cookie _abck", "")
        };
        assert!(marks.check(&b, false).is_ok());
        // A page whose content was found is never one.
        assert!(
            marks
                .check(&page(403, "cf-mitigated: challenge", ""), true)
                .is_ok()
        );
    }

    #[test]
    fn a_refusal_quotes_a_long_path_cut_and_the_origin_whole() {
        let host = format!("{}.example", "a".repeat(240));
        let url = format!("https://{host}/{}?q=secret", "p".repeat(2_000_000));
        let refusal = Refusal::Challenge {
            site: "s".into(),
            url,
            by: "title \"just a moment\"".into(),
        };
        let text = refusal.to_string();
        assert!(text.contains(&format!("https://{host}/")), "{text:.400}");
        assert!(
            text.contains(&format!("{}…", "p".repeat(PATH_MAX - 1))),
            "{text:.400}"
        );
        assert!(
            text.chars().count() < 1000 && !text.contains("secret"),
            "{text:.400}"
        );
        // A short URL comes back as it was, less its query.
        assert_eq!(short("https://e.example/a/b?q=1"), "https://e.example/a/b");
        assert_eq!(short("https://e.example:8443"), "https://e.example:8443/");
        // A user name or password never, however long a page makes them.
        let userinfo = format!(
            "https://{}:secret@shop.example/sorry?x=1",
            "u%2F".repeat(100_000)
        );
        assert_eq!(short(&userinfo), "https://shop.example/sorry");
        assert_eq!(
            short(&format!("data:{}", "x".repeat(500))).chars().count(),
            PATH_MAX + 1
        );
    }

    #[test]
    fn allowed_paths_match_as_written() {
        assert!(under_path("/search", "/search"));
        assert!(under_path("/search", "/search/x"));
        assert!(!under_path("/search", "/amp/s/www.example.com/search"));
        assert!(!under_path("/search", "/%73earch"));
        assert!(!under_path("/search", "/searching"));
        assert!(!under_path("/", "/search"));
        assert_eq!(decode_unreserved("/%67oto/%2F%C3%A9"), "/goto/%2F%C3%A9");
        assert_eq!(decode_unreserved("/%7e%2"), "/~%2");
    }

    #[test]
    fn path_marks_match_whole_segments() {
        assert!(at_path("/sorry/", "/sorry/index"));
        assert!(at_path("/login", "/en/LOGIN"));
        assert!(at_path(
            "/gz/account-verification",
            "/gz/account-verification"
        ));
        assert!(!at_path("/login", "/docs/login-flow"));
        assert!(!at_path(
            "/gz/account-verification",
            "/gz/other/account-verification"
        ));
        assert!(!at_path("/", "/anything"));
    }

    fn page(url: &str, html: &str) -> Page {
        Page::from_html(url, html)
    }

    /// The built-in catalog's marks.
    fn check(page: &Page, has_content: bool) -> Result<(), Refusal> {
        crate::sites::Sites::built_in()
            .unwrap()
            .marks()
            .check(page, has_content)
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
        // Each says what told it.
        let by = |p: &Page| match check(p, false) {
            Err(Refusal::Challenge { by, .. }) => by,
            other => panic!("{other:?}"),
        };
        assert_eq!(by(&sorry), "path \"/sorry/\"");
        assert_eq!(
            by(&cf),
            "HTML \"cf-turnstile\\\"\" beside 0 characters of main or article text"
        );
        assert!(check(&cf, false).unwrap_err().to_string().contains(
            "(https://shop.test/, by its HTML \"cf-turnstile\\\"\" beside 0 characters of main or \
             article text)"
        ));
        // Google's own challenge page, read by its widget alone.
        let sorry_html = include_str!("../tests/fixtures/google-sorry.html");
        let google = page("https://shop.test/check", sorry_html);
        assert_eq!(
            by(&google),
            "HTML \"g-recaptcha\\\"\" beside 0 characters of main or article text"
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
    fn a_page_still_at_an_authorization_request_is_a_sign_in() {
        // Only a user name asked for: no password field, sign-in host or sign-in path.
        let form = "<form><input name=\"identifier\" autocomplete=\"username\"></form>";
        for url in [
            "https://org.okta.test/oauth2/default/v1/authorize?client_id=a&response_type=code",
            "https://org.okta.test/app/x/y/sso/saml?SAMLRequest=fZJ&RelayState=z",
        ] {
            let p = page(url, form);
            assert!(
                matches!(check(&p, false), Err(Refusal::SignIn { .. })),
                "{url}"
            );
        }
        // A login box on an ordinary page, whatever one of the two parameters it has.
        for url in [
            "https://shop.test/?client_id=a",
            "https://shop.test/list?response_type=json",
        ] {
            assert_eq!(check(&page(url, form), false), Ok(()), "{url}");
        }
    }

    #[test]
    fn a_page_for_subscribers_says_so_unless_it_has_the_content() {
        // CompareMania's flights in points, to a visitor without the plan.
        let html = "<main><h1>Passagens com pontos</h1><p>Somente assinantes podem visualizar \
                    as passagens.</p><p>Nenhum registro encontrado</p></main>";
        let locked = page("https://www.comparemania.com.br/passagem-com-pontos", html);
        // The results asked for, with one locked widget beside them, are still the results.
        assert_eq!(check(&locked, true), Ok(()));
        let e = check(&locked, false).unwrap_err();
        assert!(matches!(e, Refusal::Subscription { .. }), "{e:?}");
        assert_eq!(e.page(), None);
        let f = crate::failure::Failure::from(&e);
        assert_eq!(f.code, crate::failure::Code::NeedsUser);
        assert!(f.user.unwrap().contains("comparemania.com.br's paid plan"));
        // A sign-in page that also carries the subscriber notice asks for the sign-in first.
        let html =
            "<main><h1>Entrar</h1><p>Somente assinantes podem visualizar as passagens.</p></main>";
        let login = page("https://www.comparemania.com.br/login", html);
        let e = check(&login, false).unwrap_err();
        assert!(matches!(e, Refusal::SignIn { .. }), "{e:?}");
    }

    #[test]
    fn anubis_and_other_checks_are_bot_checks() {
        let by = |p: &Page| match check(p, false) {
            Err(Refusal::Challenge { by, .. }) => by,
            other => panic!("{other:?}"),
        };
        let html = include_str!("../tests/fixtures/anubis-challenge.html");
        let mut anubis = page("https://bugs.example.org/show_bug.cgi?id=1", html);
        anubis.title = "Making sure you're not a bot!".into();
        assert_eq!(by(&anubis), "title \"making sure you're not a bot\"");
        // Anubis translates its title: its challenge element is the same in every language.
        anubis.title = "Verificando que você não é um robô!".into();
        assert_eq!(
            by(&anubis),
            "HTML \"id=\\\"anubis_challenge\\\"\" beside 194 characters of main or article text"
        );
        // And what it serves, which a page that already passed it may still be at.
        let api = page(
            "https://x.example/.within.website/x/cmd/anubis/api/check",
            "",
        );
        assert_eq!(by(&api), "path \"/.within.website\"");
        let waf = include_str!("../tests/fixtures/awswaf-challenge.html");
        let waf = page("https://shop.example/hotel", waf);
        assert_eq!(
            by(&waf),
            "HTML \"window.gokuProps\" beside 0 characters of main or article text"
        );
        let mut imperva = page("https://shop.example/", "<p>Pardon Our Interruption</p>");
        imperva.title = "Pardon Our Interruption".into();
        assert!(matches!(
            check(&imperva, false),
            Err(Refusal::Challenge { .. })
        ));
        // A page with its content that is about Anubis, or carries its script, is the page.
        let article =
            "<main><p>How Anubis protects a site: its challenge is a proof of work.</p></main>";
        assert_eq!(
            check(&page("https://blog.example/anubis", article), true),
            Ok(())
        );
    }

    #[test]
    fn a_page_with_its_content_is_not_a_challenge() {
        let article = page(
            "https://blog.test/captchas",
            "<p>about g-recaptcha widgets</p>",
        );
        assert_eq!(check(&article, true), Ok(()));
        assert!(check(&article, false).is_err());
        // A short article with a comment form's reCAPTCHA.
        let text =
            "A short post about baking bread at home, with flour, water, salt and time. ".repeat(4);
        let html = format!(
            "<main><article><h1>Bread</h1><p>{text}</p></article><form><div class=\"g-recaptcha\"></div></form></main>"
        );
        assert_eq!(
            check(&page("https://blog.test/bread", &html), false),
            Ok(())
        );
        // The same widget outside a form, or with no article around it, is a check.
        let bare = format!("<main><p>{text}</p><div class=\"g-recaptcha\"></div></main>");
        assert!(check(&page("https://blog.test/bread", &bare), false).is_err());
        let form_only = "<main><form><div class=\"g-recaptcha\"></div></form></main>";
        assert!(check(&page("https://blog.test/bread", form_only), false).is_err());
        // A long page with a stray widget outside any form, as Mercado Livre's signed-in search
        // shows one: its content, not a check.
        let results =
            "Notebook 15,6 polegadas, 16 GB de RAM, 512 GB SSD, frete grátis. ".repeat(40);
        let ml = format!(
            "<main><ol><li>{results}</li></ol></main><div class=\"g-recaptcha\" data-size=\"invisible\"></div>"
        );
        assert_eq!(
            check(
                &page("https://lista.mercadolivre.com.br/notebook", &ml),
                false
            ),
            Ok(())
        );
        // A short results page with only the hidden field an invisible check leaves behind,
        // and its frame: no widget shows, so it's no check either.
        let cards = "Notebook 15,6 polegadas, 16 GB, R$ 3.299. ".repeat(4);
        let hidden = format!(
            "<main><ol><li>{cards}</li></ol></main><div><textarea id=\"g-recaptcha-response\" \
             name=\"g-recaptcha-response\" class=\"g-recaptcha-response\" \
             style=\"display: none;\"></textarea><iframe width=\"0\" height=\"0\" \
             src=\"https://www.google.com/recaptcha/api2/anchor\"></iframe></div>"
        );
        assert_eq!(
            check(
                &page("https://lista.mercadolivre.com.br/notebook", &hidden),
                false
            ),
            Ok(())
        );
        // Characters, not bytes: 1,500 accented letters are 3,000 bytes of UTF-8, still too short.
        let accents = format!(
            "<main><p>{}</p><div class=\"g-recaptcha\"></div></main>",
            "é".repeat(1_500)
        );
        assert!(check(&page("https://blog.test/bread", &accents), false).is_err());
        // Nested `main` and `article` count their text once: half the post is too short.
        let half = text.split_inclusive(". ").take(2).collect::<String>();
        let nested = format!(
            "<main><article><p>{half}</p></article><form><div class=\"g-recaptcha\"></div></form></main>"
        );
        assert!(check(&page("https://blog.test/bread", &nested), false).is_err());
        // A Turnstile comment form: its loader script in the head is no check either.
        let turnstile = format!(
            "<html><head><script src=\"https://challenges.cloudflare.com/turnstile/v0/api.js\"></script></head>             <body><article><p>{text}</p><form><div class=\"cf-turnstile\"></div></form></article></body></html>"
        );
        assert_eq!(
            check(&page("https://blog.test/bread", &turnstile), false),
            Ok(())
        );
    }
}
