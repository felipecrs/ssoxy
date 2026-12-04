//! `ssoxy-extension install` and `uninstall`: write the extension for the browser to load, and tell
//! one browser where the native messaging host is. Paths and registry keys are the ones from each
//! browser's native messaging docs: per user by default, machine-wide with `--system`
//! ([Chrome](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging#native-messaging-host-location),
//! [Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
use crate::{ACTIONS_EXTENSION_ID, EXTENSION_ID, HOST_NAME, policy};
use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
#[cfg(unix)]
use ssoxy_core::browser::default_user_data_dir;
use ssoxy_core::policy::Policies;
use ssoxy_core::{browser::scheme, config::BrowserKind};
use std::path::{Path, PathBuf};

pub(crate) const MANIFEST: &str = include_str!("../extension/manifest.json");

/// The extension, built into the binary so a release needs nothing else.
const EXTENSION_FILES: [(&str, &[u8]); 9] = [
    ("manifest.json", MANIFEST.as_bytes()),
    (
        "background.js",
        include_bytes!("../extension/background.js"),
    ),
    ("relay.js", include_bytes!("../extension/relay.js")),
    ("popup.html", include_bytes!("../extension/popup.html")),
    ("popup.js", include_bytes!("../extension/popup.js")),
    ("icon-16.png", include_bytes!("../extension/icon-16.png")),
    ("icon-32.png", include_bytes!("../extension/icon-32.png")),
    ("icon-48.png", include_bytes!("../extension/icon-48.png")),
    ("icon-128.png", include_bytes!("../extension/icon-128.png")),
];

/// The public key of "ssoxy actions", which gives it its own ID, [`ACTIONS_EXTENSION_ID`].
const ACTIONS_KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwcF6i2M3ZE6rBUPPVAWS1iiXLlS9dnSQrxCK+jmNrkGIxSMcLsueOql7SFKNGQrcZpTwpUeHVJHr8XlrOxUvgZ3qirIJn0WiDBEmOhGoZ4TqDpqR4hdWFrUU2pA8CmvHwjADK/QNW35zk3Msae2VtBgOY+6H1yVwHnPzvwG/OE09GWF4KRXFAw+WFRKdSYV4utcj2cIImkK5V3Z3JmUpa3I8vi30ov2x0a+IfWgRkl24Ld/i1mI2drjwunjYT8rnasKtKUt3bYfiICNwnFBvhLz1qDQlTvyy5buyhrTwKmvJfsc0RlYmWoj4EtoMuxJNasiIObuO5TOtpXAncyNN7wIDAQAB";

/// The manifest of "ssoxy actions": the ssoxy extension plus `debugger`, which lets ssoxy drive
/// the tabs it opens (docs/adr/0020-extension-debugger.md), and `webNavigation`, to follow a tab a
/// click opens. `webNavigation` adds no install warning to `debugger`'s.
pub fn actions_manifest() -> String {
    let mut m: serde_json::Value = serde_json::from_str(MANIFEST).expect("the manifest is JSON");
    m["name"] = "ssoxy actions".into();
    m["description"] = "Gives ssoxy on this computer the cookies and pages of the sites you \
        allow, and lets it click on them for you, while the browser runs."
        .into();
    m["key"] = ACTIONS_KEY.into();
    let permissions = m["permissions"].as_array_mut().expect("permissions");
    permissions.extend(["debugger".into(), "webNavigation".into()]);
    format!("{m:#}\n")
}

