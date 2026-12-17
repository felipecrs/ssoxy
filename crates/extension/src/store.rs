//! Adding the extension from its store. `setup` writes an external extension entry for the
//! browser, which names the extension's ID and the store's update URL: a key under `HKCU` on
//! Windows, a JSON file in the browser's user data folder on macOS and Linux. Chrome's and Edge's
//! docs describe the entries and the machine-wide places for them
//! ([Chrome](https://developer.chrome.com/docs/extensions/how-to/distribute/install-extensions),
//! [Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/alternate-distribution-options));
//! the per-user places are in Chromium's source: `HKCU` in
//! [`external_registry_loader_win.cc`](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/browser/extensions/external_registry_loader_win.cc#L89-L95), the user data folder in
//! [`chrome_paths.cc`](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/common/chrome_paths.cc#L437-L445), on Linux only for builds without Google's branding. The browser
//! then downloads the extension from the store. On Windows and macOS it adds it disabled and asks
//! the user to enable it; on Linux it enables it without asking (checked on GitHub's runners with
//! Chrome, Edge, Brave and Chromium 158).
//! When the entry goes away, the browser removes the extension the next time it starts. When the
//! user removes the extension, the browser ignores the entry from then on, until the user adds the
//! extension from the store themselves.
use crate::install::{Changes, HostBrowser};
use crate::{CHROME_WEB_STORE_ID, EDGE_ADD_ONS_ID};
use anyhow::Result;
#[cfg(unix)]
use std::path::PathBuf;

const CHROME_WEB_STORE: &str = "https://clients2.google.com/service/update2/crx";
const EDGE_ADD_ONS: &str = "https://edge.microsoft.com/extensionwebstorebase/v1/crx";

/// A store that lists the extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    ChromeWebStore,
    EdgeAddOns,
}

impl Store {
    /// The extension's ID there.
    pub fn id(self) -> &'static str {
        match self {
            Self::ChromeWebStore => CHROME_WEB_STORE_ID,
            Self::EdgeAddOns => EDGE_ADD_ONS_ID,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ChromeWebStore => "the Chrome Web Store",
            Self::EdgeAddOns => "Edge Add-ons",
        }
    }

    /// The extension's page there, where the user can add it by hand.
    pub(crate) fn page(self) -> String {
        let id = self.id();
        match self {
            Self::ChromeWebStore => format!("https://chromewebstore.google.com/detail/{id}"),
            Self::EdgeAddOns => format!("https://microsoftedge.microsoft.com/addons/detail/{id}"),
        }
    }

    /// The update URL that an entry names and a copy from there carries in its manifest.
    pub(crate) fn update_url(self) -> &'static str {
        match self {
            Self::ChromeWebStore => CHROME_WEB_STORE,
            Self::EdgeAddOns => EDGE_ADD_ONS,
        }
    }
}

impl HostBrowser {
    /// The store this browser adds the extension from.
    pub fn store(self) -> Store {
        match self {
            Self::Edge => Store::EdgeAddOns,
            Self::Chrome | Self::Brave | Self::BraveOrigin | Self::Chromium => {
                Store::ChromeWebStore
            }
        }
    }

