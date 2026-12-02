//! `ssoxy-extension install` and `uninstall`: write the extension for the browser to load, and tell
//! one browser where the native messaging host is. Paths and registry keys are the user-level ones
//! from each browser's native messaging docs.
use crate::{EXTENSION_ID, HOST_NAME};
use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use std::path::{Path, PathBuf};

/// The extension, built into the binary so a release needs nothing else.
const EXTENSION_FILES: [(&str, &str); 4] = [
    ("manifest.json", include_str!("../extension/manifest.json")),
    ("background.js", include_str!("../extension/background.js")),
    ("popup.html", include_str!("../extension/popup.html")),
    ("popup.js", include_str!("../extension/popup.js")),
];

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
    Chromium,
}

impl HostBrowser {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Brave => "brave",
            Self::Chromium => "chromium",
        }
    }

    fn extensions_page(self) -> &'static str {
        match self {
            Self::Edge => "edge://extensions",
            Self::Brave => "brave://extensions",
            Self::Chrome | Self::Chromium => "chrome://extensions",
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
                Self::Chromium => "Chromium",
            })
        });
        #[cfg(all(unix, not(target_os = "macos")))]
        let dir = dirs::config_dir().map(|d| {
            d.join(match self {
                Self::Chrome => "google-chrome",
                Self::Edge => "microsoft-edge",
                Self::Brave => "BraveSoftware/Brave-Browser",
                Self::Chromium => "chromium",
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
            Self::Brave | Self::Chromium => "Chromium",
        };
        format!(r"Software\{vendor}\NativeMessagingHosts\{HOST_NAME}")
    }
}

/// Whether a host manifest exists for any supported browser.
pub(crate) fn any_installed() -> bool {
    HostBrowser::value_variants()
        .iter()
        .any(|b| b.manifest_path().is_ok_and(|p| p.exists()))
}

/// A registration whose host program is gone, because it moved or an upgrade removed that
/// version, with the program it names.
pub(crate) fn missing_host() -> Option<(HostBrowser, PathBuf)> {
    HostBrowser::value_variants().iter().find_map(|&b| {
        let manifest = std::fs::read(b.manifest_path().ok()?).ok()?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest).ok()?;
        let host = PathBuf::from(manifest["path"].as_str()?);
        (!host.exists()).then_some((b, host))
    })
}

/// Where `install` writes the extension for the browser to load unpacked.
fn extension_dir() -> Result<PathBuf> {
    let dir = dirs::data_local_dir().context("could not find this user's home directory")?;
    Ok(dir.join("ssoxy").join("extension"))
}

/// The program the browser should start: `exe`, or a `latest` link that resolves to it. mise keeps
/// such a link next to the versions it installs and removes a version some time after upgrading
/// from it, so the link keeps the registration working where `exe`'s own path would break.
fn host_path(exe: &Path) -> PathBuf {
    let Ok(real) = exe.canonicalize() else {
        return exe.to_owned();
    };
    exe.ancestors()
        .skip(1)
        .filter_map(|version| {
            let rest = exe.strip_prefix(version).ok()?;
            Some(version.parent()?.join("latest").join(rest))
        })
        .find(|link| link != exe && link.canonicalize().is_ok_and(|l| l == real))
        .unwrap_or_else(|| exe.to_owned())
}

fn write(path: &Path, contents: &str) -> Result<()> {
    let dir = path.parent().context("the path has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))
}

pub fn install(args: HostArgs) -> Result<u8> {
    let (browser, page) = (args.browser.name(), args.browser.extensions_page());
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let host = host_path(&exe);
    let path = args.browser.manifest_path()?;
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "ssoxy: hands the cookies of the sites you allow to `ssoxy run`",
        "path": host,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    write(&path, &format!("{manifest:#}\n"))?;
    #[cfg(windows)]
    crate::win::set_registry(&args.browser.registry_key(), &path)
        .with_context(|| format!("setting HKCU\\{}", args.browser.registry_key()))?;
    let ext = extension_dir()?;
    for (name, contents) in EXTENSION_FILES {
        write(&ext.join(name), contents)?;
    }
    let moves = if host == exe {
        "; run this command again if that file moves or an upgrade removes it"
    } else {
        ", a link that follows upgrades"
    };
    let ext = ext.display();
    println!(
        "Registered the ssoxy native messaging host for {browser}: it starts {}{moves}.\n\
         Wrote the ssoxy extension to {ext}.\n\
         \n\
         Load it in each {browser} profile you use with ssoxy, once:\n\
         1. Open {page}\n\
         2. Turn on Developer mode.\n\
         3. Click \"Load unpacked\" and choose {ext}\n\
         It shows up as ssoxy, ID {EXTENSION_ID}. If it was already loaded, click its reload \
         button instead, to pick up this version.\n\
         \n\
         Then open the site you use with ssoxy, click the ssoxy icon in the toolbar (under the \
         puzzle piece) and allow the site.",
        host.display()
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
    {
        // The manifest's directories are ssoxy's own here (elsewhere, the browser's). Only empty
        // ones go.
        for dir in path.ancestors().skip(1).take(2) {
            let _ = std::fs::remove_dir(dir);
        }
        // Brave and Chromium share a key: leave it to the other one if that is still installed.
        let key = args.browser.registry_key();
        let other = HostBrowser::value_variants()
            .iter()
            .find(|b| b.registry_key() == key && b.manifest_path().is_ok_and(|p| p.exists()));
        match other {
            Some(other) => crate::win::set_registry(&key, &other.manifest_path()?),
            None => crate::win::delete_registry(&key),
        }
        .with_context(|| format!("updating HKCU\\{key}"))?;
    }
    println!(
        "Removed the ssoxy native messaging host for {}.",
        args.browser.name()
    );
    let ext = extension_dir()?;
    if !any_installed() && ext.exists() {
        std::fs::remove_dir_all(&ext).with_context(|| format!("removing {}", ext.display()))?;
        println!(
            "Removed the ssoxy extension's files from {}. Remove the extension on {} too.",
            ext.display(),
            args.browser.extensions_page()
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_a_latest_link_that_resolves_to_this_binary() {
        let root = tempfile::tempdir().unwrap();
        let version = root.path().join("tool").join("1.2.3");
        std::fs::create_dir_all(&version).unwrap();
        let exe = version.join("ssoxy-extension");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(host_path(&exe), exe, "no link: the binary itself");

        let latest = root.path().join("tool").join("latest");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&version, &latest).unwrap();
        // A junction, as mise makes on Windows; unlike a symlink it needs no privilege.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([&latest, &version])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(host_path(&exe), latest.join("ssoxy-extension"));

        let older = root.path().join("tool").join("1.2.2");
        std::fs::create_dir_all(&older).unwrap();
        let older = older.join("ssoxy-extension");
        std::fs::write(&older, "").unwrap();
        assert_eq!(
            host_path(&older),
            older,
            "a link to another version is not this binary"
        );
    }

    #[test]
    fn embeds_an_extension_whose_manifest_names_its_files() {
        let manifest: serde_json::Value = serde_json::from_str(EXTENSION_FILES[0].1).unwrap();
        let has = |f: &str| EXTENSION_FILES.iter().any(|(name, _)| *name == f);
        assert!(has(manifest["background"]["service_worker"]
            .as_str()
            .unwrap()));
        assert!(has(manifest["action"]["default_popup"].as_str().unwrap()));
    }
}
