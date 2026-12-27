//! The stable codes of a failure, for an agent or a script to branch on instead of parsing a
//! sentence. Every command that prints data reports them in `--json` (ADR 0038), `ssoxy web` in
//! every tool result too; the list is documented at
//! <https://ssoxy.felipecrs.com/web/errors/>, and a test keeps that page and this enum in
//! step.
use serde::Serialize;

/// What kind of failure. Each variant is a snake_case string in JSON. A code is never reused for
/// something else; a new kind of failure gets a new one.
// The variants carry no doc comments: schemars would list them as `oneOf` choices, whose
// descriptions the tools' schemas drop, and [`Code::about`] says it all in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NeedsUser,
    RateLimited,
    HttpStatus,
    Unfinished,
    TimedOut,
    EmptyPage,
    SiteNotAllowed,
    NotPermitted,
    ExtensionNotConnected,
    ExtensionRequired,
    WrongTool,
    InvalidInput,
    NotFound,
    Unsupported,
    Declined,
    Other,
}

/// Why a [`Code::NeedsUser`] failure needs the user, to say to them. Each is a snake_case string
/// in JSON, in the error's `reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Captcha,
    SignIn,
    Consent,
    Subscription,
}

impl Reason {
    /// Every reason, in the order the docs list them.
    pub const ALL: [Reason; 4] = [
        Reason::Captcha,
        Reason::SignIn,
        Reason::Consent,
        Reason::Subscription,
    ];

    /// The reason as JSON writes it: `sign_in`.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Captcha => "captcha",
            Reason::SignIn => "sign_in",
            Reason::Consent => "consent",
            Reason::Subscription => "subscription",
        }
    }

    /// What it means, in a sentence: the docs' table says it.
    pub fn about(self) -> &'static str {
        match self {
            Reason::Captcha => "The site showed a captcha or bot check. ssoxy never answers one.",
            Reason::SignIn => "The site sent the browser to a sign-in page.",
            Reason::Consent => "The site asks for cookie consent first, which ssoxy never answers.",
            Reason::Subscription => {
                "The site shows this page only to its paying subscribers, and the account signed in there isn't one."
            }
        }
    }
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The exit code of a command that was nothing more than usage wrong: clap's own.
pub const EXIT_USAGE: u8 = 2;
/// The exit code when ssoxy itself failed, or a site or the browser it reads through did.
pub const EXIT_FAILED: u8 = 70;
/// The exit code when the answer is partial, the user has to act, or they said no.
pub const EXIT_USER: u8 = 1;

impl Code {
    /// Every code, in the order the docs list them.
    pub const ALL: [Code; 16] = [
        Code::NeedsUser,
        Code::RateLimited,
        Code::HttpStatus,
        Code::Unfinished,
        Code::TimedOut,
        Code::EmptyPage,
        Code::SiteNotAllowed,
        Code::NotPermitted,
        Code::ExtensionNotConnected,
        Code::ExtensionRequired,
        Code::WrongTool,
        Code::InvalidInput,
        Code::NotFound,
        Code::Unsupported,
        Code::Declined,
        Code::Other,
    ];

