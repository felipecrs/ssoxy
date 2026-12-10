//! The stable codes of a failure, for an agent or a script to branch on instead of parsing a
//! sentence. `ssoxy web` reports them in every tool result and in `--json`; the list is
//! documented at <https://ssoxy.felipecrs.com/web/errors/>, and a test keeps that page and
//! this enum in step.
use serde::Serialize;

/// What kind of failure. Each variant is a snake_case string in JSON. A code is never reused for
/// something else; a new kind of failure gets a new one.
// The variants carry no doc comments: schemars would list them as `oneOf` choices, whose
// descriptions the tools' schemas drop, and [`Code::about`] says it all in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Captcha,
    SignIn,
    Subscription,
    Consent,
    RateLimited,
    HttpStatus,
    Unfinished,
    EmptyPage,
    SiteNotAllowed,
    ExtensionNotConnected,
    ExtensionRequired,
    WrongTool,
    InvalidInput,
    NotFound,
    Unsupported,
    Other,
}

impl Code {
    /// Every code, in the order the docs list them.
    pub const ALL: [Code; 16] = [
        Code::Captcha,
        Code::SignIn,
        Code::Subscription,
        Code::Consent,
        Code::RateLimited,
        Code::HttpStatus,
        Code::Unfinished,
        Code::EmptyPage,
        Code::SiteNotAllowed,
        Code::ExtensionNotConnected,
        Code::ExtensionRequired,
        Code::WrongTool,
        Code::InvalidInput,
        Code::NotFound,
        Code::Unsupported,
        Code::Other,
    ];

    /// The code as JSON writes it: `site_not_allowed`.
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Captcha => "captcha",
            Code::SignIn => "sign_in",
            Code::Subscription => "subscription",
            Code::Consent => "consent",
            Code::RateLimited => "rate_limited",
            Code::HttpStatus => "http_status",
            Code::Unfinished => "unfinished",
            Code::EmptyPage => "empty_page",
            Code::SiteNotAllowed => "site_not_allowed",
            Code::ExtensionNotConnected => "extension_not_connected",
            Code::ExtensionRequired => "extension_required",
            Code::WrongTool => "wrong_tool",
            Code::InvalidInput => "invalid_input",
            Code::NotFound => "not_found",
            Code::Unsupported => "unsupported",
            Code::Other => "other",
        }
    }

    /// What it means, in a sentence: the docs' table and the tools' descriptions say it.
    pub fn about(self) -> &'static str {
        match self {
            Code::Captcha => "The site showed a captcha or bot check. ssoxy never answers one.",
            Code::SignIn => "The site sent the browser to a sign-in page.",
            Code::Subscription => {
                "The site shows this page only to its paying subscribers, and the account signed in there isn't one."
            }
            Code::Consent => "The site asks for cookie consent first, which ssoxy never answers.",
            Code::RateLimited => "The site asked ssoxy to slow down (HTTP 429, or its own page).",
            Code::HttpStatus => {
                "The site refused or failed to serve the page; `status` is the HTTP status."
            }
            Code::Unfinished => {
                "The page didn't finish loading what ssoxy waits for, or the user's answer to a confirmation never came."
            }
            Code::EmptyPage => {
                "The page loaded and showed no text: it may not have finished, or be a bot check ssoxy doesn't know."
            }
            Code::SiteNotAllowed => {
                "The user hasn't allowed this site: in the ssoxy extension, so the browser won't let ssoxy read it, or in `allow` in ssoxy's config file, so ssoxy won't use their session there."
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
            Code::Other => "Any other failure; `message` has its text.",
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
            Code::Captcha
            | Code::SignIn
            | Code::Subscription
            | Code::Consent
            | Code::RateLimited
            | Code::HttpStatus
            | Code::Unfinished
            | Code::EmptyPage
            | Code::SiteNotAllowed
            | Code::ExtensionNotConnected
            | Code::ExtensionRequired
            | Code::WrongTool
            | Code::InvalidInput
            | Code::NotFound
            | Code::Unsupported
            | Code::Other => 1,
        };
        assert_eq!(
            Code::ALL.iter().map(|c| counted(*c)).sum::<usize>(),
            Code::ALL.len()
        );
    }

    #[test]
    fn the_docs_list_every_code_once() {
        let page = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../site/src/content/docs/web/errors.md"
        );
        let page = std::fs::read_to_string(page).unwrap();
        for code in Code::ALL {
            let row = format!("| `{code}` |");
            assert_eq!(page.matches(&row).count(), 1, "errors.md lists {code}");
        }
    }
}
