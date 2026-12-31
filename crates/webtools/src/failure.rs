//! Why a tool, or one store, gave no answer: one object for every failure, with a stable code to
//! branch on, what the agent can do now, and what to ask the user.
use crate::page::Refusal;
use serde::Serialize;
use ssoxy_extension::Computer;

/// A failure, as every tool reports it: the `error` of a tool's answer, and of a store in
/// `search_products`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Failure {
    pub code: Code,
    /// With `needs_user`: what the user has to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// The host that failed, when one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// With `site_not_allowed`: the refusal was for a site that `host` sent the browser on to,
    /// which the browser doesn't name, so `host` itself is not what to allow (ADR 0049).
    #[serde(default, skip_serializing_if = "is_false")]
    pub hop: bool,
    /// What happened.
    pub message: String,
    /// The HTTP status, with `http_status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Don't ask this site again for this many seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u32>,
    /// What to do now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// What to ask the user, when only they can change the answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// How the page was loaded, on a failure of a load: the method and the browser it went wrong
    /// in. Boxed: a failure is returned everywhere, and this one is rare.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<Box<crate::tools::Loaded>>,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// A failure with what its call noted before it failed. The answer says the notes as its
/// `warnings`, next to the `error`, not in it.
#[derive(Debug)]
struct Noted {
    failure: Failure,
    warnings: Vec<String>,
}

impl std::fmt::Display for Noted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.failure.fmt(f)
    }
}

impl std::error::Error for Noted {}

/// What kind of failure, to branch on: the list is at <https://ssoxy.felipecrs.com/web/errors/>.
pub use ssoxy_core::code::{Code, Reason};

impl Failure {
    /// `error` as a failure that carries the `warnings` its call noted before it failed.
    pub fn with_warnings(error: &anyhow::Error, warnings: Vec<String>) -> anyhow::Error {
        let failure = Failure::of(error);
        Noted { failure, warnings }.into()
    }

    /// What the call noted before `error`: the `warnings` of its answer.
    pub fn warnings_of(error: &anyhow::Error) -> Vec<String> {
        let noted = error.chain().find_map(|c| c.downcast_ref::<Noted>());
        noted.map(|n| n.warnings.clone()).unwrap_or_default()
    }

    /// A failure of `code` with only its `message`.
    pub fn new(code: Code, message: impl Into<String>) -> Failure {
        Failure {
            code,
            reason: None,
            host: None,
            hop: false,
            message: message.into(),
            status: None,
            retry_after_s: None,
            agent: None,
            user: None,
            via: None,
        }
    }

    pub fn host(mut self, host: impl Into<String>) -> Failure {
        self.host = Some(host.into());
        self
    }

    /// A page read that got no answer in time, which may work for this source alone.
    pub fn timed_out(message: impl Into<String>) -> Failure {
        Failure {
            retry_after_s: Some(UNFINISHED_WAIT_S),
            ..Failure::new(Code::TimedOut, message).agent(
                "Call again after `retry_after_s` for this source alone, so fewer tabs load at \
                 once, or use another source.",
            )
        }
    }

    /// With what ssoxy saw of the computer (ADR 0107), when something stands out. A locked
    /// session or a display off means nobody is looking: a page load that timed out is then the
    /// user's to wait for, not to try again.
    pub fn seeing(mut self, computer: Option<Computer>) -> Failure {
        let Some((computer, said)) = computer.and_then(|c| Some((c, c.notable()?))) else {
            return self;
        };
        self.message = format!("{} What ssoxy sees: {said}.", stop(&self.message));
        if self.code == Code::TimedOut && computer.away() {
            self.retry_after_s = None;
            self.agent = Some(format!(
                "{SEE_USER}, then call again. Don't try again or switch sources before they \
                 answer: nobody seems to be at the computer."
            ));
            self.user = Some(
                "a page didn't load in time, and nobody seemed to be at your computer: unlock it \
                 or wake its screen, then ask again."
                    .to_owned(),
            );
        }
        self
    }

    /// Marks the refusal as one for a site `host` sent the browser on to.
    pub fn hop(mut self) -> Failure {
        self.hop = true;
        self
    }

    /// A failure that needs the user, for `reason`.
    pub fn needs_user(reason: Reason, message: impl Into<String>) -> Failure {
        Failure {
            reason: Some(reason),
            ..Failure::new(Code::NeedsUser, message)
        }
    }

    pub fn agent(mut self, text: impl Into<String>) -> Failure {
        self.agent = Some(text.into());
        self
    }

