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

/// Each browser that has a host manifest, with the program it starts (`None` if unreadable).
pub(crate) fn registered() -> Vec<(HostBrowser, Option<PathBuf>)> {
    HostBrowser::value_variants()
        .iter()
        .filter_map(|&b| {
            let manifest = std::fs::read(b.manifest_path().ok()?).ok()?;
            let host = serde_json::from_slice::<serde_json::Value>(&manifest)
                .ok()
                .and_then(|m| Some(PathBuf::from(m["path"].as_str()?)));
            Some((b, host))
        })
        .collect()
}

/// Where `install` writes the extension for the browser to load unpacked.
fn extension_dir() -> Result<PathBuf> {
    let dir = dirs::data_local_dir().context("could not find this user's home directory")?;
    Ok(dir.join("ssoxy").join("extension"))
}

/// The program the browser should start: `exe`, or a link that resolves to it in the
/// `installs/<tool>/` directory of mise that holds `exe`'s version. mise removes a version some
/// time after upgrading from it, so a link keeps the registration working where `exe`'s own path
/// would break. `global` follows the version `mise use -g` selects, the one `ssoxy-extension run`
/// gets in a terminal; `latest` is the newest installed. A link anywhere else is ignored: whoever
/// can write next to it could later point it at another program.
fn host_path(exe: &Path) -> PathBuf {
    let Ok(real) = exe.canonicalize() else {
        return exe.to_owned();
    };
    exe.ancestors()
        .skip(1)
        .filter_map(|version| {
            let tool = version.parent()?;
            if tool.parent()?.file_name()? != "installs" {
                return None;
            }
            Some((tool, exe.strip_prefix(version).ok()?))
        })
        .flat_map(|(tool, rest)| ["global", "latest"].map(|link| tool.join(link).join(rest)))
        .find(|link| link.canonicalize().is_ok_and(|l| l == real))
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

/// Removes the file at `path`, if there is one.
fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

pub fn uninstall(args: HostArgs) -> Result<u8> {
    let path = args.browser.manifest_path()?;
    remove(&path)?;
    // The directories `install` made for the manifest; a browser's own are never empty.
    for dir in path.ancestors().skip(1).take(2) {
        let _ = std::fs::remove_dir(dir);
    }
    #[cfg(windows)]
    {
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
    if registered().is_empty() && ext.exists() {
        // Only the files `install` wrote, in case the user keeps something of theirs there.
        for (name, _) in EXTENSION_FILES {
            remove(&ext.join(name))?;
        }
        let _ = std::fs::remove_dir(&ext);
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

    /// A link at `link` to the directory `to`, as mise makes them.
    fn link(to: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        // A junction, as mise makes on Windows; unlike a symlink it needs no privilege.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([link, to])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn registers_a_mise_link_that_resolves_to_this_binary() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("installs").join("ssoxy-extension");
        let version = tool.join("1.2.3");
        std::fs::create_dir_all(&version).unwrap();
        let exe = version.join("ssoxy-extension");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(host_path(&exe), exe, "no link: the binary itself");

        link(&version, &tool.join("latest"));
        assert_eq!(host_path(&exe), tool.join("latest").join("ssoxy-extension"));
        link(&version, &tool.join("global"));
        let global = tool.join("global").join("ssoxy-extension");
        assert_eq!(host_path(&exe), global, "`mise use -g` comes first");
        assert_eq!(host_path(&global), global, "also when run through it");

        let older = tool.join("1.2.2");
        std::fs::create_dir_all(&older).unwrap();
        let older = older.join("ssoxy-extension");
        std::fs::write(&older, "").unwrap();
        assert_eq!(
            host_path(&older),
            older,
            "a link to another version is not this binary"
        );

        // Not mise's: another user could plant /tmp/global next to /tmp/x/ssoxy-extension.
        let loose = root.path().join("x");
        std::fs::create_dir_all(&loose).unwrap();
        std::fs::write(loose.join("ssoxy-extension"), "").unwrap();
        link(&loose, &root.path().join("global"));
        let exe = loose.join("ssoxy-extension");
        assert_eq!(host_path(&exe), exe, "a link outside an installs directory");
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