    /// The code as JSON writes it: `site_not_allowed`.
    pub fn as_str(self) -> &'static str {
        match self {
            Code::NeedsUser => "needs_user",
            Code::RateLimited => "rate_limited",
            Code::HttpStatus => "http_status",
            Code::Unfinished => "unfinished",
            Code::TimedOut => "timed_out",
            Code::EmptyPage => "empty_page",
            Code::SiteNotAllowed => "site_not_allowed",
            Code::NotPermitted => "not_permitted",
            Code::ExtensionNotConnected => "extension_not_connected",
            Code::ExtensionRequired => "extension_required",
            Code::WrongTool => "wrong_tool",
            Code::InvalidInput => "invalid_input",
            Code::NotFound => "not_found",
            Code::Unsupported => "unsupported",
            Code::Declined => "declined",
            Code::Other => "other",
        }
    }

    /// What it means, in a sentence: the docs' table and the tools' descriptions say it.
    pub fn about(self) -> &'static str {
        match self {
            Code::NeedsUser => {
                "Only the user can go on: answer a captcha, sign in, answer a consent page or subscribe. `reason` says which, and `host` where. ssoxy never does it for them, and never looks for another way on its own."
            }
            Code::RateLimited => "The site asked ssoxy to slow down (HTTP 429, or its own page).",
            Code::HttpStatus => {
                "The site refused or failed to serve the page; `status` is the HTTP status."
            }
            Code::Unfinished => {
                "The page didn't finish loading what ssoxy waits for, a chain of redirects through other sites ran for five minutes, or the user's answer to a confirmation never came."
            }
            Code::TimedOut => {
                "A page read got no answer in time: the tab stayed busy or frozen, the extension said nothing, or an MCP tool call ran out of time. ssoxy doesn't read it again by itself."
            }
            Code::EmptyPage => {
                "The page loaded and showed no text: it may not have finished, or be a bot check ssoxy doesn't know."
            }
            Code::SiteNotAllowed => {
                "The user hasn't allowed this site: in the ssoxy extension, so the browser won't let ssoxy read it, or in `allow` in ssoxy's config file, so ssoxy won't use their session there."
            }
            Code::NotPermitted => {
                "`limits` in ssoxy's config file narrows what the user's session does on this site: the method or the path isn't one it takes, or it is an action, which ssoxy runs on no narrowed site."
            }
            Code::ExtensionNotConnected => {
                "ssoxy can't reach the ssoxy extension in the user's browser: the browser is closed, the extension missing or old, or the choice of browser is open."
            }
            Code::ExtensionRequired => {
                "This site loads only in the user's own browser through the extension, and ssoxy's config has its own browser load pages."
            }
            Code::WrongTool => "Another tool reads this site; `agent` names the call.",
            Code::InvalidInput => "An argument is wrong; `message` says which.",
            Code::NotFound => "There is nothing at that address, or the site lists nothing for it.",
            Code::Unsupported => {
                "ssoxy can't read this page or this kind of site, or run an action in the user's browser yet."
            }
            Code::Declined => {
                "The user was asked and said no, or nobody could be asked: nothing was changed."
            }
            Code::Other => "Any other failure; `message` has its text.",
        }
    }

    /// The exit code of a command that failed with this code (ADR 0038). A class, not one per
    /// code: `run` passes its child's code through, so per-code values would collide with it.
    /// 1 when the user has to act (a sign-in, a site to allow) or said no, 2 for wrong arguments, 70 for
    /// everything else.
    pub fn exit_code(self) -> u8 {
        match self {
            Code::NeedsUser | Code::Declined | Code::SiteNotAllowed | Code::NotPermitted => {
                EXIT_USER
            }
            Code::InvalidInput => EXIT_USAGE,
            _ => EXIT_FAILED,
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_listed_once_and_named_as_json_writes_it() {
        let mut names = std::collections::HashSet::new();
        for code in Code::ALL {
            let json = serde_json::to_value(code).unwrap();
            assert_eq!(json, code.as_str());
            assert!(names.insert(code.as_str()), "{code} is listed twice");
            assert!(!code.about().is_empty());
        }
        // Adding a variant without listing it fails here, as the match has no wildcard.
        let counted = |c: Code| match c {
            Code::NeedsUser
            | Code::RateLimited
            | Code::HttpStatus
            | Code::Unfinished
            | Code::TimedOut
            | Code::EmptyPage
            | Code::SiteNotAllowed
            | Code::NotPermitted
            | Code::ExtensionNotConnected
            | Code::ExtensionRequired
            | Code::WrongTool
            | Code::InvalidInput
            | Code::NotFound
            | Code::Unsupported
            | Code::Declined
            | Code::Other => 1,
        };
        assert_eq!(
            Code::ALL.iter().map(|c| counted(*c)).sum::<usize>(),
            Code::ALL.len()
        );
        for reason in Reason::ALL {
            assert_eq!(serde_json::to_value(reason).unwrap(), reason.as_str());
            assert!(!reason.about().is_empty());
        }
    }

    #[test]
    fn exit_codes_are_classes() {
        assert_eq!(Code::NeedsUser.exit_code(), 1);
        assert_eq!(Code::Declined.exit_code(), 1);
        assert_eq!(Code::InvalidInput.exit_code(), 2);
        for code in Code::ALL {
            assert!(matches!(code.exit_code(), 1 | 2 | 70), "{code}");
        }
        // The site isn't allowed yet: the user's to fix, as a sign-in is (ADR 0040).
        assert_eq!(Code::SiteNotAllowed.exit_code(), 1);
    }

    fn page(name: &str) -> String {
        let page = format!(
            "{}/../../site/src/content/docs/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(page).unwrap()
    }

    #[test]
    fn the_docs_list_every_code_and_reason_once() {
        let page = page("web/errors.md");
        for code in Code::ALL {
            let row = format!("| `{code}` |");
            assert_eq!(page.matches(&row).count(), 1, "errors.md lists {code}");
        }
        for reason in Reason::ALL {
            let row = format!("| `{reason}` |");
            assert_eq!(page.matches(&row).count(), 1, "errors.md lists {reason}");
        }
    }

    #[test]
    fn the_exit_codes_page_names_every_exit_code() {
        let page = page("reference/exit-codes.md");
        for code in [EXIT_USER, EXIT_USAGE, EXIT_FAILED] {
            assert!(
                page.contains(&format!("| `{code}` |")),
                "exit-codes.md: {code}"
            );
        }
    }
}