    pub fn user(mut self, text: impl Into<String>) -> Failure {
        self.user = Some(text.into());
        self
    }

    /// Without `via`, for a failure inside an answer that has one of its own.
    pub fn without_via(self) -> Failure {
        Failure { via: None, ..self }
    }

    /// A page at `url` that loaded and showed no text, under `title` when it had one: no check ssoxy
    /// knows, and nothing a reader could read. Its scripts may not have finished, unless it is
    /// not a web page (`content_type`: an image, say), which never has text: no reason to try
    /// again.
    pub fn empty(url: &str, title: &str, content_type: &str) -> Failure {
        let short = crate::page::short(url);
        let mime = content_type.split(';').next().unwrap_or_default().trim();
        if !(mime.is_empty() || mime.eq_ignore_ascii_case("text/html") || mime.contains("xhtml")) {
            return Failure::new(
                Code::Unsupported,
                format!("{short} is {mime} content, which has no text for ssoxy web to read"),
            )
            .agent("Save the file with `download`, or use another source.");
        }
        let named = match title.trim().is_empty() {
            true => String::new(),
            false => format!(" under the title {:?}", crate::page::line(title, 80)),
        };
        Failure {
            retry_after_s: Some(UNFINISHED_WAIT_S),
            ..Failure::new(
                Code::EmptyPage,
                format!(
                    "{short} loaded{named} but showed no text. It may not have finished loading \
                     (a page that builds itself with script), be a bot check ssoxy doesn't \
                     recognize, or hold only images or a file."
                ),
            )
            .agent("Try again in a moment, or use another source.")
            .user(format!(
                "open {short} in your own browser and see whether it shows the page, or a check \
                 to answer there."
            ))
        }
    }