    /// The stores whose copy of the extension this browser can have, its own first: Edge also adds
    /// extensions from the Chrome Web Store.
    pub(crate) fn stores(self) -> &'static [Store] {
        match self {
            Self::Edge => &[Store::EdgeAddOns, Store::ChromeWebStore],
            Self::Chrome | Self::Brave | Self::BraveOrigin | Self::Chromium => {
                &[Store::ChromeWebStore]
            }
        }
    }

    /// The registry key of the entry for `id`, under `HKCU`. Chrome, Brave and Chromium all read
    /// Google's, which Chromium names in [`external_registry_loader_win.cc`](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/browser/extensions/external_registry_loader_win.cc#L89-L95).
    // Brave Origin has the same code as Brave, so it takes Brave's key; that was not run.
    #[cfg(windows)]
    pub(crate) fn entry_key(self, id: &str) -> String {
        let vendor = match self {
            Self::Edge => r"Microsoft\Edge",
            Self::Chrome | Self::Brave | Self::BraveOrigin | Self::Chromium => r"Google\Chrome",
        };
        format!(r"Software\{vendor}\Extensions\{id}")
    }

    /// Whether the browser takes an entry from a user. Google Chrome on Linux reads them only from
    /// folders root owns ([`chrome_paths.cc`](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/common/chrome_paths.cc#L437-L445)).
    pub(crate) fn takes_entries(self) -> bool {
        !(cfg!(target_os = "linux") && self == Self::Chrome)
    }

    /// The entry files for `id`, in the browser's user data folder and its Flatpak's.
    #[cfg(unix)]
    fn entry_files(self, id: &str) -> Vec<PathBuf> {
        if !self.takes_entries() {
            return Vec::new();
        }
        let dirs = ssoxy_core::browser::default_user_data_dir(self.kind()).into_iter();
        #[cfg(target_os = "linux")]
        let dirs = dirs.chain(self.flatpak_profile());
        dirs.map(|d| d.join("External Extensions").join(format!("{id}.json")))
            .collect()
    }
}

/// Writes the entry that has `browser` add the extension `id` from its store, and says where.
/// Empty when the browser takes no entry from this user.
pub fn add(browser: HostBrowser, id: &str, changes: Changes) -> Result<Vec<String>> {
    #[cfg(windows)]
    {
        use anyhow::Context;
        let key = browser.entry_key(id);
        changes
            .set_registry(
                false,
                &key,
                Some("update_url"),
                browser.store().update_url(),
            )
            .with_context(|| format!(r"setting HKCU\{key}"))?;
        Ok(vec![format!(r"HKCU\{key}")])
    }
    #[cfg(unix)]
    {
        let entry = serde_json::json!({ "external_update_url": browser.store().update_url() });
        let files = browser.entry_files(id);
        for f in &files {
            changes.write(f, format!("{entry:#}\n"), false)?;
        }
        Ok(files.iter().map(|f| f.display().to_string()).collect())
    }
}

/// Removes the entry [`add`] wrote, if there is one: whether there was.
pub fn remove(browser: HostBrowser, id: &str, changes: Changes) -> Result<bool> {
    #[cfg(windows)]
    {
        use anyhow::Context;
        let key = browser.entry_key(id);
        changes
            .delete_registry(false, &key)
            .with_context(|| format!(r"removing HKCU\{key}"))
    }
    #[cfg(unix)]
    {
        let mut removed = false;
        for f in browser.entry_files(id) {
            removed |= f.exists();
            changes.remove(&f)?;
            // The folders `add` made for it; a browser's own are never empty.
            changes.tidy(&f, 2);
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_browser_adds_the_extension_from_its_own_store() {
        assert_eq!(HostBrowser::Edge.store().update_url(), EDGE_ADD_ONS);
        assert_eq!(HostBrowser::Edge.store().id(), EDGE_ADD_ONS_ID);
        for b in [
            HostBrowser::Chrome,
            HostBrowser::Brave,
            HostBrowser::BraveOrigin,
            HostBrowser::Chromium,
        ] {
            assert_eq!(b.store().update_url(), CHROME_WEB_STORE);
            assert_eq!(b.store().id(), CHROME_WEB_STORE_ID);
            assert_eq!(b.stores(), [Store::ChromeWebStore]);
        }
        #[cfg(windows)]
        {
            let id = "ddkjiahejlhfcafbddmgiahcphecmpfh";
            for brave in [HostBrowser::Brave, HostBrowser::BraveOrigin] {
                assert_eq!(
                    brave.entry_key(id),
                    format!(r"Software\Google\Chrome\Extensions\{id}")
                );
            }
            assert_eq!(
                HostBrowser::Edge.entry_key(id),
                format!(r"Software\Microsoft\Edge\Extensions\{id}")
            );
        }
        #[cfg(target_os = "linux")]
        assert!(HostBrowser::Chrome.entry_files("x").is_empty());
        #[cfg(target_os = "macos")]
        assert!(
            HostBrowser::Chrome.entry_files("x")[0]
                .ends_with("Google/Chrome/External Extensions/x.json")
        );
    }
}
