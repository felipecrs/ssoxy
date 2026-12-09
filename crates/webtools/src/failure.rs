//! Why a tool, or one store, gave no answer: one object for every failure, with a stable code to
//! branch on, what the agent can do now, and what to ask the user.
use crate::page::Refusal;
use serde::Serialize;

/// A failure, as every tool reports it: the `error` of a tool's answer, and of a store in
/// `search_products`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Failure {
    pub code: Code,
    /// The site that failed, by host, when one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// What happened.
    pub message: String,
    /// The HTTP status, with `http_status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Don't ask this site again for this many seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u64>,
    /// What to do now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// What to ask the user, when only they can change the answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// What kind of failure, to branch on: `captcha`, `sign_in` or `consent` (a page that needs the
/// user), `subscription` (a page for the site's paying subscribers), `rate_limited`,
/// `http_status` (in `status`), `unfinished` (the page didn't finish loading), `not_allowed`
/// (ssoxy won't load it), `browser_unreachable` (the user's browser),
/// `wrong_tool` (`agent` names the call), `invalid_input` (`message` says which), `not_found`,
/// `unsupported` (ssoxy can't read it) or `other`.
// The variants carry no doc comments: schemars would list them as `oneOf` choices, whose
// descriptions `mcp::lean` drops, and this doc says it all in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Captcha,
    SignIn,
    Subscription,
    Consent,
    RateLimited,
    HttpStatus,
    Unfinished,
    NotAllowed,
    BrowserUnreachable,
    WrongTool,
    InvalidInput,
    NotFound,
    Unsupported,
    Other,
}

impl Failure {
    /// A failure of `code` with only its `message`.
    pub fn new(code: Code, message: impl Into<String>) -> Failure {
        Failure {
            code,
            site: None,
            message: message.into(),
            status: None,
            retry_after_s: None,
            agent: None,
            user: None,
        }
    }

    pub fn site(mut self, site: impl Into<String>) -> Failure {
        self.site = Some(site.into());
        self
    }

    pub fn agent(mut self, text: impl Into<String>) -> Failure {
        self.agent = Some(text.into());
        self
    }

    pub fn user(mut self, text: impl Into<String>) -> Failure {
        self.user = Some(text.into());
        self
    }

    /// `error` as a failure: the [`Failure`] or [`Refusal`] in its chain, with the context
    /// around it before its message, else [`Code::Other`] with its text.
    pub fn of(error: &anyhow::Error) -> Failure {
        let mut context = Vec::new();
        for cause in error.chain() {
            let found = match cause.downcast_ref::<Failure>() {
                Some(f) => Some(f.clone()),
                None => cause.downcast_ref::<Refusal>().map(Failure::from),
            };
            if let Some(mut f) = found {
                if !context.is_empty() {
                    context.push(f.message);
                    f.message = context.join(": ");
                }
                return f;
            }
            context.push(cause.to_string());
        }
        Failure::new(Code::Other, format!("{error:#}"))
    }
}

/// How `agent` points at `user` in the structured answer, which plain text says in place.
const SEE_USER: &str = "Ask the user (see `user`)";

/// The message, what to ask and what else to do, as sentences: the command line's error, and
/// each engine's line in `search`'s.
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&stop(&self.message))?;
        let agent = self.agent.as_deref();
        let rest = match (&self.user, agent.and_then(|a| a.strip_prefix(SEE_USER))) {
            (Some(_), Some(rest)) => rest.trim_start_matches([',', ';', ' ']),
            _ => agent.unwrap_or_default(),
        };
        if let Some(u) = &self.user {
            write!(f, " Ask the user: {}", stop(u))?;
        }
        if !rest.is_empty() {
            write!(f, " {}", stop(&sentence(rest)))?;
        }
        Ok(())
    }
}

/// `text` ending as a sentence does.
fn stop(text: &str) -> String {
    match text.trim_end().ends_with(['.', '?', '!']) {
        true => text.trim_end().to_owned(),
        false => format!("{}.", text.trim_end()),
    }
}

impl std::error::Error for Failure {}

/// `text` with a capital first letter, as a sentence of its own: a `user` text, told to the user.
pub(crate) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// How long to leave a site alone after it showed a captcha.
pub const CAPTCHA_WAIT_S: u64 = 300;
/// After a rate limit.
pub const RATE_LIMIT_WAIT_S: u64 = 60;
/// After a page that didn't finish.
pub const UNFINISHED_WAIT_S: u64 = 10;

