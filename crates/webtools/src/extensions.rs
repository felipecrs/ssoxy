//! The unpacked extensions the user lists in `web.extensions`, loaded into ssoxy's own browser
//! each time it starts (ADR 0078). Only what the user listed, and never in their own browser.
//!
//! A folder that can't be loaded is not an error: the page loads without it, and the answer's
//! `warnings` name the folder and say why, with what ssoxy knows and never what is inside the
//! extension (a browser's own message can name files of it).
use serde_json::json;
use ssoxy_cdp::mux::{Mux, ProtocolError};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What lets a DevTools client that holds the pipe load an unpacked extension. Chrome 137 and
/// later ignore `--load-extension`, so this is the way that works in each brand (ADR 0078).
pub(crate) const FLAG: &str = "--enable-unsafe-extension-debugging";

/// How long the browser has to load one extension.
const LOAD: Duration = Duration::from_secs(30);

/// A browser that doesn't know the DevTools command answers with this code.
const METHOD_NOT_FOUND: i64 = -32601;

/// `listed`, each once, split into the folders worth handing the browser and a warning for each
/// that is not.
pub(crate) fn vet(listed: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut folders, mut warnings) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for folder in listed.iter().filter(|f| seen.insert(*f)) {
        match unloadable(folder) {
            None => folders.push(folder.clone()),
            Some(why) => warnings.push(skipped(folder, why)),
        }
    }
    (folders, warnings)
}

/// Why `folder` can't be an unpacked extension, when it can't be told without the browser: it
/// must be a full path to a folder that holds a `manifest.json`.
fn unloadable(folder: &Path) -> Option<&'static str> {
    if folder.to_str().is_none() {
        return Some("its name is not valid text");
    }
    if !folder.is_absolute() {
        // A relative path would name another folder wherever ssoxy runs from.
        return Some("it is not a full path (write it in full, or start it with ~/)");
    }
    if !folder.is_dir() {
        return Some("there is no folder at that path");
    }
    (!folder.join("manifest.json").is_file()).then_some("it has no manifest.json")
}

fn skipped(folder: &Path, why: &str) -> String {
    format!(
        "web.extensions: {} was not loaded into ssoxy's own browser: {why}. The page loads \
         without it; the user fixes the list in ssoxy's config file",
        folder.display()
    )
}

/// Loads each of `folders` (which [`vet`] passed) into `mux`, ssoxy's own browser `browser`, in
/// the private contexts that pages outside the session's hosts load in too. The warnings of the
/// ones it refused.
pub(crate) async fn load(mux: &Mux, folders: &[PathBuf], browser: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    for folder in folders {
        // Valid text, which [`vet`] checked.
        let path = folder.to_string_lossy();
        // Without `enableInIncognito` the extension would not run in a private context, where
        // ssoxy loads every page that is not at a host that may see the user's session.
        let params = json!({ "path": path, "enableInIncognito": true });
        if let Err(e) = mux
            .call("Extensions.loadUnpacked", params, None, LOAD)
            .await
        {
            warnings.push(skipped(folder, &refusal(&e, browser)));
        }
    }
    warnings
}

/// What to say of the browser's refusal `e`, without its own words: the message of a refused
/// extension can name files inside it.
fn refusal(e: &anyhow::Error, browser: &str) -> String {
    let code = (e.chain())
        .find_map(|e| e.downcast_ref::<ProtocolError>())
        .map(|p| p.code);
    match code {
        Some(METHOD_NOT_FOUND) => format!("{browser} can't load extensions that ssoxy hands it"),
        Some(_) => format!(
            "{browser} refused it. It takes an unpacked Manifest V3 extension: Manifest V2 ones \
             no longer load, and a policy of your organization can block extensions"
        ),
        None => format!("{browser} did not answer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let relative = PathBuf::from("good");
        let listed = [
            good.clone(),
            bare,
            file,
            missing.clone(),
            relative,
            good.clone(),
        ];
        let (folders, warnings) = vet(&listed);
        // Each once: the folder listed twice is one.
        assert_eq!(folders, [good]);
        assert_eq!(warnings.len(), 4, "{warnings:#?}");
        for (warning, why) in warnings.iter().zip([
            "it has no manifest.json",
            "there is no folder at that path",
            "there is no folder at that path",
            "it is not a full path",
        ]) {
            assert!(warning.starts_with("web.extensions: "), "{warning}");
            assert!(warning.contains(why), "{warning} should say {why}");
        }
        // The folder is named, as the user wrote it.
        assert!(warnings[2].contains(&missing.display().to_string()));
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
        let said = refusal(&ssoxy_cdp::Stop::TimedOut.into(), "Edge");
        assert_eq!(said, "Edge did not answer");
    }
}
