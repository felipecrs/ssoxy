//! `ssoxy-extension install-native-host` and `uninstall-native-host`: tell one browser where the
//! host is. Paths and registry keys are the user-level ones from each browser's native messaging
//! docs.
use crate::{EXTENSION_ID, HOST_NAME};
use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct HostArgs {
    /// Browser to register the host with.
    #[arg(long, value_enum)]
    pub browser: HostBrowser,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum HostBrowser {
    Chrome,
    Edge,
    Brave,
}

impl HostBrowser {
    fn name(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Brave => "brave",
        }
    }

    /// The manifest file: in the browser's `NativeMessagingHosts` directory on macOS and Linux;
    /// on Windows anywhere, so under ssoxy's own directory, with the registry pointing at it.
    fn manifest_path(self) -> Result<PathBuf> {
        #[cfg(target_os = "macos")]
        let dir = dirs::data_dir().map(|d| {
            d.join(match self {
                Self::Chrome => "Google/Chrome",
                Self::Edge => "Microsoft Edge",
                Self::Brave => "BraveSoftware/Brave-Browser",
            })
        });
        #[cfg(all(unix, not(target_os = "macos")))]
        let dir = dirs::config_dir().map(|d| {
            d.join(match self {
                Self::Chrome => "google-chrome",
                Self::Edge => "microsoft-edge",
                Self::Brave => "BraveSoftware/Brave-Browser",
            })
        });
        #[cfg(windows)]
        let dir = dirs::data_local_dir().map(|d| d.join("ssoxy").join(self.name()));
        let dir = dir.context("could not find this user's home directory")?;
        Ok(dir
            .join("NativeMessagingHosts")
            .join(format!("{HOST_NAME}.json")))
    }

    #[cfg(windows)]
    fn registry_key(self) -> String {
        let vendor = match self {
            Self::Chrome => r"Google\Chrome",
            Self::Edge => r"Microsoft\Edge",
            // Brave 158 reads Chromium's key, not Software\BraveSoftware\Brave-Browser (checked
            // 2026-11-28 with --enable-logging: only this key made it find the manifest).
            Self::Brave => "Chromium",
        };
        format!(r"Software\{vendor}\NativeMessagingHosts\{HOST_NAME}")
    }
}

/// Whether a host manifest exists for any supported browser.
pub(crate) fn any_installed() -> bool {
    [HostBrowser::Chrome, HostBrowser::Edge, HostBrowser::Brave]
        .into_iter()
        .any(|b| b.manifest_path().is_ok_and(|p| p.exists()))
}

pub fn install(args: HostArgs) -> Result<u8> {
    let browser = args.browser.name();
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let path = args.browser.manifest_path()?;
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "ssoxy: hands the cookies of the sites you allow to `ssoxy run`",
        "path": exe,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    let dir = path
        .parent()
        .context("the manifest path has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, format!("{manifest:#}\n"))
        .with_context(|| format!("writing {}", path.display()))?;
    #[cfg(windows)]
    crate::win::set_registry(&args.browser.registry_key(), &path)
        .with_context(|| format!("setting HKCU\\{}", args.browser.registry_key()))?;
    println!(
        "Registered the ssoxy native messaging host for {browser} in {}.\n\
         The browser will start {}; run this command again if that file moves.\n\
         Next, load the ssoxy extension (ID {EXTENSION_ID}) in {browser}, open the site, click the \
         extension's icon and allow the site.",
        path.display(),
        exe.display()
    );
    Ok(0)
}

pub fn uninstall(args: HostArgs) -> Result<u8> {
    let path = args.browser.manifest_path()?;
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("removing {}", path.display()));
        }
        _ => {}
    }
    #[cfg(windows)]
    crate::win::delete_registry(&args.browser.registry_key())
        .with_context(|| format!("deleting HKCU\\{}", args.browser.registry_key()))?;
    println!(
        "Removed the ssoxy native messaging host for {}.",
        args.browser.name()
    );
    Ok(0)
}
