//! The outside software the end-to-end tests run on, pinned in one place. Renovate reads no file
//! here, so `DOCKUR_IMAGE` is bumped by hand (renovate.json). xtask compiles this file too.

/// Runs the VM. Pinned by tag and digest. No Renovate manager reads a Rust constant, so a new tag is
/// a manual bump: change the tag and the digest together.
pub const DOCKUR_IMAGE: &str = "docker.io/dockurr/windows:6.06@sha256:16fd7c39a3e48bb946d29c59dc6015942e5b900a1fa5d7e5552053bfc48ee2ea";

/// Google Chrome's enterprise MSI. The screen method drives whatever Chrome it finds in a standard
/// install location, so the VM image bakes Chrome in at build time. Downloaded once to the cache,
/// then installed while building the image.
///
/// This URL always serves the latest stable Chrome, so the download is verified against
/// `CHROME_MSI_SHA256` to pin the image to one version: a silent Chrome update then fails the image
/// build loudly instead of changing what the read runs against.
///
/// TODO: bump `CHROME_MSI_VERSION` and `CHROME_MSI_SHA256` together when Chrome updates. There is no
/// versioned URL to point Renovate at, so this is a manual bump: download the MSI and re-hash it.
pub const CHROME_MSI_URL: &str =
    "https://dl.google.com/dl/chrome/install/googlechromestandaloneenterprise64.msi";

/// The Chrome version `CHROME_MSI_SHA256` pins (documentary; the hash is the real check).
pub const CHROME_MSI_VERSION: &str = "159.0.8154.59";

/// SHA-256 of the MSI at `CHROME_MSI_URL`, checked after download.
pub const CHROME_MSI_SHA256: &str =
    "c91b7ae1978271471c109e5e6b7ca76780b2e61d2e2da1620f4bb45b5a1aad1a";

/// The name the MSI is saved and shared under.
pub const CHROME_MSI_NAME: &str = "chrome.msi";
