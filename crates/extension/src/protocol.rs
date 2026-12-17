//! The native messaging protocol, version 2 (docs/adr/0036-extension-protocol-v2.md): what the
//! extension, its host and `ssoxy` share. Every message has a `type`. The handshake carries the
//! `protocol` of each side, which must be the same, and an error answer has a stable `code` that
//! ssoxy matches instead of the text.
use crate::HostBrowser;

/// The protocol this ssoxy speaks. The extension announces its own in `hello`, the host its own in
/// `ready`. It changes only for a change that breaks the messages: a new field or a new request
/// type doesn't (an extension that doesn't know a request type answers [`code::UNSUPPORTED`]).
pub const PROTOCOL: u64 = 2;

/// ssoxy's own version, which the host announces in `ready` and `status`.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The stable codes of an error answer: the ones ssoxy acts on. The extension names others (for a
/// page it could not read, a frame that isn't there), which ssoxy shows with the text.
pub mod code {
    /// The user hasn't allowed the site in the extension.
    pub const SITE_NOT_ALLOWED: &str = "site_not_allowed";
    /// ssoxy and the extension speak different protocols: the older one updates.
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
    /// The extension doesn't know that kind of request: it is older than the ssoxy that asked.
    pub const UNSUPPORTED: &str = "unsupported";
    /// An action's tab, or a tab kept for the user, is gone.
    pub const TAB_GONE: &str = "tab_gone";
    /// An action's tab was handed to the user, so the extension no longer drives it.
    pub const TAB_HANDED: &str = "tab_handed";
    /// Another host already serves this browser.
    pub const ENDPOINT_TAKEN: &str = "endpoint_taken";
    /// The host could not listen for ssoxy.
    pub const ENDPOINT_FAILED: &str = "endpoint_failed";
    /// The extension's answer never came: in time, or the connection ended first. What was asked
    /// may have been done (ADR 0043).
    pub const NO_ANSWER: &str = "no_answer";
    /// A request that is not one: no `url`, or a `type` the host doesn't know.
    pub const BAD_REQUEST: &str = "bad_request";
    /// The extension's answer is longer than the host takes. The extension says so itself; the
    /// host does for one of an older extension, which sends it whole.
    pub const TOO_LARGE: &str = "too_large";
}

/// Why ssoxy, which speaks [`PROTOCOL`], can't serve an extension that announced protocol `theirs`
/// (`None` for one that announced none, as every extension before 0.11 does): what to update.
/// `None` when they match.
pub(crate) fn mismatch(
    theirs: Option<u64>,
    version: Option<&str>,
    browser: Option<HostBrowser>,
) -> Option<String> {
    let extension = format!(
        "the ssoxy extension{} {}",
        version.map_or(String::new(), |v| format!(" {v}")),
        browser.map_or(
            "(in a browser that doesn't say which it is)".to_owned(),
            |b| { format!("in {}", b.kind().name()) }
        )
    );
    match theirs.unwrap_or(0) {
        p if p == PROTOCOL => None,
        p if p > PROTOCOL => Some(format!(
            "{extension} speaks protocol {p}, which ssoxy {VERSION} (protocol {PROTOCOL}) doesn't \
             know. Update ssoxy"
        )),
        _ => {
            // One that announced none is older than any protocol ssoxy numbers.
            let speaks = theirs.map_or("an older protocol".to_owned(), |p| format!("protocol {p}"));
            let install = browser.map_or("--browser <browser>".to_owned(), |b| {
                format!("--browser {}", b.name())
            });
            Some(format!(
                "{extension} is too old for ssoxy {VERSION}: it speaks {speaks}, and ssoxy \
                 needs {PROTOCOL}. Update the extension to the one that comes with this ssoxy: \
                 one from a store updates by itself, or click Update on the browser's extensions \
                 page; one loaded unpacked is replaced by `ssoxy setup {install}`, then reload \
                 it there"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_older_side_updates() {
        assert_eq!(mismatch(Some(PROTOCOL), Some("0.11.0"), None), None);
        let old = mismatch(None, None, Some(HostBrowser::Chrome)).unwrap();
        assert!(
            old.starts_with("the ssoxy extension in Chrome is too old for ssoxy ")
                && old.contains("it speaks an older protocol, and ssoxy needs 2")
                && old.contains("`ssoxy setup --browser chrome`"),
            "{old}"
        );
        let said = mismatch(Some(1), Some("0.10.0"), Some(HostBrowser::Edge)).unwrap();
        assert!(
            said.starts_with("the ssoxy extension 0.10.0 in Edge is too old"),
            "{said}"
        );
        let new = mismatch(Some(PROTOCOL + 1), None, None).unwrap();
        assert!(
            new.starts_with(
                "the ssoxy extension (in a browser that doesn't say which it is) speaks"
            ) && new.ends_with("Update ssoxy"),
            "{new}"
        );
    }
}