    /// `error` as a failure: the [`Failure`] or [`Refusal`] in its chain, with the context
    /// around it before its message, else [`Code::Other`] with its text.
    pub fn of(error: &anyhow::Error) -> Failure {
        let mut context = Vec::new();
        for cause in error.chain() {
            let found = match cause.downcast_ref::<Failure>() {
                Some(f) => Some(f.clone()),
                None => (cause.downcast_ref::<Noted>().map(|n| n.failure.clone()))
                    .or_else(|| {
                        cause
                            .downcast_ref::<crate::browser::Hop>()
                            .map(|h| Failure {
                                hop: true,
                                ..h.0.clone()
                            })
                    })
                    .or_else(|| {
                        cause
                            .downcast_ref::<crate::browser::Unread>()
                            .map(|u| u.0.clone())
                    })
                    .or_else(|| cause.downcast_ref::<Refusal>().map(Failure::from))
                    .or_else(|| {
                        let usage = cause.downcast_ref::<ssoxy_core::output::Usage>()?;
                        Some(Failure::new(Code::InvalidInput, usage.0.clone()))
                    })
                    .or_else(|| not_allowed(cause))
                    .or_else(|| no_answer(cause)),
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

    /// `error` as a command ends with it: the `error` object as [`crate::tools::netted`] cuts
    /// it, what a person reads on stderr, and the exit code of its [`Code`].
    pub fn report(error: &anyhow::Error) -> ssoxy_core::output::Report {
        let f = Failure::of(error);
        let text = match f.code {
            // An error with no code of its own says what it says, as it was written.
            Code::Other => format!("{error:#}"),
            _ => f.to_string(),
        };
        ssoxy_core::output::Report {
            error: crate::tools::netted(&f).unwrap_or_default(),
            warnings: (Failure::warnings_of(error).iter())
                .map(|w| crate::printable(&crate::tools::netted_lines(w)))
                .collect(),
            text: crate::printable(&crate::tools::netted_lines(&text)),
            code: f.code.exit_code(),
        }
    }
}

/// What a failure says first when the extension refused a site: `ssoxy mcp` reads it back from
/// a `ssoxy request` it ran, to tell this stop from the allow list's.
pub(crate) const EXTENSION_REFUSED: &str =
    "the user hasn't allowed the site in the ssoxy extension";

/// `cause` as a failure when it is a refusal of a site the user hasn't allowed, by ssoxy's own
/// `allow` list or by the extension (ADR 0040), or of a request their `limits` don't permit (ADR
/// 0092). Either is the user's to change, so a command exits 1 for it, as for a sign-in.
fn not_allowed(cause: &(dyn std::error::Error + 'static)) -> Option<Failure> {
    if let Some(n) = cause.downcast_ref::<ssoxy_core::allow::NotAllowed>() {
        let host = &n.host;
        let message = format!(
            "{host} {} {}, so ssoxy won't use your session there",
            ssoxy_core::allow::NOT_IN_ALLOW,
            n.file.display()
        );
        return Some(
            Failure::new(Code::SiteNotAllowed, message)
                .host(host)
                .agent("Ask the user (see `user`); don't change ssoxy's config yourself. Or use another source.")
                .user(format!(
                    "should ssoxy use your browser session for {host}? If so, run `{}`",
                    ssoxy_core::allow::add_command(host)
                )),
        );
    }
    if let Some(n) = cause.downcast_ref::<ssoxy_core::limits::NotPermitted>() {
        let message = format!(
            "`limits` in {} narrows {}: {}",
            n.file.display(),
            n.host,
            n.why
        );
        return Some(
            Failure::new(Code::NotPermitted, message)
                .host(&n.host)
                .agent(
                    "Tell the user (see `user`); don't change ssoxy's config or try another way.",
                )
                .user(format!(
                    "your `limits` keep ssoxy from that on {}: widen them in the config file if \
                     it should be possible",
                    n.host
                )),
        );
    }
    let n = cause.downcast_ref::<ssoxy_extension::NotAllowed>()?;
    Some(
        Failure::new(Code::SiteNotAllowed, EXTENSION_REFUSED)
            .agent("Ask the user (see `user`) to allow it, then call again, or use another source.")
            .user(n.0.clone()),
    )
}

/// What `background.js` says when a script in a tab ran out of time, or the tab was frozen. Every
/// released extension answers both as a plain `read_failed`, with no code of its own, so its words
/// are the only mark.
const TAB_STALLED: [&str; 2] = ["the tab didn't answer in time", "the tab is frozen"];

/// `cause` as a failure when a step in the user's browser got no answer in time. An action's step
/// whose answer was lost (ADR 0043) may have been done, and the run it started has been told to
/// end. A page read, which changes nothing, is `timed_out` when the tab stalled or nothing came
/// back in time.
fn no_answer(cause: &(dyn std::error::Error + 'static)) -> Option<Failure> {
    // ssoxy's own browser left a command unanswered: nothing of the computer to add (ADR 0107).
    if cause.downcast_ref::<ssoxy_cdp::Stop>() == Some(&ssoxy_cdp::Stop::TimedOut) {
        return Some(Failure::timed_out(cause.to_string()));
    }
    let lost = cause.downcast_ref::<ssoxy_extension::ExtensionFailed>()?;
    let silent = lost.code == ssoxy_extension::code::NO_ANSWER;
    if silent && lost.what == "act" {
        let f = Failure::new(
            Code::ExtensionNotConnected,
            format!(
                "the ssoxy extension did not answer when asked to {} ({})",
                lost.what, lost.message
            ),
        )
        .agent("Ask the user (see `user`) to check the browser, then call again.")
        .user("is your browser still open and responding, with the ssoxy extension on?");
        return Some(f.seeing(lost.computer));
    }
    // `no_answer` also covers a host that died or hung up (`ssoxy_extension`'s `lost`): only the
    // words of a timeout say "did not answer".
    let late = silent && lost.message.contains("did not answer");
    let stalled =
        lost.code == "read_failed" && TAB_STALLED.iter().any(|said| lost.message.contains(said));
    (lost.what == "read the page" && (late || stalled))
        .then(|| Failure::timed_out(lost.to_string()).seeing(lost.computer))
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
pub const CAPTCHA_WAIT_S: u32 = 300;
/// After a rate limit.
pub const RATE_LIMIT_WAIT_S: u32 = 60;
/// After a page that didn't finish, or a read that got no answer in time.
pub const UNFINISHED_WAIT_S: u32 = 10;

impl From<&Refusal> for Failure {
    fn from(r: &Refusal) -> Failure {
        let short = crate::page::short;
        // Signing in or answering a consent page is the user's to do, in their own browser
        // first: ssoxy uses it for sites that need it. How to do it in ssoxy's own profile
        // depends on who runs ssoxy: `tools` says.
        let ask = format!("{SEE_USER}, then call again, or use another source.");
        let site = r.site();
        let mut f = match r {
            Refusal::Challenge { url, by, .. } => Failure {
                retry_after_s: Some(CAPTCHA_WAIT_S),
                ..Failure::needs_user(
                    Reason::Captcha,
                    format!(
                        "{site} showed a captcha or bot check ({}, by its {by}). ssoxy does not \
                         solve them, and looks for no other way around one.",
                        short(url)
                    ),
                )
                .agent(format!(
                    "{SEE_USER}, then call again. If they don't answer it, leave {site} alone \
                     for {CAPTCHA_WAIT_S} seconds (`retry_after_s`)."
                ))
                .user(format!(
                    "open {site} in your own browser and answer its captcha or bot check."
                ))
            },
            Refusal::Consent { url, .. } => Failure::needs_user(
                Reason::Consent,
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
            Refusal::SignIn { url, .. } => Failure::needs_user(
                Reason::SignIn,
                format!(
                    "{site} sent the browser to a sign-in page ({}).",
                    short(url)
                ),
            )
            .agent(ask)
            .user(format!("sign in to {site} in your own browser.")),
            Refusal::Subscription { url, .. } => Failure::needs_user(
                Reason::Subscription,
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
        f.host = Some(site.to_owned());
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn a_command_ssoxys_own_browser_never_answers_is_timed_out() {
        let e = anyhow::Error::from(ssoxy_cdp::Stop::TimedOut).context("loading the page");
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::TimedOut, "{f}");
        assert!(f.message.contains("did not answer in time"), "{f}");
    }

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
            text.ends_with("in your own browser. Then call again, or use another source."),
            "{text}"
        );
    }

    /// A site the user hasn't allowed, by `allow` or by the extension, is `site_not_allowed`, which
    /// is the user's to fix: a command exits 1 (ADR 0038), whatever it says around the refusal.
    #[test]
    fn a_site_the_user_has_not_allowed_is_site_not_allowed_and_exits_1() {
        let ours = ssoxy_core::allow::NotAllowed {
            host: "app.test".into(),
            file: "config.jsonc".into(),
        };
        let e = anyhow::Error::from(ours).context("reading the session");
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::SiteNotAllowed);
        assert_eq!(f.host.as_deref(), Some("app.test"));
        assert!(
            f.user
                .as_deref()
                .unwrap()
                .contains("ssoxy allow add app.test")
        );
        let report = Failure::report(&e);
        assert_eq!(report.code, 1);
        assert!(
            report.text.contains("ssoxy allow add app.test"),
            "{}",
            report.text
        );
        assert_eq!(report.error["code"], "site_not_allowed");

        let theirs = ssoxy_extension::NotAllowed("click Allow in the extension".into());
        let f = Failure::of(&anyhow::Error::from(theirs));
        assert_eq!(f.code, Code::SiteNotAllowed);
        assert_eq!(f.user.as_deref(), Some("click Allow in the extension"));
        assert_eq!(f.code.exit_code(), 1);
    }

    /// `hop` is a field of its own, written only when set, and it survives the context around it.
    #[test]
    fn a_refused_hop_is_marked_and_a_plain_refusal_is_not() {
        let plain = Failure::new(Code::SiteNotAllowed, "x").host("a.test");
        assert!(!plain.hop);
        assert!(serde_json::to_value(&plain).unwrap().get("hop").is_none());
        let hop = plain.hop();
        assert_eq!(serde_json::to_value(&hop).unwrap()["hop"], true);
        let e = anyhow::Error::from(crate::browser::Hop(hop)).context("loading");
        assert!(Failure::of(&e).hop);
    }

    /// A timed-out read says what ssoxy saw, and waits for the user when nobody is there: not
    /// for a busy computer alone, and not at all when nothing stands out.
    #[test]
    fn a_timed_out_read_says_what_was_seen_and_waits_for_an_absent_user() {
        let plain = Failure::timed_out("late");
        let seeing = |computer| Failure::timed_out("late").seeing(Some(computer));
        assert_eq!(Failure::timed_out("late").seeing(None), plain);
        assert_eq!(seeing(Computer::default()), plain);
        let busy = seeing(Computer {
            cpu_percent: Some(100),
            ..Computer::default()
        });
        assert_eq!(busy.message, "late. What ssoxy sees: the CPU 100% busy.");
        assert_eq!((busy.retry_after_s, &busy.agent), (Some(10), &plain.agent));
        let locked = seeing(Computer {
            locked: Some(true),
            ..Computer::default()
        });
        assert_eq!(locked.retry_after_s, None);
        let text = locked.to_string();
        assert!(
            text.starts_with("late. What ssoxy sees: the session is locked. Ask the user: ")
                && text.contains("Then call again. Don't try again or switch sources"),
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
        assert_eq!(f.host.as_deref(), Some("shop.test"));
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
