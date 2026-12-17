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

/// The oldest extension that has everything this ssoxy uses (ADR 0078). An extension's version is
/// that of the release that last changed it (`.github/extension-version.sh`), so this is a
/// release's version too. A pull request that makes ssoxy rely on something new in the extension
/// sets it to the release that will carry that change, and no other pull request touches it
/// (CONTRIBUTING.md, "Releases"). 0.12.1 is the first extension that acts on `prompt` (ADR 0061).
pub const MIN_EXTENSION: &str = "0.12.1";

/// What an unpacked development build of the extension says (`manifest.json` before a release
/// stamps it): never told to update.
const DEV_EXTENSION: &str = "0.0.1";

/// `0.12.1` as numbers, with trailing zeros dropped so that `0.13` and `0.13.0` are equal and
/// the vectors compare as versions do. `None` unless every part is digits.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let mut parts = (version.split('.'))
        .map(|p| {
            (p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse().ok())
                .flatten()
        })
        .collect::<Option<Vec<u64>>>()?;
    while parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

/// The version to update the extension to, when the one that announced `version` is older than
/// [`MIN_EXTENSION`]. `None` when it is not, and also when this can't be told: no version, a
/// development build, or one that isn't numbers (a guess never nags).
pub fn update_to(version: Option<&str>) -> Option<&'static str> {
    let version = version.filter(|v| *v != DEV_EXTENSION)?;
    (numbers(version)? < numbers(MIN_EXTENSION)?).then_some(MIN_EXTENSION)
}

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
    fn versions_compare_as_numbers() {
        let v = |s| numbers(s).unwrap();
        // Not as text: 0.12.10 is newer than 0.12.9, and 0.9.0 older than 0.12.1.
        assert!(v("0.12.10") > v("0.12.9") && v("0.9.0") < v("0.12.1"));
        // Zeros at the end are no difference, and a longer version is the newer one.
        assert_eq!(v("0.13"), v("0.13.0"));
        assert!(v("0.13.0.1") > v("0.13.0") && v("0.13.0.1") < v("0.13.1"));
        // What isn't a dotted number is no version.
        for bad in [
            "",
            ".",
            "1..2",
            "1.",
            "1.x",
            "+1.2",
            "1.2-beta",
            "0.0.0-development",
            "99999999999999999999.1",
        ] {
            assert_eq!(numbers(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_an_extension_older_than_the_minimum_is_told_to_update() {
        let min = numbers(MIN_EXTENSION).expect("the minimum is a version");
        // It can't be newer than the ssoxy that asks for it, since the extension that comes with
        // an ssoxy is at most its version. A development build has none that parses, and only a
        // release's tree is held to this.
        if let Some(own) = numbers(VERSION) {
            assert!(
                min <= own,
                "MIN_EXTENSION {MIN_EXTENSION} is newer than ssoxy {VERSION}"
            );
        }
        assert_eq!(update_to(Some("0.0.2")), Some(MIN_EXTENSION));
        assert_eq!(update_to(Some("0.4.0")), Some(MIN_EXTENSION));
        // The minimum itself, anything newer, and the same with more zeros or parts.
        for fine in [
            MIN_EXTENSION,
            &format!("{MIN_EXTENSION}.0"),
            &format!("{MIN_EXTENSION}.1"),
            "99.0.0",
        ] {
            assert_eq!(update_to(Some(fine)), None, "{fine}");
        }
        // Nothing to go by, or a development build: no word.
        for unknown in [
            None,
            Some("0.0.1"),
            Some(""),
            Some("dev"),
            Some("1.x"),
            Some("0.1.0-rc1"),
        ] {
            assert_eq!(update_to(unknown), None, "{unknown:?}");
        }
    }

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