#[derive(Args, Debug, Clone)]
pub struct HostArgs {
    /// Browser to register the host with.
    #[arg(long, value_enum)]
    pub browser: HostBrowser,
    /// Register the host for every user of this machine, where the browser looks for hosts an
    /// administrator installed, instead of for you. Needs administrator rights (root on macOS and
    /// Linux). For a browser whose NativeMessagingUserLevelHosts policy is off. Run it on an
    /// ssoxy-extension that only administrators can change, such as one in Program Files.
    #[arg(long)]
    pub system: bool,
    /// Write "ssoxy actions" instead of the ssoxy extension: the same, plus the browser's
    /// debugger, so ssoxy-webtools can run actions in your browser without remote debugging. The
    /// browser then shows a "started debugging this browser" bar while an action runs.
    #[arg(long)]
    pub actions: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum HostBrowser {
    Chrome,
    Edge,
    Brave,
    Chromium,
}

impl HostBrowser {
    pub(crate) fn kind(self) -> BrowserKind {
        match self {
            Self::Chrome => BrowserKind::Chrome,
            Self::Edge => BrowserKind::Edge,
            Self::Brave => BrowserKind::Brave,
            Self::Chromium => BrowserKind::Chromium,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        self.kind().id()
    }

    fn extensions_page(self) -> String {
        format!("{}://extensions", scheme(self.kind()))
    }

    /// The manifest file. On macOS and Linux it goes in the directory the browser looks in: the
    /// `NativeMessagingHosts` directory of its user data directory, which the `UserDataDir` policy
    /// can move, or its machine-wide directory. On Windows it can go anywhere, so under ssoxy's own
    /// directory, with the registry pointing at it: the local data directory, or Program Files for
    /// `--system`, which only administrators can change.
    fn manifest_path(self, system: bool) -> Result<PathBuf> {
        let file = format!("{HOST_NAME}.json");
        if system {
            return Ok(self.system_dir()?.join(file));
        }
        #[cfg(unix)]
        let dir = default_user_data_dir(self.kind());
        #[cfg(windows)]
        let dir = dirs::data_local_dir().map(|d| d.join("ssoxy").join(self.name()));
        let dir = dir.context("could not find this user's home directory")?;
        Ok(dir.join("NativeMessagingHosts").join(file))
    }

    /// The browser's Flathub app ID, and its profile folder in the app's config.
    #[cfg(unix)]
    pub(crate) fn flatpak(self) -> (&'static str, &'static str) {
        match self {
            Self::Chrome => ("com.google.Chrome", "google-chrome"),
            Self::Edge => ("com.microsoft.Edge", "microsoft-edge"),
            Self::Brave => ("com.brave.Browser", "BraveSoftware/Brave-Browser"),
            Self::Chromium => ("org.chromium.Chromium", "chromium"),
        }
    }

    /// The browser's snap, for those that have one.
    #[cfg(unix)]
    pub(crate) fn snap(self) -> Option<&'static str> {
        match self {
            Self::Chromium => Some("chromium"),
            Self::Brave => Some("brave"),
            Self::Chrome | Self::Edge => None,
        }
    }

    /// The user manifest for the browser's Flathub Flatpak, if that is installed: the app sees
    /// `~/.var/app/<id>/config` as `~/.config`, and looks for hosts only in there (checked with
    /// Chromium 158 from Flathub).
    #[cfg(target_os = "linux")]
    fn flatpak_manifest(self) -> Option<PathBuf> {
        let (id, profile) = self.flatpak();
        let app = dirs::home_dir()?.join(".var/app").join(id);
        let dir = app
            .join("config")
            .join(profile)
            .join("NativeMessagingHosts");
        app.is_dir().then(|| dir.join(format!("{HOST_NAME}.json")))
    }