impl From<&Refusal> for Failure {
    fn from(r: &Refusal) -> Failure {
        let short = crate::page::short;
        // Signing in or answering a consent page is the user's to do, in their own browser
        // first: ssoxy uses it for sites that need it. How to do it in ssoxy's own profile
        // depends on who runs ssoxy: `tools` says.
        let ask = format!("{SEE_USER}, or use another source.");
        let site = r.site();
        let mut f = match r {
            Refusal::Challenge { url, by, .. } => Failure {
                retry_after_s: Some(CAPTCHA_WAIT_S),
                ..Failure::new(
                    Code::Captcha,
                    format!(
                        "{site} showed a captcha or bot check ({}, by its {by}). ssoxy does not \
                         solve them.",
                        short(url)
                    ),
                )
                .agent(format!(
                    "Don't retry {site} for {} minutes: use another source.",
                    CAPTCHA_WAIT_S / 60
                ))
            },
            Refusal::Consent { url, .. } => Failure::new(
                Code::Consent,
                format!(
                    "{site} asks for cookie consent first ({}), which ssoxy does not answer for \
                     the user.",
                    short(url)
                ),
            )
            .agent(ask.clone())
            .user(format!(
                "answer {site}'s cookie-consent page in your own browser."
            )),
            Refusal::RateLimited { .. } => Failure {
                retry_after_s: Some(RATE_LIMIT_WAIT_S),
                ..Failure::new(
                    Code::RateLimited,
                    format!("{site} asked ssoxy to slow down (rate limit)."),
                )
                .agent(format!(
                    "Wait {RATE_LIMIT_WAIT_S} seconds before the next request to {site}, or use \
                     another source."
                ))
            },
            Refusal::Denied { status, .. } => Failure {
                status: Some(*status),
                ..Failure::new(
                    Code::HttpStatus,
                    format!(
                        "{site} refused the request (HTTP {status}) and showed no page. Sites do \
                         that to turn automated browsers away, not only to ask for a sign-in."
                    ),
                )
                .agent("Use another source.")
            },
            Refusal::SignIn { url, .. } => Failure::new(
                Code::SignIn,
                format!(
                    "{site} sent the browser to a sign-in page ({}).",
                    short(url)
                ),
            )
            .agent(ask)
            .user(format!("sign in to {site} in your own browser.")),
            Refusal::Subscription { url, .. } => Failure::new(
                Code::Subscription,
                format!(
                    "{site} shows this page ({}) only to its paying subscribers, and the account \
                     signed in there isn't one.",
                    short(url)
                ),
            )
            .agent("Use another source, or ask the user whether they subscribe to it.")
            .user(format!(
                "subscribe to {site}'s paid plan, or sign in there with the account that has it, \
                 in your own browser."
            )),
            Refusal::Unfinished { url, wait, .. } => {
                let short = short(url);
                let what = match wait {
                    Some(wait) => format!(
                        "{site}'s page ({short}) showed none of what ssoxy waits for there \
                         ({wait:?}) when it was read, and nothing of its own"
                    ),
                    None => format!(
                        "{site}'s page ({short}) came without the data ssoxy reads its results \
                         from"
                    ),
                };
                Failure {
                    retry_after_s: Some(UNFINISHED_WAIT_S),
                    ..Failure::new(
                        Code::Unfinished,
                        format!(
                            "{what}, so it may not have finished loading: a page in a background \
                             tab can stall."
                        ),
                    )
                    .agent("Try again in a moment, or use another source.")
                }
            }
            Refusal::TooLong { url, .. } => Failure::new(
                Code::Unsupported,
                format!(
                    "{site}'s page ({}) holds more script than ssoxy reads looking for the data \
                     its results come from ({} MB), and the data wasn't in what it read.",
                    short(url),
                    crate::embedded::BUDGET >> 20
                ),
            )
            .agent("Use another source."),
        };
        f.site = Some(site.to_owned());
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn plain_text_reads_as_sentences() {
        let f = Failure::new(Code::InvalidInput, "`query` is empty").agent("Call again");
        assert_eq!(f.to_string(), "`query` is empty. Call again.");
        let f = Failure::from(&Refusal::SignIn {
            site: "shop.test".into(),
            url: "https://shop.test/login".into(),
        });
        let text = f.to_string();
        assert!(!text.contains("`user`"), "{text}");
        assert_eq!(text.matches("Ask the user").count(), 1, "{text}");
        assert!(
            text.ends_with("in your own browser. Or use another source."),
            "{text}"
        );
    }

    #[test]
    fn a_refusal_keeps_its_code_and_site_under_context() {
        let r = Refusal::RateLimited {
            site: "shop.test".into(),
        };
        let e = Err::<(), _>(r).context("reading shop.test's results page 2");
        let f = Failure::of(&e.unwrap_err());
        assert_eq!(f.code, Code::RateLimited);
        assert_eq!(f.site.as_deref(), Some("shop.test"));
        assert_eq!(f.retry_after_s, Some(60));
        assert!(
            f.message
                .starts_with("reading shop.test's results page 2: shop.test asked"),
            "{f:?}"
        );
        let json = serde_json::to_value(&f).unwrap();
        assert_eq!(json["code"], "rate_limited");
        // Any other error is `other`, with its text.
        let f = Failure::of(&anyhow::anyhow!("boom"));
        assert_eq!((f.code, f.message.as_str()), (Code::Other, "boom"));
    }
}
