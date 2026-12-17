//! The outside software the end-to-end tests run on, in one place. Renovate updates `DOCKUR_IMAGE`
//! (renovate.json). xtask compiles this file too.

/// Runs the VM. Pinned by tag and digest, which Renovate bumps together in a pull request that
/// merges itself once the VM suite passes on the new image. Its custom manager reads this exact
/// shape on one line (`const DOCKUR_IMAGE: &str = "image:tag@sha256:hex";`): if it changes, Renovate
/// stops updating it without a word, so after a change run
/// `LOG_LEVEL=debug renovate --platform=local --dry-run=extract` and look for it.
pub const DOCKUR_IMAGE: &str = "docker.io/dockurr/windows:6.06@sha256:16fd7c39a3e48bb946d29c59dc6015942e5b900a1fa5d7e5552053bfc48ee2ea";

/// Google Chrome's enterprise MSI. The screen method drives whatever Chrome it finds in a standard
/// install location, so the VM image bakes Chrome in at build time. Downloaded and installed while
/// building the image, if Google signed it (`e2e/logon.ps1` checks).
///
/// Not pinned: this URL always serves the latest stable Chrome and Google publishes no versioned
/// one, so a pinned hash is wrong from the day of each release and fails every run until a bump
/// merges, and no other suite pins Chrome. `e2e/logon.ps1` logs the version a run used
/// (docs/adr/0071-the-e2e-vm-floats-chrome.md).
pub const CHROME_MSI_URL: &str =
    "https://dl.google.com/dl/chrome/install/googlechromestandaloneenterprise64.msi";

/// The name the MSI is saved and shared under.
pub const CHROME_MSI_NAME: &str = "chrome.msi";
