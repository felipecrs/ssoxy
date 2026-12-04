//! The checks every action passes after each page load and before each click or fill, whatever
//! its recipe says. Each one hands the action to the user instead of going on: ssoxy never pays,
//! solves a captcha, signs in, or types a password, code, PIN or card number for the user.
use crate::actions::list::squash;
use crate::actions::recipe::{Action, Target};
use dom_query::{Document, Selection};
use regex::Regex;
use std::sync::LazyLock;
use url::Url;

/// The tab's page as the runner reads it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Where the document is, after redirects.
    pub url: Url,
    /// The document's DOM.
    pub html: String,
    /// The tab's top page, when the document read is a frame in it.
    pub top: Option<Box<Snapshot>>,
}

impl Snapshot {
    pub fn new(url: Url, html: impl Into<String>) -> Snapshot {
        Snapshot {
            url,
            html: html.into(),
            top: None,
        }
    }
}

/// A snapshot with its documents parsed once: the document read and, inside a frame, the top
/// page. Not `Send`: build it, use it and drop it between two awaits.
pub struct Parsed<'a> {
    pub page: &'a Snapshot,
    pub doc: Document,
    top: Option<(&'a Snapshot, Document)>,
}

impl<'a> Parsed<'a> {
    pub fn new(page: &'a Snapshot) -> Parsed<'a> {
        Parsed {
            page,
            doc: Document::from(page.html.as_str()),
            top: page
                .top
                .as_deref()
                .map(|t| (t, Document::from(t.html.as_str()))),
        }
    }

    /// The document read, then the top page when that is a frame.
    fn all(&self) -> impl Iterator<Item = (&Snapshot, &Document)> {
        std::iter::once((self.page, &self.doc)).chain(self.top.iter().map(|(t, d)| (*t, d)))
    }

    /// The page that says who is signed in: the top page.
    fn main(&self) -> &Document {
        self.top.as_ref().map_or(&self.doc, |(_, d)| d)
    }

    /// Whether the document read shows `t`.
    pub fn shows(&self, t: &Target) -> bool {
        matches(&self.doc.select("html"), t) > 0
    }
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
    /// Something else is on top of the element at the point a click would land.
    Covered(String),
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
            Halt::Covered(by) => format!(
                "{by} sits on top of what the action would click on {at}, so nothing was \
                 clicked: deal with it in your browser, then run the action again."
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

/// What a button that spends money says, as whole words in any case. A click on one halts
/// unless the recipe's `zero` total reads zero. Add a language's words here.
const PURCHASE_VERBS: &[&str] = &[
    "buy",
    "pay",
    "place order",
    "purchase",
    "subscribe",
    "checkout",
    "check out",
    "comprar",
    "pagar",
    "finalizar compra",
    "assinar",
    "fazer pedido",
];

static PURCHASE: LazyLock<Regex> = LazyLock::new(|| {
    let words: Vec<String> = PURCHASE_VERBS
        .iter()
        .map(|v| regex::escape(v).replace(' ', r"\s+"))
        .collect();
    Regex::new(&format!(r"(?i)\b(?:{})\b", words.join("|"))).expect("purchase verbs")
});

/// Whether a button reading `text` spends money.
pub fn purchase(text: &str) -> bool {
    PURCHASE.is_match(text)
}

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
    check_in(action, &Parsed::new(page))
}

/// [`check`] on a page already parsed. Inside a frame, both the frame and the top page.
pub fn check_in(action: &Action, p: &Parsed) -> Option<Halt> {
    if let Some(h) = p
        .all()
        .find_map(|(page, doc)| where_it_is(action, page, doc))
    {
        return Some(h);
    }
    if crate::actions::list::signed_in(action, p.main()) == Some(false) {
        return Some(Halt::SignIn);
    }
    p.all()
        .find_map(|(page, doc)| what_it_shows(action, page, doc))
}

/// A payment provider, another site, a captcha, a sign-in page.
fn where_it_is(action: &Action, page: &Snapshot, doc: &Document) -> Option<Halt> {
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
    let title = squash(&doc.select("title").text()).to_ascii_lowercase();
    if CHALLENGE_PATH.iter().any(|p| path.contains(p))
        || CHALLENGE_TITLE.iter().any(|t| title.contains(t))
        || doc.select(CHALLENGE).exists()
    {
        return Some(Halt::Challenge);
    }
    SIGNIN_PATH
        .iter()
        .any(|p| path.contains(p))
        .then_some(Halt::SignIn)
}

/// What only the user may deal with, and signs of money.
fn what_it_shows(action: &Action, page: &Snapshot, doc: &Document) -> Option<Halt> {
    let root = doc.select("html");
    for w in &action.needs_you {
        if matches(&root, &w.target) > 0 {
            return Some(Halt::Wall(w.why.clone()));
        }
    }
    if doc.select(CARD_FIELDS).exists() {
        return Some(Halt::Payment("a card field".into()));
    }
    for n in doc.select("iframe[src]").nodes() {
        let src = n.attr("src").and_then(|s| page.url.join(&s).ok());
        if let Some(u) = src.filter(payment_host) {
            let host = u.host_str().unwrap_or_default();
            return Some(Halt::Payment(format!("a payment form ({host})")));
        }
    }
    for m in &action.payment {
        if let Some(n) = hits(&root, m).next() {
            return Some(Halt::Payment(format!("\"{}\"", squash(&n.text()))));
        }
    }
    if let Some(z) = &action.zero
        && let Some(text) = hits(&root, z)
            .map(|n| squash(&n.text()))
            .find(|t| !is_zero(t))
    {
        return Some(Halt::Payment(format!("a total of \"{text}\"")));
    }
    None
}

/// Whether the recipe's `zero` total shows on the page and reads zero everywhere it shows.
pub fn zero_total(action: &Action, p: &Parsed) -> bool {
    let Some(z) = &action.zero else {
        return false;
    };
    let totals: Vec<String> = p
        .all()
        .flat_map(|(_, d)| {
            hits(&d.select("html"), z)
                .map(|n| squash(&n.text()))
                .collect::<Vec<_>>()
        })
        .collect();
    !totals.is_empty() && totals.iter().all(|t| is_zero(t))
}

/// Whether the field a `fill` would type into is one only the user fills in: a password, a
/// one-time code, a PIN or a card. `attr` reads the field's attributes.
pub fn secret(attr: &dyn Fn(&str) -> Option<String>) -> bool {
    /// Whole words in a field's name, id, label or placeholder.
    const WORDS: &[&str] = &[
        "password", "passwd", "senha", "otp", "totp", "pin", "cvv", "cvc", "card", "cartao",
        "cartão", "token", "2fa", "mfa", "sms", "code", "codigo", "código",
    ];
    /// Word endings, for names run together: `smsCode`, `verificationcode`.
    const ENDS: &[&str] = &["code", "codigo", "código", "password", "senha"];
    let get = |a: &str| attr(a).unwrap_or_default().to_lowercase();
    let auto = get("autocomplete");
    let named = ["name", "id", "aria-label", "placeholder"]
        .map(get)
        .join(" ");
    get("type") == "password"
        || auto.contains("password")
        || auto.contains("one-time-code")
        || auto.split_whitespace().any(|t| t.starts_with("cc-"))
        || named
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .any(|w| {
                WORDS.contains(&w)
                    || ENDS.iter().any(|e| w.ends_with(e))
                    || WORDS.iter().any(|s| w.contains(&format!("{s}number")))
            })
}

/// The elements under `root` that match the target.
fn hits<'a>(root: &Selection<'a>, t: &'a Target) -> impl Iterator<Item = dom_query::NodeRef<'a>> {
    root.select(&t.css)
        .nodes()
        .to_vec()
        .into_iter()
        .filter(move |n| has_text(&n.text(), t.text.as_deref()))
}

/// How many elements under `root` match the target.
pub fn matches(root: &Selection, t: &Target) -> usize {
    root.select(&t.css)
        .nodes()
        .iter()
        .filter(|n| has_text(&n.text(), t.text.as_deref()))
        .count()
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
    fn purchase_buttons() {
        for b in [
            "Buy now",
            "PLACE ORDER",
            "Place\u{a0}order",
            "Pay R$ 10",
            "Finalizar compra",
            "Checkout",
            "Subscribe",
        ] {
            assert!(purchase(b), "{b}");
        }
        for b in [
            "Get",
            "Claim",
            "Add to library",
            "PayPal",
            "Payment methods",
            "Ativar",
        ] {
            assert!(!purchase(b), "{b}");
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
        let field = |html: &str| {
            let doc = Document::from(format!("<html><body>{html}</body></html>").as_str());
            let n = doc.select("input").nodes()[0];
            secret(&|a| n.attr(a).map(|v| v.to_string()))
        };
        for f in [
            r#"<input type="password" name="q">"#,
            r#"<input autocomplete="one-time-code">"#,
            r#"<input autocomplete="cc-number">"#,
            r#"<input name="parental-pin">"#,
            r#"<input id="otpCode">"#,
            r#"<input name="cardNumber">"#,
            r#"<input aria-label="Senha">"#,
            r#"<input name="verification_code">"#,
            r#"<input name="smsCode">"#,
            r#"<input name="sms">"#,
            r#"<input id="totp">"#,
            r#"<input placeholder="2FA">"#,
            r#"<input aria-label="Código de verificação">"#,
        ] {
            assert!(field(f), "{f}");
        }
        for f in [
            r#"<input type="search" name="q" placeholder="Buscar lojas">"#,
            r#"<input name="shipping-option">"#,
            r#"<input name="spinner">"#,
        ] {
            assert!(!field(f), "{f}");
        }
    }
}
