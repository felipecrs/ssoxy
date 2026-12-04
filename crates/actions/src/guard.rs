//! The checks every action passes before each click and after each page load, whatever its
//! recipe says. Each one hands the action to the user instead of going on: ssoxy never solves a
//! captcha, signs in, pays, or types anything for the user.
use crate::list::squash;
use crate::recipe::{Action, Target};
use dom_query::{Document, Selection};
use url::Url;

/// The tab's page as the runner reads it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Where the tab is, after redirects.
    pub url: Url,
    /// The main document's DOM.
    pub html: String,
}

/// Why an action stopped and handed over to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    /// A captcha or bot check.
    Challenge,
    /// The site wants the user to sign in.
    SignIn,
    /// The page asks for payment, or shows a price that isn't zero.
    Payment(String),
    /// The page moved off the action's origins.
    Offsite,
    /// A page the recipe says only the user may deal with.
    Wall(String),
}

impl Halt {
    /// Said to the user, with the page they should open.
    pub fn message(&self, site: &str, url: &Url) -> String {
        let at = short(url);
        match self {
            Halt::Challenge => format!(
                "{site} showed a captcha or bot check at {at}. ssoxy never solves them: open the \
                 page in your browser, finish it there, then run the action again."
            ),
            Halt::SignIn => format!(
                "{site} wants you to sign in ({at}). ssoxy never enters passwords or codes: sign \
                 in to {site} in your browser, then run the action again."
            ),
            Halt::Payment(seen) => format!(
                "{site} asks for payment or shows a price ({seen}) at {at}. ssoxy only takes \
                 things that are free and never pays: nothing was bought."
            ),
            Halt::Offsite => format!(
                "The page moved to {at}, which this action doesn't act on. Nothing more was \
                 clicked: open it in your browser if it's expected."
            ),
            Halt::Wall(why) => format!("{why} ({at}), then run the action again."),
        }
    }
}

/// A URL without its query and fragment, which carry tokens that mean nothing to the user.
pub fn short(url: &Url) -> String {
    let mut u = url.clone();
    u.set_query(None);
    u.set_fragment(None);
    u.to_string()
}

/// A captcha or bot check on the page: the challenge's frame or widget, not a script that a site
/// may load on every page in case it needs one. reCAPTCHA, hCaptcha, Cloudflare Turnstile and its
/// challenge page, PerimeterX, DataDome, Arkose, Amazon.
const CHALLENGE: &str = "iframe[src*='recaptcha'], iframe[src*='hcaptcha.com'], \
                         iframe[src*='challenges.cloudflare.com'], \
                         iframe[src*='captcha-delivery.com'], iframe[src*='arkoselabs.com'], \
                         .g-recaptcha, .h-captcha, .cf-turnstile, #challenge-form, \
                         #challenge-stage, #px-captcha, form[action*='validateCaptcha']";

const CHALLENGE_TITLE: &[&str] = &["just a moment", "attention required", "robot check"];
const CHALLENGE_PATH: &[&str] = &["/sorry/", "/captcha", "/challenge"];
const SIGNIN_PATH: &[&str] = &["/login", "/signin", "/sign-in", "/ap/signin", "/id/login"];

/// A field only the user fills in: a password or a card.
const SECRET_FIELDS: &str = "input[type=password], input[autocomplete^=cc-], \
                             input[name*=cardnumber], input[name*=card-number], \
                             input[name*=cvv], input[name*=cvc]";

/// The first reason the page must go to the user, if any.
pub fn check(action: &Action, page: &Snapshot) -> Option<Halt> {
    if !action.allows(&page.url) {
        let path = page.url.path().to_ascii_lowercase();
        // A store's own sign-in, on its accounts domain, is still a sign-in.
        return Some(if SIGNIN_PATH.iter().any(|p| path.contains(p)) {
            Halt::SignIn
        } else {
            Halt::Offsite
        });
    }
    let path = page.url.path().to_ascii_lowercase();
    let doc = Document::from(page.html.as_str());
    let title = squash(&doc.select("title").text()).to_ascii_lowercase();
    if CHALLENGE_PATH.iter().any(|p| path.contains(p))
        || CHALLENGE_TITLE.iter().any(|t| title.contains(t))
        || doc.select(CHALLENGE).exists()
    {
        return Some(Halt::Challenge);
    }
    if SIGNIN_PATH.iter().any(|p| path.contains(p))
        || crate::list::signed_in(action, &doc) == Some(false)
    {
        return Some(Halt::SignIn);
    }
    let root = doc.select("html");
    for w in &action.needs_you {
        if matches(&root, &w.target) > 0 {
            return Some(Halt::Wall(w.why.clone()));
        }
    }
    let secret = doc.select(SECRET_FIELDS);
    if secret.exists() {
        return Some(if secret.is("input[type=password]") {
            Halt::SignIn
        } else {
            Halt::Payment("a card field".into())
        });
    }
    None
}

/// How many elements under `root` match the target.
pub fn matches(root: &Selection, t: &Target) -> usize {
    root.select(&t.css)
        .nodes()
        .iter()
        .filter(|n| has_text(&n.text(), t.text.as_deref()))
        .count()
}

/// The index, among the elements matching `t.css`, of the only one that matches `t` as a whole.
/// `None` when none or several do: a click must never guess.
pub fn only(page: &Snapshot, t: &Target) -> Result<usize, usize> {
    let doc = Document::from(page.html.as_str());
    let hits: Vec<usize> = doc
        .select(&t.css)
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| has_text(&n.text(), t.text.as_deref()))
        .map(|(i, _)| i)
        .collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        other => Err(other.len()),
    }
}

/// Whether the element `css` shows a price of zero. `Err` carries what it shows instead.
pub fn free(page: &Snapshot, css: &str) -> Result<(), String> {
    let doc = Document::from(page.html.as_str());
    let shown = doc.select(css);
    if !shown.exists() {
        return Err("no price shown".into());
    }
    let text = squash(&shown.text());
    if is_zero(&text) { Ok(()) } else { Err(text) }
}

/// "Free", "Grátis", "R$ 0,00", "$0.00", "0": a price of zero. Any other digit is a price.
pub fn is_zero(text: &str) -> bool {
    let t = text.to_lowercase();
    let digits: Vec<char> = t.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return [
            "free",
            "grátis",
            "gratis",
            "gratuito",
            "kostenlos",
            "gratuit",
        ]
        .iter()
        .any(|w| t.contains(w));
    }
    digits.iter().all(|&d| d == '0')
}

fn has_text(text: &str, want: Option<&str>) -> bool {
    want.is_none_or(|w| squash(text).to_lowercase().contains(&w.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_prices() {
        for z in ["Free", "R$ 0,00", "$0.00", "0", "GRÁTIS", "Total: €0,00"] {
            assert!(is_zero(z), "{z}");
        }
        for p in ["R$ 46,99", "$0.01", "Buy now", "", "Total 10"] {
            assert!(!is_zero(p), "{p}");
        }
    }
}
