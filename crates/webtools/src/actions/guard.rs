//! The checks every action passes after each page load and before each click or fill, whatever
//! its recipe says. Each one hands the action to the user instead of going on: ssoxy never pays,
//! solves a captcha, signs in, or types a password, code, PIN or card number for the user.
use crate::actions::list::squash;
use crate::actions::recipe::{Action, Target};
use dom_query::{Document, Selection};
use url::Url;

/// The tab's page as the runner reads it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Where the tab is, after redirects.
    pub url: Url,
    /// The document's DOM.
    pub html: String,
}

/// Why an action stopped and handed over to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    /// A captcha or bot check.
    Challenge,
    /// The site wants the user to sign in.
    SignIn,
    /// Money is involved: a card field, a payment provider's page, or what the recipe marks.
    Payment(String),
    /// The page moved off the action's origins.
    Offsite,
    /// A page the recipe says only the user may deal with.
    Wall(String),
    /// The field to fill is one only the user fills in.
    Secret,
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
                "{site} shows {seen} at {at}. ssoxy never pays or enters payment details: \
                 nothing was bought."
            ),
            Halt::Offsite => format!(
                "The page moved to {at}, which this action doesn't act on. Nothing more was \
                 done: open it in your browser if it's expected."
            ),
            Halt::Wall(why) => format!("{why} ({at}), then run the action again."),
            Halt::Secret => format!(
                "The action was about to type into a password, code, PIN or card field on {at}. \
                 ssoxy never does: nothing was typed."
            ),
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

/// Payment providers' hosts and their subdomains: a page or a frame there is a payment.
const PAYMENT_HOSTS: &[&str] = &[
    "stripe.com",
    "paypal.com",
    "adyen.com",
    "adyenpayments.com",
    "braintreegateway.com",
    "checkout.com",
    "pay.google.com",
    "klarna.com",
    "affirm.com",
    "mercadopago.com",
    "mercadopago.com.br",
    "pagseguro.uol.com.br",
    "pagar.me",
];

/// Card fields, anywhere on the page.
const CARD_FIELDS: &str = "input[autocomplete^='cc-'], input[name*='cardnumber'], \
                           input[name*='card_number'], input[name*='card-number'], \
                           input[name*='cvv'], input[name*='cvc'], input[id*='cardnumber']";

/// Whether `url` is a payment provider's.
pub fn payment_host(url: &Url) -> bool {
    url.host_str().is_some_and(|h| {
        PAYMENT_HOSTS
            .iter()
            .any(|p| h == *p || h.ends_with(&format!(".{p}")))
    })
}

/// The first reason the page must go to the user, if any.
pub fn check(action: &Action, page: &Snapshot) -> Option<Halt> {
    let path = page.url.path().to_ascii_lowercase();
    if payment_host(&page.url) {
        return Some(Halt::Payment(format!(
            "a payment page ({})",
            page.url.host_str().unwrap_or_default()
        )));
    }
    if !action.allows(&page.url) {
        // A store's own sign-in, on its accounts domain, is still a sign-in.
        return Some(if SIGNIN_PATH.iter().any(|p| path.contains(p)) {
            Halt::SignIn
        } else {
            Halt::Offsite
        });
    }
    let doc = Document::from(page.html.as_str());
    let title = squash(&doc.select("title").text()).to_ascii_lowercase();
    if CHALLENGE_PATH.iter().any(|p| path.contains(p))
        || CHALLENGE_TITLE.iter().any(|t| title.contains(t))
        || doc.select(CHALLENGE).exists()
    {
        return Some(Halt::Challenge);
    }
    if SIGNIN_PATH.iter().any(|p| path.contains(p))
        || crate::actions::list::signed_in(action, &doc) == Some(false)
    {
        return Some(Halt::SignIn);
    }
    let root = doc.select("html");
    for w in &action.needs_you {
        if matches(&root, &w.target) > 0 {
            return Some(Halt::Wall(w.why.clone()));
        }
    }
    if doc.select(CARD_FIELDS).exists() {
        return Some(Halt::Payment("a card field".into()));
    }
    for m in &action.payment {
        for n in root.select(&m.target.css).nodes() {
            let text = squash(&n.text());
            if !has_text(&text, m.target.text.as_deref()) {
                continue;
            }
            if !m.zero_ok || !is_zero(&text) {
                return Some(Halt::Payment(format!("\"{text}\"")));
            }
        }
    }
    None
}

/// Whether the field a `fill` would type into is one only the user fills in: a password, a
/// one-time code, a PIN or a card.
pub fn secret_field(page: &Snapshot, css: &str, index: usize) -> bool {
    let doc = Document::from(page.html.as_str());
    let sel = doc.select(css);
    let Some(n) = sel.nodes().get(index) else {
        return true;
    };
    let attr = |a: &str| n.attr(a).map(|v| v.to_lowercase()).unwrap_or_default();
    let kind = attr("type");
    let auto = attr("autocomplete");
    let named = format!(
        "{} {} {} {}",
        attr("name"),
        attr("id"),
        attr("aria-label"),
        attr("placeholder")
    );
    kind == "password"
        || auto.contains("password")
        || auto.contains("one-time-code")
        || auto.starts_with("cc-")
        || auto.contains(" cc-")
        || [
            "password", "senha", "otp", "pin", "cvv", "cvc", "card", "cartao", "cartão", "token",
            "2fa", "mfa",
        ]
        .iter()
        .any(|w| {
            named
                .split(|c: char| !c.is_alphanumeric())
                .any(|part| part == *w)
                || named.contains(&format!("{w}code"))
                || named.contains(&format!("{w}number"))
        })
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
/// `Err` with how many did when none or several do: a click must never guess.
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

    #[test]
    fn payment_providers_and_their_subdomains() {
        for u in [
            "https://checkout.stripe.com/c/pay/x",
            "https://www.paypal.com/checkoutnow",
            "https://www.mercadopago.com.br/checkout/v1",
        ] {
            assert!(payment_host(&Url::parse(u).unwrap()), "{u}");
        }
        for u in ["https://notstripe.com/", "https://store.epicgames.com/"] {
            assert!(!payment_host(&Url::parse(u).unwrap()), "{u}");
        }
    }

    #[test]
    fn secret_fields_are_never_filled() {
        let page = |html: &str| Snapshot {
            url: Url::parse("https://shop.test/").unwrap(),
            html: format!("<html><body>{html}</body></html>"),
        };
        for f in [
            r#"<input type="password" name="q">"#,
            r#"<input autocomplete="one-time-code">"#,
            r#"<input autocomplete="cc-number">"#,
            r#"<input name="parental-pin">"#,
            r#"<input id="otpCode">"#,
            r#"<input name="cardNumber">"#,
            r#"<input aria-label="Senha">"#,
        ] {
            assert!(secret_field(&page(f), "input", 0), "{f}");
        }
        for f in [
            r#"<input type="search" name="q" placeholder="Buscar lojas">"#,
            r#"<input name="shipping-option">"#,
            r#"<input name="spinner">"#,
        ] {
            assert!(!secret_field(&page(f), "input", 0), "{f}");
        }
    }
}
