//! The unpacked extensions the user lists in `web.extensions`, loaded into ssoxy's own browser
//! each time it starts (ADR 0078). Only what the user listed, and never in their own browser.
//!
//! A folder that can't be loaded is not an error: the page loads without it, and the answer's
//! `warnings` name the folder as the user wrote it and say why, with what ssoxy knows and never
//! what is inside the extension (a browser's own message can name files of it).
use serde_json::json;
use ssoxy_cdp::Stop;
use ssoxy_cdp::mux::{Mux, ProtocolError};
use ssoxy_core::settings::ExtensionFolder;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

/// What lets a DevTools client that holds the pipe load an unpacked extension. Chrome 137 and
/// later ignore `--load-extension`, so this is the way that works in each brand (ADR 0078).
pub(crate) const FLAG: &str = "--enable-unsafe-extension-debugging";

/// How long the browser has to load one extension. One that doesn't answer in this time ends the
/// loading: the folders after it are not tried (see [`load`]).
const LOAD: Duration = Duration::from_secs(30);

/// A browser that doesn't know the DevTools command answers with this code.
const METHOD_NOT_FOUND: i64 = -32601;

/// A folder worth handing the browser: as the user wrote it, and where it is.
pub(crate) type Vetted = (String, PathBuf);

/// `listed`, each folder once, split into the ones worth handing the browser and a warning for
/// each that is not.
pub(crate) fn vet(listed: &[ExtensionFolder]) -> (Vec<Vetted>, Vec<String>) {
    let (mut folders, mut warnings) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for folder in listed {
        let at = folder
            .path
            .clone()
            .unwrap_or_else(|| folder.written.clone().into());
        if !seen.insert(at.clone()) {
            continue;
        }
        match unloadable(folder) {
            None => folders.push((folder.written.clone(), at)),
            Some(why) => warnings.push(skipped(&folder.written, why)),
        }
    }
    (folders, warnings)
}

/// Why `folder` can't be an unpacked extension, when it can't be told without the browser: it
/// must be a full path to a folder that holds a `manifest.json`.
fn unloadable(folder: &ExtensionFolder) -> Option<&'static str> {
    let Some(path) = &folder.path else {
        return Some("no home directory was found on this machine, so `~/` names no folder");
    };
    if path.to_str().is_none() {
        return Some("its name is not valid text");
    }
    if !path.is_absolute() {
        // A relative path would name another folder wherever ssoxy runs from.
        return Some("it is not a full path (write it in full, or start it with ~/)");
    }
    if !path.is_dir() {
        return Some("there is no folder at that path");
    }
    (!path.join("manifest.json").is_file()).then_some("it has no manifest.json")
}

fn skipped(written: &str, why: &str) -> String {
    format!(
        "web.extensions: {written} was not loaded into ssoxy's own browser: {why}. The page loads \
         without it; the user fixes the list in ssoxy's config file"
    )
}

/// Loads each of `folders` (which [`vet`] passed) into `mux`, ssoxy's own browser `browser`, in
/// the private contexts that pages outside the session's hosts load in too. The warnings of the
/// ones it refused. A browser that doesn't answer, or quits, ends it at that folder: another call
/// would wait as long again with every page held up behind it, so the rest are not tried.
pub(crate) async fn load(mux: &Mux, folders: &[Vetted], browser: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    for (at, (written, folder)) in folders.iter().enumerate() {
        // Valid text, which [`vet`] checked.
        let path = folder.to_string_lossy();
        // Without `enableInIncognito` the extension would not run in a private context, where
        // ssoxy loads every page that is not at a host that may see the user's session.
        let params = json!({ "path": path, "enableInIncognito": true });
        match mux
            .call("Extensions.loadUnpacked", params, None, LOAD)
            .await
        {
            Ok(_) => {}
            Err(e) if stopped(&e) => {
                warnings.push(unanswered(written, browser, folders.len() - at - 1));
                break;
            }
            Err(e) => warnings.push(skipped(written, &refusal(&e, browser))),
        }
    }
    warnings
}

/// Whether `e` says the browser did not answer or quit, rather than answering no.
fn stopped(e: &anyhow::Error) -> bool {
    e.chain().any(|e| e.is::<Stop>())
}

/// The warning for a browser that stopped answering while it was asked to load `written`, with
/// `after` more folders behind it.
fn unanswered(written: &str, browser: &str, after: usize) -> String {
    let rest = match after {
        0 => String::new(),
        1 => ", and the 1 listed after it was not tried".to_owned(),
        n => format!(", and the {n} listed after it were not tried"),
    };
    format!(
        "web.extensions: {browser} did not answer when asked to load {written}, so it was not \
         loaded{rest}. The page loads without them"
    )
}