    /// Where the browser looks for hosts installed for every user. Brave shares Chromium's: Brave
    /// does not override Chromium's `DIR_NATIVE_MESSAGING`
    /// ([brave-core](https://github.com/brave/brave-core/blob/master/chromium_src/chrome/common/chrome_paths.cc)),
    /// as it shares Chromium's registry key on Windows.
    fn system_dir(self) -> Result<PathBuf> {
        if cfg!(windows) {
            let [program_files, _] = ssoxy_core::browser::program_files();
            let dir = program_files.context("could not find Program Files")?;
            return Ok(dir
                .join("ssoxy")
                .join(self.name())
                .join("NativeMessagingHosts"));
        }
        let dir = match (cfg!(target_os = "macos"), self) {
            (true, Self::Chrome) => "/Library/Google/Chrome/NativeMessagingHosts",
            (true, Self::Edge) => "/Library/Microsoft/Edge/NativeMessagingHosts",
            (true, Self::Brave | Self::Chromium) => {
                "/Library/Application Support/Chromium/NativeMessagingHosts"
            }
            (false, Self::Chrome) => "/etc/opt/chrome/native-messaging-hosts",
            (false, Self::Edge) => "/etc/opt/edge/native-messaging-hosts",
            (false, Self::Brave | Self::Chromium) => "/etc/chromium/native-messaging-hosts",
        };
        Ok(dir.into())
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

    /// The browser's policies that stop the extension from working, one sentence each.
    pub(crate) fn policy_problems(self, policies: &Policies) -> Vec<String> {
        let system = self.manifest_path(true).is_ok_and(|p| p.exists());
        policy::problems(policies, self.kind().name(), system)
    }

    /// The browser's policy files ssoxy found but couldn't read, said as a sentence.
    pub(crate) fn unread_policies(self, policies: &Policies) -> Option<String> {
        let unread = policies.unread().join(" and ");
        (!unread.is_empty()).then(|| {
            format!(
                "ssoxy couldn't read {}'s policies in {unread}, so it can't tell whether they stop \
                 the extension; {}://policy lists every policy in force",
                self.kind().name(),
                scheme(self.kind())
            )
        })
    }
}

/// One host manifest `install` wrote.
pub(crate) struct Registration {
    pub browser: HostBrowser,
    pub system: bool,
    /// The program it starts, `None` if the manifest is unreadable.
    pub host: Option<PathBuf>,
}

/// Each host manifest there is, the user's and the machine's.
pub(crate) fn registered() -> Vec<Registration> {
    let all = HostBrowser::value_variants().iter();
    all.flat_map(|&browser| [false, true].map(move |system| (browser, system)))
        .filter_map(|(browser, system)| {
            let manifest = std::fs::read(browser.manifest_path(system).ok()?).ok()?;
            let host = serde_json::from_slice::<serde_json::Value>(&manifest)
                .ok()
                .and_then(|m| Some(PathBuf::from(m["path"].as_str()?)));
            Some(Registration {
                browser,
                system,
                host,
            })
        })
        .collect()
}

/// Where `install` writes the extension, or "ssoxy actions", for the browser to load unpacked.
fn extension_dir(actions: bool) -> Result<PathBuf> {
    let dir = dirs::data_local_dir().context("could not find this user's home directory")?;
    let name = if actions {
        "extension-actions"
    } else {
        "extension"
    };
    Ok(dir.join("ssoxy").join(name))
}

/// Writes `path`, creating its folders. A `shared` file is for every user to read whatever the
/// umask: 0644, in folders this creates with 0755.
fn write(path: &Path, contents: impl AsRef<[u8]>, shared: bool) -> Result<()> {
    let dir = path.parent().context("the path has no directory")?;
    let created: Vec<_> = dir.ancestors().take_while(|d| !d.exists()).collect();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    if shared {
        use std::os::unix::fs::PermissionsExt;
        let set = |p: &Path, mode| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
                .with_context(|| format!("setting the permissions of {}", p.display()))
        };
        for d in created {
            set(d, 0o755)?;
        }
        set(path, 0o644)?;
    }
    #[cfg(windows)]
    let _ = (shared, created);
    Ok(())
}

/// Whether someone other than an administrator may be able to change the program at `host`, which
/// a machine-wide host starts for every user. On Unix, when root doesn't own it or a folder on the
/// way, or others may write to one (a sticky folder such as /tmp aside). On Windows, when it is
/// outside Program Files, which only administrators can change by default. Not the Windows folder:
/// users can create files in some of its folders, such as Temp and Tasks.
fn changeable(host: &Path) -> bool {
    let real = std::fs::canonicalize(host).unwrap_or_else(|_| host.to_owned());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        [host, real.as_path()]
            .into_iter()
            .flat_map(Path::ancestors)
            .any(|p| {
                std::fs::symlink_metadata(p).is_ok_and(|m| {
                    let others = !m.is_symlink() && m.mode() & 0o1002 == 0o002;
                    m.uid() != 0 || others
                })
            })
    }
    #[cfg(windows)]
    {
        let safe = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"];
        !safe
            .iter()
            .filter_map(std::env::var_os)
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .any(|d| real.starts_with(d))
    }
}

