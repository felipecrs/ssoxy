//! The outside software the end-to-end tests run on, pinned in one place. Renovate follows the
//! `DOCKUR_IMAGE` tag here (see renovate.json). xtask compiles this file too.

/// Runs the VM. Pinned by tag and digest, so Renovate can follow new tags.
pub const DOCKUR_IMAGE: &str = "docker.io/dockurr/windows:6.06@sha256:16fd7c39a3e48bb946d29c59dc6015942e5b900a1fa5d7e5552053bfc48ee2ea";

/// Google Chrome's enterprise MSI. The screen method drives whatever Chrome it finds in a standard
/// install location, so the VM image bakes Chrome in at build time. This is the "latest" installer,
/// not version-pinned: the image is a rebuilt-rarely dev cache, and CI runs the read on the Windows
/// runner's own preinstalled Chrome, which floats the same way. Downloaded once to the WSL cache,
/// then installed while building the image.
pub const CHROME_MSI_URL: &str =
    "https://dl.google.com/dl/chrome/install/googlechromestandaloneenterprise64.msi";

/// The name the MSI is saved and shared under.
pub const CHROME_MSI_NAME: &str = "chrome.msi";