/// What to say of the browser's refusal `e`, without its own words: the message of a refused
/// extension can name files inside it.
fn refusal(e: &anyhow::Error, browser: &str) -> String {
    let code = (e.chain())
        .find_map(|e| e.downcast_ref::<ProtocolError>())
        .map(|p| p.code);
    match code {
        Some(METHOD_NOT_FOUND) => format!("{browser} can't load extensions that ssoxy hands it"),
        _ => format!(
            "{browser} refused it. It takes an unpacked Manifest V3 extension: Manifest V2 ones \
             no longer load, and a policy of your organization can block extensions"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn listed(written: &str, path: Option<PathBuf>) -> ExtensionFolder {
        ExtensionFolder {
            written: written.to_owned(),
            path,
        }
    }

    #[test]
    fn only_a_full_path_to_a_folder_with_a_manifest_is_handed_to_the_browser() {
        let dir = tempfile::tempdir().unwrap();
        let (good, bare) = (dir.path().join("good"), dir.path().join("bare"));
        std::fs::create_dir_all(&good).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(good.join("manifest.json"), "{}").unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let missing = dir.path().join("missing");
        let at = |p: &Path| listed(&p.display().to_string(), Some(p.to_owned()));
        let list = [
            at(&good),
            at(&bare),
            at(&file),
            at(&missing),
            listed("good", Some(PathBuf::from("good"))),
            // A folder spelled twice is one.
            at(&good),
            // What the config gives a `~/` on a machine with no home directory.
            listed("~/ext", None),
            // A Windows path with forward slashes: a folder to look for on Windows, and not a
            // full path anywhere else.
            listed("C:/ssoxy/ext", Some(PathBuf::from("C:/ssoxy/ext"))),
        ];
        let (folders, warnings) = vet(&list);
        assert_eq!(folders, [(good.display().to_string(), good)]);
        let said = [
            "it has no manifest.json",
            "there is no folder at that path",
            "there is no folder at that path",
            "it is not a full path",
            "no home directory was found",
            if cfg!(windows) {
                "there is no folder at that path"
            } else {
                "it is not a full path"
            },
        ];
        assert_eq!(warnings.len(), said.len(), "{warnings:#?}");
        for (warning, why) in warnings.iter().zip(said) {
            assert!(warning.starts_with("web.extensions: "), "{warning}");
            assert!(warning.contains(why), "{warning} should say {why}");
        }
        // The folder is named as the user wrote it: a `~/` is not expanded in what the agent reads.
        assert!(warnings[2].contains(&missing.display().to_string()));
        assert!(warnings[4].starts_with("web.extensions: ~/ext was not loaded"));
        assert!(warnings[5].starts_with("web.extensions: C:/ssoxy/ext was not loaded"));
        assert!(vet(&[]).0.is_empty() && vet(&[]).1.is_empty());
    }

    #[test]
    fn the_browsers_own_words_never_reach_the_answer() {
        let refused = |message: &str| {
            let message = message.to_owned();
            anyhow::Error::from(ProtocolError {
                code: -32000,
                message,
            })
            .context("call failed")
        };
        let said = refusal(
            &refused("Could not load file 'secret/background.js'"),
            "Chrome",
        );
        assert!(said.starts_with("Chrome refused it"), "{said}");
        assert!(!said.contains("secret"), "{said}");
        let unknown = ProtocolError {
            code: METHOD_NOT_FOUND,
            message: "'Extensions.loadUnpacked' wasn't found".into(),
        };
        let said = refusal(&unknown.into(), "Vivaldi");
        assert_eq!(said, "Vivaldi can't load extensions that ssoxy hands it");
    }

    /// A browser that hangs ends the loading, with the folders it never got named.
    #[test]
    fn a_browser_that_stops_answering_ends_the_loading_and_the_warning_says_what_was_not_tried() {
        for stop in [Stop::TimedOut, Stop::Closed] {
            assert!(stopped(&anyhow::Error::from(stop).context("loading")));
        }
        let refused = anyhow::Error::from(ProtocolError {
            code: -32000,
            message: "no".into(),
        });
        assert!(!stopped(&refused));
        assert_eq!(
            unanswered("~/a", "Edge", 0),
            "web.extensions: Edge did not answer when asked to load ~/a, so it was not loaded. \
             The page loads without them"
        );
        assert!(unanswered("~/a", "Edge", 1).contains("the 1 listed after it was not tried"));
        assert!(unanswered("~/a", "Edge", 3).contains("the 3 listed after it were not tried"));
    }
}