pub fn install(args: HostArgs) -> Result<u8> {
    let (browser, page) = (args.browser.name(), args.browser.extensions_page());
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let host = ssoxy_core::shim::stable_exe(&exe);
    let path = args.browser.manifest_path(args.system)?;
    let origins =
        [EXTENSION_ID, ACTIONS_EXTENSION_ID].map(|id| format!("chrome-extension://{id}/"));
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "ssoxy: hands the cookies of the sites you allow to `ssoxy run`",
        "path": host,
        "type": "stdio",
        "allowed_origins": origins,
    });
    let manifest = format!("{manifest:#}\n");
    write(&path, &manifest, args.system).map_err(|e| needs_admin(e, args.system))?;
    #[cfg(target_os = "linux")]
    let flatpak = (!args.system)
        .then(|| args.browser.flatpak_manifest())
        .flatten();
    #[cfg(target_os = "linux")]
    if let Some(p) = &flatpak {
        write(p, &manifest, false)?;
    }
    #[cfg(windows)]
    crate::win::set_registry(args.system, &args.browser.registry_key(), &path)
        .with_context(|| format!("setting {}", hive_key(args.system, args.browser)))
        .map_err(|e| needs_admin(e, args.system))?;
    let moves = if host == exe {
        "; run this command again if that file moves or an upgrade removes it"
    } else {
        ", a link that follows upgrades"
    };
    if args.system {
        println!(
            "Registered the ssoxy native messaging host for {browser}, for every user of this \
             machine: it starts {}{moves}.",
            host.display()
        );
        if changeable(&host) {
            let safe = if cfg!(windows) {
                "Program Files"
            } else {
                "/usr/local/bin"
            };
            println!(
                "Someone other than an administrator can change that program or a folder it is \
                 in, and every user's browser would run what they put there. On a machine others \
                 use, put ssoxy-extension in a folder only administrators can change, such as \
                 {safe}, and run this command from there."
            );
        }
        println!(
            "Each user still loads the extension: `ssoxy-extension install --browser {browser}` \
             writes it and says how, unless IT installs it by policy."
        );
    } else {
        let ext = extension_dir(args.actions)?;
        let actions = actions_manifest();
        for (name, contents) in EXTENSION_FILES {
            let contents = match (args.actions, name) {
                (true, "manifest.json") => actions.as_bytes(),
                _ => contents,
            };
            write(&ext.join(name), contents, false)?;
        }
        let ext = ext.display();
        let (what, id) = match args.actions {
            true => ("ssoxy actions", ACTIONS_EXTENSION_ID),
            false => ("ssoxy", EXTENSION_ID),
        };
        println!(
            "Registered the ssoxy native messaging host for {browser}: it starts {}{moves}.\n\
             Wrote the {what} extension to {ext}.\n\
             \n\
             Load it in each {browser} profile you use with ssoxy, once:\n\
             1. Open {page}\n\
             2. Turn on Developer mode.\n\
             3. Click \"Load unpacked\" and choose {ext}\n\
             It shows up as {what}, ID {id}. If it was already loaded, click its reload button \
             instead, to pick up this version.\n\
             \n\
             Then open the site you use with ssoxy, click the {what} icon in the toolbar (under \
             the puzzle piece) and allow the site.",
            host.display()
        );
        if args.actions {
            println!(
                "\nssoxy actions does all the ssoxy extension does: remove ssoxy from {page}, so \
                 only one of them serves ssoxy. While ssoxy-webtools runs an action, {browser} \
                 shows \"ssoxy actions started debugging this browser\" on every tab; its Cancel \
                 button stops the action."
            );
        }
        #[cfg(target_os = "linux")]
        if let Some(p) = &flatpak {
            println!(
                "Also registered it for {browser}'s Flatpak, in {}.",
                p.display()
            );
        }
    }
    if cfg!(target_os = "linux")
        && args.browser == HostBrowser::Chromium
        && Path::new("/snap/bin/chromium").exists()
    {
        // Checked with Chromium 158 from the Snap Store: see the docs section.
        println!(
            "\nChromium here is a snap: it runs only a host registered for every user, from a \
             folder in your home that isn't hidden, and loads the extension only from such a \
             folder. {}#snap-and-flatpak-browsers says how.",
            policy::DOC
        );
    }
    let policies = Policies::read(args.browser.kind());
    let problems = args.browser.policy_problems(&policies);
    if !problems.is_empty() {
        println!(
            "\nYour organization's policies for {} stop this from working:",
            args.browser.kind().name()
        );
        for p in problems {
            println!("- {p}");
        }
        println!(
            "Ask IT for the change, or use another ssoxy method: {}. {}://policy lists every \
             policy in force.",
            policy::DOC,
            scheme(args.browser.kind())
        );
    }
    if let Some(unread) = args.browser.unread_policies(&policies) {
        println!("\n{unread}.");
    }
    if ssoxy_core::policy::cloud_enrolled(args.browser.kind(), &policies) {
        println!(
            "\nChrome is enrolled in Chrome Enterprise Core, so policies from Google's Admin \
             console apply too, and ssoxy can't read those. If the extension doesn't load or \
             connect, chrome://policy lists every policy in force."
        );
    }
    Ok(0)
}

/// Says that `--system` needs administrator rights when writing failed for lack of them.
fn needs_admin(e: anyhow::Error, system: bool) -> anyhow::Error {
    let denied = e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
    });
    if system && denied {
        let how = if cfg!(windows) {
            "from an elevated terminal"
        } else {
            "as root (sudo)"
        };
        return e.context(format!("--system needs administrator rights: run it {how}"));
    }
    e
}

#[cfg(windows)]
fn hive_key(system: bool, browser: HostBrowser) -> String {
    let hive = if system { "HKLM" } else { "HKCU" };
    format!(r"{hive}\{}", browser.registry_key())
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
    let path = args.browser.manifest_path(args.system)?;
    remove(&path).map_err(|e| needs_admin(e, args.system))?;
    #[cfg(target_os = "linux")]
    if let Some(p) = args.browser.flatpak_manifest().filter(|_| !args.system) {
        remove(&p)?;
    }
    // The directories `install` made for the manifest; a browser's own are never empty.
    for dir in path.ancestors().skip(1).take(2) {
        let _ = std::fs::remove_dir(dir);
    }
    #[cfg(windows)]
    {
        // Brave and Chromium share a key: leave it to the other one if that is still installed.
        let key = args.browser.registry_key();
        let other = HostBrowser::value_variants().iter().find(|b| {
            b.registry_key() == key && b.manifest_path(args.system).is_ok_and(|p| p.exists())
        });
        match other {
            Some(other) => {
                crate::win::set_registry(args.system, &key, &other.manifest_path(args.system)?)
            }
            None => crate::win::delete_registry(args.system, &key),
        }
        .with_context(|| format!("updating {}", hive_key(args.system, args.browser)))
        .map_err(|e| needs_admin(e, args.system))?;
    }
    let whose = if args.system { " for every user" } else { "" };
    println!(
        "Removed the ssoxy native messaging host for {}{whose}.",
        args.browser.name()
    );
    let shares = match args.browser {
        HostBrowser::Brave => Some(HostBrowser::Chromium),
        HostBrowser::Chromium => Some(HostBrowser::Brave),
        _ => None,
    };
    if let Some(other) = shares.filter(|_| args.system && !cfg!(windows)) {
        println!(
            "{0} reads that same file, so {0} no longer finds the host either. If {0} still needs \
             it, run `sudo ssoxy-extension install --system --browser {1}`.",
            other.kind().name(),
            other.name()
        );
    }
    for ext in [extension_dir(false)?, extension_dir(true)?] {
        // The extension's files are the user's: `--system` runs as an administrator. A
        // machine-wide host still serves this user, who still loads the extension from there.
        if args.system || !registered().is_empty() || !ext.exists() {
            continue;
        }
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

    #[test]
    fn embeds_an_extension_whose_manifest_names_its_files() {
        let manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        let has = |f: &serde_json::Value| {
            EXTENSION_FILES
                .iter()
                .any(|(name, _)| Some(*name) == f.as_str())
        };
        assert!(has(&manifest["background"]["service_worker"]));
        assert!(has(&manifest["action"]["default_popup"]));
        let icons = [&manifest["icons"], &manifest["action"]["default_icon"]];
        for icon in icons.iter().flat_map(|i| i.as_object().unwrap().values()) {
            assert!(has(icon), "{icon} is not embedded");
        }
    }

    #[test]
    fn machine_wide_manifests_go_where_the_browsers_look() {
        let path = |b: HostBrowser| b.manifest_path(true).unwrap();
        let file = format!("{HOST_NAME}.json");
        if cfg!(windows) {
            assert!(
                path(HostBrowser::Edge)
                    .ends_with(format!(r"ssoxy\edge\NativeMessagingHosts\{file}"))
            );
        } else if cfg!(target_os = "macos") {
            assert_eq!(
                path(HostBrowser::Chrome),
                Path::new("/Library/Google/Chrome/NativeMessagingHosts").join(&file)
            );
        } else {
            assert_eq!(
                path(HostBrowser::Edge),
                Path::new("/etc/opt/edge/native-messaging-hosts").join(&file)
            );
            assert_eq!(path(HostBrowser::Brave), path(HostBrowser::Chromium));
        }
    }

    #[test]
    fn a_machine_wide_host_should_be_where_only_administrators_change_it() {
        let system = if cfg!(windows) {
            PathBuf::from(std::env::var_os("ProgramFiles").unwrap())
        } else {
            "/bin/sh".into()
        };
        assert!(!changeable(&system));
        #[cfg(windows)]
        {
            let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            assert!(
                changeable(&windows.join("Temp")),
                "users create files there"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("ssoxy-extension");
        std::fs::write(&mine, "").unwrap();
        #[cfg(unix)]
        let root = unsafe { libc::getuid() } == 0;
        #[cfg(windows)]
        let root = false;
        // Root owns a file root writes, in a sticky /tmp.
        if !root {
            assert!(changeable(&mine));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_file_is_readable_by_everyone_whatever_the_umask() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/host.json");
        // SAFETY: umask has no preconditions; the test restores it.
        let old = unsafe { libc::umask(0o077) };
        let wrote = write(&file, "{}", true);
        unsafe { libc::umask(old) };
        wrote.unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o644);
        assert_eq!(mode(&dir.path().join("a/b")), 0o755);
        assert_eq!(mode(&dir.path().join("a")), 0o755);
    }
}
