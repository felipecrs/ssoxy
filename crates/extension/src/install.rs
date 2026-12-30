//! `ssoxy setup` and `uninstall`: tell one browser where the native messaging host is,
//! and add the extension from its store (see `store.rs`) or write it for the browser to load
//! unpacked. The host's paths and registry keys are the ones from each
//! browser's native messaging docs: per user by default, machine-wide with `--system`
//! ([Chrome](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging#native-messaging-host-location),
//! [Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
use crate::{
    CHROME_WEB_STORE_ID, EDGE_ADD_ONS_ID, EXTENSION_ID, HOST_NAME, policy,
    store::{self, Store},
};
use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use serde::Serialize;
use ssoxy_core::browser::default_user_data_dir;
use ssoxy_core::output::{self, Json};
use ssoxy_core::policy::Policies;
use ssoxy_core::settings::Paths;
use ssoxy_core::{browser::scheme, config::BrowserKind};
use std::path::{Path, PathBuf};

pub(crate) const MANIFEST: &str = include_str!("../extension/manifest.json");
/// The popup's copy of the Public Suffix List, which the "no cookies" hint reads too.
pub(crate) const SUFFIXES: &str = include_str!("../extension/suffixes.js");

/// The extension, built into the binary so a release needs nothing else.
const EXTENSION_FILES: [(&str, &[u8]); 19] = [
    ("manifest.json", MANIFEST.as_bytes()),
    (
        "background.js",
        include_bytes!("../extension/background.js"),
    ),
    ("act.js", include_bytes!("../extension/act.js")),
    ("group.html", include_bytes!("../extension/group.html")),
    ("popup.html", include_bytes!("../extension/popup.html")),
    ("popup.js", include_bytes!("../extension/popup.js")),
    ("sites.js", include_bytes!("../extension/sites.js")),
    ("scopes.js", include_bytes!("../extension/scopes.js")),
    ("wanted.js", include_bytes!("../extension/wanted.js")),
    ("suffixes.js", SUFFIXES.as_bytes()),
    ("options.html", include_bytes!("../extension/options.html")),
    ("options.js", include_bytes!("../extension/options.js")),
    ("welcome.html", include_bytes!("../extension/welcome.html")),
    ("welcome.js", include_bytes!("../extension/welcome.js")),
    ("ssoxy.css", include_bytes!("../extension/ssoxy.css")),
    ("icon-16.png", include_bytes!("../extension/icon-16.png")),
    ("icon-32.png", include_bytes!("../extension/icon-32.png")),
    ("icon-48.png", include_bytes!("../extension/icon-48.png")),
    ("icon-128.png", include_bytes!("../extension/icon-128.png")),
];

/// `ssoxy setup`.
#[derive(Args, Debug, Clone)]
pub struct SetupArgs {
    /// Register the native messaging host for this browser and add the extension to it. Without
    /// it, `setup` only checks, and changes nothing.
    #[arg(long, value_enum)]
    pub browser: Option<HostBrowser>,
    /// Register the host for every user of this machine, where the browser looks for hosts an
    /// administrator installed, instead of for you. Needs administrator rights (root on macOS and
    /// Linux). For a browser whose NativeMessagingUserLevelHosts policy is off. Run it on an
    /// ssoxy that only administrators can change, such as one in Program Files.
    #[arg(long, requires = "browser")]
    pub system: bool,
    /// Write the extension for you to load unpacked in Developer mode, instead of having the
    /// browser add it from its store. For a browser that can't reach the store, or to try a change
    /// to the extension.
    #[arg(long, requires = "browser", conflicts_with = "system")]
    pub unpacked: bool,
    /// List every file written and registry value set, and change nothing.
    #[arg(long, requires = "browser")]
    pub dry_run: bool,
    #[command(flatten)]
    pub json: Json,
}

/// `ssoxy uninstall`.
#[derive(Args, Debug, Clone)]
pub struct UninstallArgs {
    /// The browser whose native messaging host registration to remove.
    #[arg(long, value_enum)]
    pub browser: HostBrowser,
    /// Remove the registration made for every user of this machine (`setup --system`), instead of
    /// yours. Needs administrator rights.
    #[arg(long)]
    pub system: bool,
    /// List every file and registry key that would be removed, and change nothing.
    #[arg(long)]
    pub dry_run: bool,
    #[command(flatten)]
    pub json: Json,
}

/// What registering the host answers (`data` of `setup --browser`): the host it registered and what
/// is left for the user.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Installed {
    /// The browser the native messaging host was registered for, by its id.
    pub browser: String,
    /// Registered for every user of the machine.
    pub system: bool,
    /// The native messaging host's manifest file.
    pub manifest: String,
    /// The program the browser starts as the host.
    pub program: String,
    /// Where the extension was written, for the user to load unpacked; none when the browser adds
    /// it from its store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_dir: Option<String>,
    /// What the user has to do or know next, in the order to say it. The same text a person
    /// reads on stderr.
    pub messages: Vec<String>,
}

/// What `uninstall` answers (`data`).
#[derive(Serialize, schemars::JsonSchema)]
pub struct Uninstalled {
    /// The browser whose native messaging host was removed, by its id.
    pub browser: String,
    /// Removed for every user of the machine.
    pub system: bool,
    /// What the user has to do or know next, as for `setup`.
    pub messages: Vec<String>,
    /// With `--dry-run`, each file or registry value `uninstall` would remove, and none was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub would: Vec<String>,
}

/// Adds a line to the messages `setup` or `uninstall` answers with.
macro_rules! say {
    ($notes:expr, $($arg:tt)*) => {
        $notes.push(format!($($arg)*))
    };
}

/// The messages as a person reads them, on stderr, with `--json` too: `data` holds them as well.
pub(crate) fn tell(notes: &[String]) {
    if notes.is_empty() {
        return;
    }
    ssoxy_core::eprintln!("{}", notes.join("\n"));
}

/// What `register` and `unregister` act on.
#[derive(Clone, Debug)]
pub(crate) struct HostArgs {
    pub browser: HostBrowser,
    pub system: bool,
}

/// What `setup` and `uninstall` change, each through one of these methods, so that `--dry-run`
/// lists a change without making it.
#[derive(Clone, Copy, Debug)]
pub struct Changes {
    pub dry_run: bool,
}

impl Changes {
    /// Writes `path` (see [`write`]), or says it would.
    pub(crate) fn write(self, path: &Path, contents: impl AsRef<[u8]>, shared: bool) -> Result<()> {
        if self.dry_run {
            output::would(format!("would write {}", path.display()));
            return Ok(());
        }
        write(path, contents, shared)
    }

    /// Removes the file `path`, if there is one (see [`remove`]), or says it would.
    pub(crate) fn remove(self, path: &Path) -> Result<()> {
        if self.dry_run {
            if path.exists() {
                output::would(format!("would remove {}", path.display()));
            }
            return Ok(());
        }
        remove(path)
    }

    /// Removes the folders `path` is in, as far as `levels` and while they are empty: the ones
    /// `write` made for it, never a browser's own.
    pub(crate) fn tidy(self, path: &Path, levels: usize) {
        if self.dry_run {
            return;
        }
        for dir in path.ancestors().skip(1).take(levels) {
            let _ = std::fs::remove_dir(dir);
        }
    }

    /// Sets the registry value `name` (the default if `None`) of `subkey`, or says it would.
    #[cfg(windows)]
    pub(crate) fn set_registry(
        self,
        machine: bool,
        subkey: &str,
        name: Option<&str>,
        value: impl AsRef<std::ffi::OsStr>,
    ) -> std::io::Result<()> {
        if self.dry_run {
            let hive = if machine { "HKLM" } else { "HKCU" };
            let value = value.as_ref().to_string_lossy();
            output::would(format!(
                r"would set {hive}\{subkey} {} to {value}",
                name.unwrap_or("(default)")
            ));
            return Ok(());
        }
        crate::win::set_registry(machine, subkey, name, value)
    }

    /// Deletes the registry key `subkey` if it is there, or says it would: whether it was.
    #[cfg(windows)]
    pub(crate) fn delete_registry(self, machine: bool, subkey: &str) -> std::io::Result<bool> {
        if self.dry_run {
            let there = crate::win::registry_has(machine, subkey, "")
                || crate::win::registry_has(machine, subkey, "update_url");
            if there {
                let hive = if machine { "HKLM" } else { "HKCU" };
                output::would(format!(r"would delete {hive}\{subkey}"));
            }
            return Ok(there);
        }
        crate::win::delete_registry(machine, subkey)
    }
}

/// The operating system whose folders a browser reads hosts from, as a value so a test can ask for
/// another one's.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Linux
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum HostBrowser {
    Chrome,
    Edge,
    Brave,
    // The standalone Brave Origin. Its extension says it is Brave, as Brave's does, so the host
    // tells them apart by the browser that started it (ADR 0083). Not a doc comment: clap would
    // turn every browser's `--browser` help into a list to show it.
    BraveOrigin,
    Chromium,
}

impl HostBrowser {
    /// The browser of `kind`, if the ssoxy extension runs in it.
    pub fn of(kind: BrowserKind) -> Option<Self> {
        Self::value_variants()
            .iter()
            .copied()
            .find(|b| b.kind() == kind)
    }

    pub fn kind(self) -> BrowserKind {
        match self {
            Self::Chrome => BrowserKind::Chrome,
            Self::Edge => BrowserKind::Edge,
            Self::Brave => BrowserKind::Brave,
            Self::BraveOrigin => BrowserKind::BraveOrigin,
            Self::Chromium => BrowserKind::Chromium,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        self.kind().id()
    }

    /// The browser the extension runs in, when it says it is `self` and `exe` gives the executable
    /// of the browser that started the host. Brave Origin has Brave's brands and `navigator.brave`,
    /// so its extension says it is Brave (checked in both 159.0.8154.107, headless), and the
    /// executable, named as Brave's is, tells by where it is installed (ADR 0083). Only a Brave is
    /// asked for it: finding it can take a snapshot of every process.
    pub(crate) fn started_by(self, exe: impl FnOnce() -> Option<PathBuf>) -> Self {
        let origin = |e: PathBuf| ssoxy_core::browser::is_brave_origin(&e.to_string_lossy());
        match self {
            Self::Brave if exe().is_some_and(origin) => Self::BraveOrigin,
            other => other,
        }
    }

    pub(crate) fn extensions_page(self) -> String {
        format!("{}://extensions", scheme(self.kind()))
    }

    /// The manifest file. On macOS and Linux it goes in the directory the browser looks in: the
    /// `NativeMessagingHosts` directory of its user data directory, which the `UserDataDir` policy
    /// can move, or its machine-wide directory. Brave and Brave Origin look in Chrome's instead, see
    /// [`user_hosts_dir`](Self::user_hosts_dir). On Windows it can go anywhere, so under ssoxy's
    /// own data folder (`SSOXY_HOME`), with the registry pointing at it, or in Program Files for
    /// `--system`, which only administrators can change.
    pub(crate) fn manifest_path(self, system: bool) -> Result<PathBuf> {
        let file = format!("{HOST_NAME}.json");
        if system {
            return Ok(self.system_dir()?.join(file));
        }
        #[cfg(unix)]
        {
            let own = default_user_data_dir(self.kind());
            let dir = self.user_hosts_dir(Os::current(), dirs::data_dir(), own);
            Ok(dir
                .context("could not find this user's home directory")?
                .join(file))
        }
        #[cfg(windows)]
        Ok(Paths::data_dir()?
            .join("hosts")
            .join(self.name())
            .join(file))
    }

    /// The directory a browser reads one user's hosts from on macOS and Linux: `own`, the
    /// `NativeMessagingHosts` folder in its user data directory. Not Brave's or Brave Origin's on
    /// macOS: brave-core's `PreSandboxStartup` points it at `app_data`'s
    /// `Google/Chrome/NativeMessagingHosts`, where Chrome looks too
    /// ([source](https://github.com/brave/brave-core/blob/v1.101.66/app/brave_main_delegate.cc#L142-L164),
    /// upstream [brave-browser#5272](https://github.com/brave/brave-browser/issues/5272)); the code
    /// has no case for Origin. On Linux they get the same code but their own data directories,
    /// `~/.config/BraveSoftware/Brave-Browser` and `.../Brave-Origin`.
    #[cfg_attr(windows, allow(dead_code))]
    fn user_hosts_dir(
        self,
        os: Os,
        app_data: Option<PathBuf>,
        own: Option<PathBuf>,
    ) -> Option<PathBuf> {
        let dir = match (os, self) {
            (Os::Mac, Self::Brave | Self::BraveOrigin) => app_data?.join("Google").join("Chrome"),
            _ => own?,
        };
        Some(dir.join("NativeMessagingHosts"))
    }

    /// The other browsers that read the same manifest file as this one.
    pub(crate) fn sharing(self, system: bool) -> Vec<Self> {
        let path = self.manifest_path(system).ok();
        let all = Self::value_variants().iter().copied();
        all.filter(|b| *b != self && path.is_some() && b.manifest_path(system).ok() == path)
            .collect()
    }

    /// The other browsers whose registration this one reads too: on Windows, those that write a
    /// registry key it looks in. Brave, Brave Origin and Chromium look in Chromium's, then Chrome's
    /// (Chromium's `launch_context_win.cc`); Edge in its own, then those two
    /// ([Microsoft](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
    /// On macOS and Linux a shared folder is one file, which each finds by its own path.
    fn also_reads(self, os: Os) -> &'static [Self] {
        use HostBrowser::*;
        match (os, self) {
            (Os::Windows, Brave) => &[BraveOrigin, Chromium, Chrome],
            (Os::Windows, BraveOrigin) => &[Brave, Chromium, Chrome],
            (Os::Windows, Chromium) => &[Brave, BraveOrigin, Chrome],
            (Os::Windows, Edge) => &[Brave, BraveOrigin, Chromium, Chrome],
            _ => &[],
        }
    }

    /// The registrations of `all` that this browser reads, the user's first: its own, else another
    /// browser's, which [`Registration::browser`] then names.
    // shortcut: when several setups wrote one key, the registry isn't read for which it names now;
    // read it if their manifests ever start different programs.
    pub(crate) fn reads(self, all: &[Registration], os: Os) -> Vec<Registration> {
        let from = std::iter::once(&self).chain(self.also_reads(os));
        [false, true]
            .into_iter()
            .filter_map(|system| {
                from.clone()
                    .find_map(|&b| all.iter().find(|r| r.browser == b && r.system == system))
                    .cloned()
            })
            .collect()
    }

    /// Why the host's manifest is in Chrome's folder, when it is that of a browser other than
    /// Chrome: Brave and Brave Origin read Chrome's folders on macOS (the user's and the machine's)
    /// and Linux (the machine's), where they would not look in their own.
    pub(crate) fn reads_chromes(self, os: Os, system: bool) -> Option<&'static str> {
        match (self, os, system) {
            (Self::Brave, Os::Mac, _) => {
                Some("Brave reads native messaging hosts from Chrome's folder on macOS")
            }
            (Self::BraveOrigin, Os::Mac, _) => {
                Some("Brave Origin reads native messaging hosts from Chrome's folder on macOS")
            }
            (Self::Brave, Os::Linux, true) => Some(
                "Brave reads machine-wide native messaging hosts from Chrome's folder on Linux",
            ),
            (Self::BraveOrigin, Os::Linux, true) => Some(
                "Brave Origin reads machine-wide native messaging hosts from Chrome's folder on \
                 Linux",
            ),
            _ => None,
        }
    }

    /// The browser's Flathub app ID, and its profile folder in the app's config, for those that
    /// have one: Brave Origin has none (checked on Flathub 2026-12-17).
    #[cfg(unix)]
    pub(crate) fn flatpak(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Chrome => Some(("com.google.Chrome", "google-chrome")),
            Self::Edge => Some(("com.microsoft.Edge", "microsoft-edge")),
            Self::Brave => Some(("com.brave.Browser", "BraveSoftware/Brave-Browser")),
            Self::Chromium => Some(("org.chromium.Chromium", "chromium")),
            Self::BraveOrigin => None,
        }
    }

    /// The browser's snap, for those that have one: Brave Origin has none (checked on the Snap
    /// Store 2026-12-17).
    #[cfg(unix)]
    pub(crate) fn snap(self) -> Option<&'static str> {
        match self {
            Self::Chromium => Some("chromium"),
            Self::Brave => Some("brave"),
            Self::Chrome | Self::Edge | Self::BraveOrigin => None,
        }
    }

    /// The user manifest for the browser's Flathub Flatpak, if that is installed: the app sees
    /// `~/.var/app/<id>/config` as `~/.config`, and looks for hosts only in there (checked with
    /// Chromium 158 from Flathub).
    #[cfg(target_os = "linux")]
    fn flatpak_manifest(self) -> Option<PathBuf> {
        let dir = self.flatpak_profile()?.join("NativeMessagingHosts");
        Some(dir.join(format!("{HOST_NAME}.json")))
    }

    /// The user data folder of the browser's Flathub Flatpak, if that is installed.
    #[cfg(target_os = "linux")]
    pub(crate) fn flatpak_profile(self) -> Option<PathBuf> {
        let (id, profile) = self.flatpak()?;
        let app = dirs::home_dir()?.join(".var/app").join(id);
        app.is_dir().then(|| app.join("config").join(profile))
    }

    /// The store whose copy of the extension this browser has, if one of its profiles keeps it in
    /// `Extensions/`; `None` means the browser has no store copy, so it runs the unpacked one if
    /// any. Each browser decides for itself, since the user may add the extension from the store in
    /// one and load it unpacked in another.
    // shortcut: snap profiles (~/snap/...) aren't searched, so a snap's store copy counts as
    // unpacked here; search them too if that misleads snap users.
    pub(crate) fn store_copy(self) -> Option<Store> {
        self.store_copies().first().copied()
    }

    /// Every store whose copy of the extension this browser has, its own first.
    pub(crate) fn store_copies(self) -> Vec<Store> {
        let dirs: Vec<_> = default_user_data_dir(self.kind()).into_iter().collect();
        #[cfg(target_os = "linux")]
        let dirs: Vec<_> = dirs.into_iter().chain(self.flatpak_profile()).collect();
        self.copies_in(&dirs)
    }

    /// [`store_copies`](Self::store_copies) in the user data folders `dirs`.
    fn copies_in(self, dirs: &[PathBuf]) -> Vec<Store> {
        self.stores()
            .iter()
            .copied()
            .filter(|s| dirs.iter().any(|d| has_extension(d, s.id())))
            .collect()
    }

    /// Where the browser looks for hosts installed for every user. Brave and Brave Origin on macOS
    /// and Linux look where Chrome does: brave-core overrides Chromium's `DIR_NATIVE_MESSAGING` with
    /// Chrome's directory (see [`user_hosts_dir`](Self::user_hosts_dir)). On Windows they share
    /// Chromium's registry key.
    fn system_dir(self) -> Result<PathBuf> {
        if cfg!(windows) {
            let [program_files, _] = ssoxy_core::browser::program_files();
            let dir = program_files.context("could not find Program Files")?;
            return Ok(dir
                .join("ssoxy")
                .join(self.name())
                .join("NativeMessagingHosts"));
        }
        Ok(self.unix_system_dir(Os::current()).into())
    }

    /// [`system_dir`](Self::system_dir) on macOS and Linux.
    fn unix_system_dir(self, os: Os) -> &'static str {
        match (os == Os::Mac, self) {
            (true, Self::Chrome | Self::Brave | Self::BraveOrigin) => {
                "/Library/Google/Chrome/NativeMessagingHosts"
            }
            (true, Self::Edge) => "/Library/Microsoft/Edge/NativeMessagingHosts",
            (true, Self::Chromium) => "/Library/Application Support/Chromium/NativeMessagingHosts",
            (false, Self::Chrome | Self::Brave | Self::BraveOrigin) => {
                "/etc/opt/chrome/native-messaging-hosts"
            }
            (false, Self::Edge) => "/etc/opt/edge/native-messaging-hosts",
            (false, Self::Chromium) => "/etc/chromium/native-messaging-hosts",
        }
    }

    #[cfg(windows)]
    fn registry_key(self) -> String {
        let vendor = match self {
            Self::Chrome => r"Google\Chrome",
            Self::Edge => r"Microsoft\Edge",
            // Brave 158 reads Chromium's key, not Software\BraveSoftware\Brave-Browser (checked
            // 2026-11-28 with --enable-logging: only this key made it find the manifest). Brave
            // Origin is the same code: no key of its own either (docs/adr/0083).
            Self::Brave | Self::BraveOrigin | Self::Chromium => "Chromium",
        };
        format!(r"Software\{vendor}\NativeMessagingHosts\{HOST_NAME}")
    }

    /// The browser's policies that stop the extension from working: the copy from `store`, or the
    /// unpacked one when `None`. `entry` says whether `setup` has the browser add it from its
    /// store through an entry, as [`policy::problems`] takes it.
    pub(crate) fn policy_problems(
        self,
        policies: &Policies,
        store: Option<Store>,
        entry: bool,
    ) -> policy::Problems {
        let system = self.manifest_path(true).is_ok_and(|p| p.exists());
        let cloud = ssoxy_core::policy::cloud_enrolled(self.kind(), policies);
        let id = store.map_or(EXTENSION_ID, Store::id);
        let page = store.map(Store::page);
        let store = page.as_deref().zip(store.map(Store::update_url));
        let name = self.kind().name();
        policy::problems(policies, name, system, cloud, id, store, entry)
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

/// Whether a profile in the user data folder `dir` has the extension `id`. A browser keeps each
/// extension it adds in `<profile>/Extensions/<id>`, and deletes that folder when it removes it.
fn has_extension(dir: &Path, id: &str) -> bool {
    let mut profiles = std::fs::read_dir(dir).into_iter().flatten().flatten();
    profiles.any(|p| p.path().join("Extensions").join(id).is_dir())
}

/// One host manifest `setup` wrote.
#[derive(Clone, Debug)]
pub(crate) struct Registration {
    pub browser: HostBrowser,
    pub system: bool,
    /// The program it starts, `None` if the manifest is unreadable.
    pub host: Option<PathBuf>,
    /// Its `allowed_origins`.
    pub origins: Vec<String>,
}

impl Registration {
    /// When this is the host registered for every user and it doesn't accept the extension `id`,
    /// a sentence that says so. A browser uses it when the user's own registration is missing or a
    /// policy turns those off (Chromium's `launch_context_win.cc` and `launch_context_posix.cc`).
    pub(crate) fn rejects(&self, id: &str) -> Option<String> {
        (self.system && !self.origins.contains(&origin(id))).then(|| {
            format!(
                "the ssoxy native messaging host registered for every user of this machine for \
                 {0} doesn't accept the extension {id}, and {0} uses that one when your own \
                 registration is missing or a policy turns those off. An administrator updates it \
                 with `ssoxy setup --system --browser {1}` from this version",
                self.browser.kind().name(),
                self.browser.name()
            )
        })
    }
}

/// Each host manifest there is, the user's and the machine's.
pub(crate) fn registered() -> Vec<Registration> {
    let all = HostBrowser::value_variants().iter();
    all.flat_map(|&browser| [false, true].map(move |system| (browser, system)))
        .filter_map(|(browser, system)| {
            let manifest = std::fs::read(browser.manifest_path(system).ok()?).ok()?;
            let manifest = serde_json::from_slice::<serde_json::Value>(&manifest).ok();
            let field = |name| manifest.as_ref().map(|m| &m[name]);
            let host = field("path").and_then(|p| Some(PathBuf::from(p.as_str()?)));
            let origins = field("allowed_origins")
                .and_then(|o| o.as_array())
                .into_iter()
                .flatten()
                .filter_map(|o| Some(o.as_str()?.to_owned()))
                .collect();
            Some(Registration {
                browser,
                system,
                host,
                origins,
            })
        })
        .collect()
}

/// Where `setup` writes the extension for the browser to load unpacked: `extension` in ssoxy's data
/// folder, which `SSOXY_HOME` moves. The browser remembers the folder, so keep it where it is.
fn extension_dir() -> Result<PathBuf> {
    Ok(Paths::data_dir()?.join("extension"))
}

/// Whether `setup` wrote the extension for the user to load unpacked, in some browser.
pub(crate) fn extension_written() -> bool {
    extension_dir().is_ok_and(|d| d.exists())
}

/// Writes `path`, creating its folders. A `shared` file is for every user to read whatever the
/// umask: 0644, in folders this creates with 0755.
pub(crate) fn write(path: &Path, contents: impl AsRef<[u8]>, shared: bool) -> Result<()> {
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

/// The origin of the extension `id`, as `allowed_origins` names it.
fn origin(id: &str) -> String {
    format!("chrome-extension://{id}/")
}

/// The origins the host answers: the extension loaded unpacked and from each store.
fn allowed_origins() -> Vec<String> {
    [EXTENSION_ID, CHROME_WEB_STORE_ID, EDGE_ADD_ONS_ID]
        .into_iter()
        .map(origin)
        .collect()
}

/// Registers the host for `args.browser` and adds the extension to it, as `setup --browser` says,
/// or lists what it would write with `changes.dry_run`.
///
/// What it says goes to `notes`, which the caller tells even when this fails: a warning said before
/// a write that fails is still for the user. The `messages` of what it returns are the caller's to
/// fill from them.
pub(crate) fn register(
    args: HostArgs,
    unpacked: bool,
    changes: Changes,
    notes: &mut Vec<String>,
) -> Result<Installed> {
    let mut extension_dir = None;
    let (browser, page) = (args.browser.name(), args.browser.extensions_page());
    // The copy the browser will have, for the checks at the end: a store's unless `--unpacked`,
    // and with `--system` the one each user then adds. Edge may have the Chrome Web Store's
    // already, which `setup` keeps rather than add a second.
    let from_store = (!unpacked).then(|| {
        let has = args.browser.store_copy().filter(|_| !args.system);
        has.unwrap_or(args.browser.store())
    });
    let id = from_store.map_or(EXTENSION_ID, Store::id);
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let host = ssoxy_core::shim::stable_exe(&exe);
    let path = args.browser.manifest_path(args.system)?;
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "ssoxy: hands the cookies of the sites you allow to `ssoxy run`",
        "path": host,
        "type": "stdio",
        "allowed_origins": allowed_origins(),
    });
    let manifest = format!("{manifest:#}\n");
    let done = |extension_dir: Option<String>| Installed {
        browser: args.browser.name().to_owned(),
        system: args.system,
        manifest: path.display().to_string(),
        program: host.display().to_string(),
        extension_dir,
        messages: Vec::new(),
    };
    changes
        .write(&path, &manifest, args.system)
        .map_err(|e| needs_admin(e, args.system))?;
    if let Some(why) = args.browser.reads_chromes(Os::current(), args.system) {
        let others = args.browser.sharing(args.system);
        let also = others.first().map_or(String::new(), |o| {
            format!(", where {} looks too", o.kind().name())
        });
        say!(
            notes,
            "{why} (brave-core's PreSandboxStartup), so the host's manifest is {}{also}.",
            path.display()
        );
    }
    #[cfg(target_os = "linux")]
    let flatpak = (!args.system)
        .then(|| args.browser.flatpak_manifest())
        .flatten();
    #[cfg(target_os = "linux")]
    if let Some(p) = &flatpak {
        changes.write(p, &manifest, false)?;
    }
    #[cfg(windows)]
    changes
        .set_registry(args.system, &args.browser.registry_key(), None, &path)
        .with_context(|| format!("setting {}", hive_key(args.system, args.browser)))
        .map_err(|e| needs_admin(e, args.system))?;
    let moves = if host == exe {
        "; run this command again if that file moves or an upgrade removes it"
    } else {
        ", a link that follows upgrades"
    };
    let mut entry = false;
    if args.system {
        if changes.dry_run {
            return Ok(done(extension_dir));
        }
        // Each user's `setup` then writes one, so BlockExternalExtensions would stop them.
        entry = from_store.is_some() && args.browser.takes_entries();
        say!(
            notes,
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
            say!(
                notes,
                "Someone other than an administrator can change that program or a folder it is \
                 in, and every user's browser would run what they put there. On a machine others \
                 use, put ssoxy in a folder only administrators can change, such as \
                 {safe}, and run this command from there."
            );
        }
        say!(
            notes,
            "Each user still adds the extension: `ssoxy setup --browser {browser}` \
             does it or says how, unless IT installs it by policy."
        );
    } else if let Some(listing) = from_store {
        let own = listing == args.browser.store();
        let entries = if own {
            store::add(args.browser, id, changes)?
        } else {
            Vec::new()
        };
        if changes.dry_run {
            return Ok(done(extension_dir));
        }
        entry = !entries.is_empty();
        say!(
            notes,
            "Registered the ssoxy native messaging host for {browser}: it starts {}{moves}.",
            host.display()
        );
        let (name, store, page) = (args.browser.kind().name(), listing.name(), listing.page());
        if !own {
            say!(
                notes,
                "\n{name} already has the ssoxy extension from {store}, so ssoxy doesn't add a \
                 second copy from {}. In a {name} profile that doesn't have it yet, add it from \
                 {page}",
                args.browser.store().name()
            );
        } else if entries.is_empty() {
            say!(
                notes,
                "\nAdd the ssoxy extension to {name} from {store}: {page}\n{name} on Linux takes \
                 extensions from other programs only from folders root owns."
            );
        } else {
            // Windows watches the registry; macOS and Linux read the folder when the browser starts.
            let when = if cfg!(windows) {
                format!("{name} adds it within a minute, or when it next starts")
            } else {
                format!("{name} adds it the next time it starts")
            };
            let ask = if cfg!(target_os = "linux") {
                ""
            } else {
                ", and asks you to enable it: open its menu and click \"New extension added \
                 (ssoxy)\""
            };
            say!(
                notes,
                "Asked {name} to add the ssoxy extension from {store} ({}).\n\n{when}{ask}. If it \
                 doesn't, for example because you removed the extension before, add it from {page}",
                entries.join(", ")
            );
            if cfg!(windows) && args.browser != HostBrowser::Edge {
                say!(
                    notes,
                    "Chrome, Brave and Chromium all read that key, so each of them that is \
                     installed offers the extension (Brave Origin should, by the same code; not \
                     run)."
                );
            }
            // A snap keeps its profile under ~/snap, so it never sees the entry.
            #[cfg(target_os = "linux")]
            if let Some(snap) = args
                .browser
                .snap()
                .filter(|s| Path::new("/snap/bin").join(s).exists())
            {
                say!(
                    notes,
                    "If you use the {snap} snap, it doesn't read that entry: add the extension \
                     there from {page}"
                );
            }
        }
        say!(
            notes,
            "\nThen open the site you use with ssoxy, click the ssoxy icon in the toolbar (under \
             the puzzle piece) and allow the site."
        );
        if extension_written() {
            say!(
                notes,
                "\nIf you loaded the ssoxy extension unpacked before (ID {EXTENSION_ID}), remove \
                 that copy on {}.",
                args.browser.extensions_page()
            );
        }
    } else {
        let ext = self::extension_dir()?;
        extension_dir = Some(ext.display().to_string());
        for (name, contents) in EXTENSION_FILES {
            changes.write(&ext.join(name), contents, false)?;
        }
        if changes.dry_run {
            return Ok(done(extension_dir));
        }
        let ext = ext.display();
        say!(
            notes,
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
        #[cfg(target_os = "linux")]
        if let Some(p) = &flatpak {
            say!(
                notes,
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
        say!(
            notes,
            "\nChromium here is a snap: it runs only a host registered for every user, from a \
             folder in your home that isn't hidden, and loads the extension only from such a \
             folder. {}#snap-and-flatpak-browsers says how.",
            policy::DOC
        );
    }
    let stale = registered()
        .into_iter()
        .find(|r| r.system && r.browser == args.browser)
        .and_then(|r| r.rejects(id))
        .filter(|_| !args.system);
    if let Some(stale) = stale {
        say!(notes, "\nBut {stale}.");
    }
    let policies = Policies::read(args.browser.kind());
    let problems = args.browser.policy_problems(&policies, from_store, entry);
    if problems != policy::Problems::default() {
        say!(
            notes,
            "\nYour organization's policies for {} {}stop this from working:",
            args.browser.kind().name(),
            if problems.sure.is_empty() { "may " } else { "" }
        );
        for p in problems.sure.iter().chain(&problems.maybe) {
            say!(notes, "- {p}");
        }
        say!(
            notes,
            "Ask IT for the change, or use another ssoxy method: {}. {}://policy lists every \
             policy in force.",
            policy::DOC,
            scheme(args.browser.kind())
        );
    }
    if let Some(unread) = args.browser.unread_policies(&policies) {
        say!(notes, "\n{unread}.");
    }
    if ssoxy_core::policy::cloud_enrolled(args.browser.kind(), &policies) {
        say!(
            notes,
            "\nChrome is enrolled in Chrome Enterprise Core, so policies from Google's Admin \
             console apply too, and ssoxy can't read those. If the extension doesn't load or \
             connect, chrome://policy lists every policy in force."
        );
    }
    Ok(done(extension_dir))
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
pub(crate) fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Removes the registration of the host for `args.browser`, and what `setup` added besides, as
/// `uninstall` says, or lists what it would remove with `changes.dry_run`.
///
/// What it says goes to `notes`, as for [`register`].
pub(crate) fn unregister(
    args: HostArgs,
    changes: Changes,
    notes: &mut Vec<String>,
) -> Result<Uninstalled> {
    let path = args.browser.manifest_path(args.system)?;
    // Read before anything goes, to tell which browsers lose the host.
    let before = registered();
    changes
        .remove(&path)
        .map_err(|e| needs_admin(e, args.system))?;
    #[cfg(target_os = "linux")]
    if let Some(p) = args.browser.flatpak_manifest().filter(|_| !args.system) {
        changes.remove(&p)?;
    }
    // The directories `setup` made for the manifest; a browser's own are never empty.
    changes.tidy(&path, 2);
    // The registrations that stay: not this one, which is going.
    let stays = |r: &Registration| !(r.browser == args.browser && r.system == args.system);
    #[cfg(windows)]
    {
        // Brave, Brave Origin and Chromium share a key: leave it to another one if that is still
        // installed.
        let key = args.browser.registry_key();
        let other = HostBrowser::value_variants().iter().find(|b| {
            **b != args.browser
                && b.registry_key() == key
                && b.manifest_path(args.system).is_ok_and(|p| p.exists())
        });
        match other {
            Some(other) => {
                let manifest = other.manifest_path(args.system)?;
                changes.set_registry(args.system, &key, None, &manifest)
            }
            None => changes.delete_registry(args.system, &key).map(drop),
        }
        .with_context(|| format!("updating {}", hive_key(args.system, args.browser)))
        .map_err(|e| needs_admin(e, args.system))?;
    }
    // The browsers that lose the file, or read the removed registration and now find none.
    let mut lost = args.browser.sharing(args.system);
    lost.extend(stranded_without(&before, args.browser, args.system));
    if changes.dry_run {
        say_lost(notes, &args, &lost, true);
    }
    if !args.system {
        let id = args.browser.store().id();
        // On Windows, Chrome, Brave, Brave Origin and Chromium share the entry: keep it while
        // another uses it.
        #[cfg(windows)]
        let shared = HostBrowser::value_variants()
            .iter()
            .find(|b| {
                **b != args.browser
                    && b.entry_key(id) == args.browser.entry_key(id)
                    && b.manifest_path(false).is_ok_and(|p| p.exists())
            })
            .filter(|_| crate::win::registry_has(false, &args.browser.entry_key(id), "update_url"));
        #[cfg(unix)]
        let shared: Option<&HostBrowser> = None;
        let entry = match shared {
            Some(_) => false,
            None => store::remove(args.browser, id, changes)?,
        };
        if !changes.dry_run {
            say_unregistered(notes, &args, &lost, entry, shared);
        }
    } else if !changes.dry_run {
        say_unregistered(notes, &args, &lost, false, None);
    }
    let ext = extension_dir()?;
    // The extension's files are the user's: `--system` runs as an administrator. A machine-wide
    // host still serves this user, who still loads the extension from there.
    if !args.system && !registered().iter().any(stays) && ext.exists() {
        // Only the files `setup` wrote, in case the user keeps something of theirs there.
        for (name, _) in EXTENSION_FILES {
            changes.remove(&ext.join(name))?;
        }
        if !changes.dry_run {
            let _ = std::fs::remove_dir(&ext);
            say!(
                notes,
                "Removed the ssoxy extension's files from {}. Remove the extension on {} too.",
                ext.display(),
                args.browser.extensions_page()
            );
        }
    }
    Ok(Uninstalled {
        browser: args.browser.name().to_owned(),
        system: args.system,
        messages: Vec::new(),
        would: Vec::new(),
    })
}

/// The browsers that read a registration in `before` and none in `after`.
fn stranded(before: &[Registration], after: &[Registration], os: Os) -> Vec<HostBrowser> {
    let all = HostBrowser::value_variants().iter().copied();
    all.filter(|b| !b.reads(before, os).is_empty() && b.reads(after, os).is_empty())
        .collect()
}

/// The other installed browsers that find no host once `gone`'s registration in `all` is removed:
/// the user's, or with `system` the machine's.
pub(crate) fn stranded_without(
    all: &[Registration],
    gone: HostBrowser,
    system: bool,
) -> Vec<HostBrowser> {
    let stays = |r: &&Registration| !(r.browser == gone && r.system == system);
    let after: Vec<_> = all.iter().filter(stays).cloned().collect();
    let here = |b: &HostBrowser| default_user_data_dir(b.kind()).is_some_and(|d| d.is_dir());
    stranded(all, &after, Os::current())
        .into_iter()
        .filter(|b| *b != gone && here(b))
        .collect()
}

/// A line for each of `lost`, the other browsers that lose the host, or with `dry_run` would.
fn say_lost(notes: &mut Vec<String>, args: &HostArgs, lost: &[HostBrowser], dry_run: bool) {
    let finds = if dry_run {
        "would no longer find"
    } else {
        "no longer finds"
    };
    for other in lost {
        let sudo = if args.system && cfg!(unix) {
            "sudo "
        } else {
            ""
        };
        let system = if args.system { "--system " } else { "" };
        say!(
            notes,
            "{0} reads that same registration, so {0} {finds} the host either. If {0} still needs \
             it, run `{sudo}ssoxy setup {system}--browser {1}`.",
            other.kind().name(),
            other.name()
        );
    }
}

/// Tells what `uninstall` removed and what it leaves to the user: `lost` names the other browsers
/// that no longer find the host, `entry` says whether it removed the entry that has the browser add
/// the extension, and `shared` which other browser still uses that entry.
fn say_unregistered(
    notes: &mut Vec<String>,
    args: &HostArgs,
    lost: &[HostBrowser],
    entry: bool,
    shared: Option<&HostBrowser>,
) {
    let whose = if args.system { " for every user" } else { "" };
    say!(
        notes,
        "Removed the ssoxy native messaging host for {}{whose}.",
        args.browser.name()
    );
    say_lost(notes, args, lost, false);
    if args.system {
        return;
    }
    let name = args.browser.kind().name();
    // Whether that told the user what happens to the copy from the browser's own store.
    let told = if let Some(other) = shared {
        say!(
            notes,
            "{name} keeps the ssoxy extension from {0}: it reads the same entry as {1}, which \
             still uses it. Remove the extension on {2}, or run `ssoxy uninstall \
             --browser {3}` too.",
            args.browser.store().name(),
            other.kind().name(),
            args.browser.extensions_page(),
            other.name()
        );
        true
    } else if entry {
        say!(
            notes,
            "Removed the entry that adds the ssoxy extension to {name}: {name} removes the \
             extension the next time it starts."
        );
        true
    } else {
        false
    };
    // The user added any other, such as the Chrome Web Store's in Edge.
    let kept = args.browser.store_copies().into_iter();
    for copy in kept.filter(|&c| !told || c != args.browser.store()) {
        say!(
            notes,
            "{name} has the ssoxy extension from {}: remove it on {}.",
            copy.name(),
            args.browser.extensions_page()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// brave-core points Brave's and Brave Origin's user hosts folder at Chrome's on macOS, and their
    /// machine-wide one at Chrome's on macOS and Linux; on Linux the user folder is in their own
    /// data directories (brave-core `app/brave_main_delegate.cc`, `PreSandboxStartup`, which has no
    /// case for Origin). Every other browser reads its own.
    #[test]
    fn brave_reads_chromes_hosts_folders_where_brave_core_says() {
        let home = PathBuf::from(if cfg!(windows) {
            r"C:\Users\me"
        } else {
            "/home/me"
        });
        let app_data = home.join("Library/Application Support");
        let data = |b: BrowserKind| -> PathBuf {
            let mac = |rel: &str| app_data.join(rel);
            match b {
                BrowserKind::Chrome => mac("Google/Chrome"),
                BrowserKind::Brave => mac("BraveSoftware/Brave-Browser"),
                BrowserKind::BraveOrigin => mac("BraveSoftware/Brave-Origin"),
                _ => mac("Other"),
            }
        };
        let user =
            |b: HostBrowser, os| b.user_hosts_dir(os, Some(app_data.clone()), Some(data(b.kind())));
        let hosts = |dir: PathBuf| Some(dir.join("NativeMessagingHosts"));
        // macOS: Brave's folder is Chrome's; the folder of Brave's own data directory isn't read.
        for brave in [HostBrowser::Brave, HostBrowser::BraveOrigin] {
            assert_eq!(
                user(brave, Os::Mac),
                hosts(app_data.join("Google/Chrome")),
                "{brave:?}"
            );
        }
        assert_eq!(
            user(HostBrowser::Chrome, Os::Mac),
            hosts(data(BrowserKind::Chrome))
        );
        // Linux: the folder is in the browser's own data directory, Brave's too.
        for brave in [BrowserKind::Brave, BrowserKind::BraveOrigin] {
            let brave = HostBrowser::of(brave).unwrap();
            assert_eq!(user(brave, Os::Linux), hosts(data(brave.kind())));
        }
        // Without Chrome's data directory on macOS, or its own anywhere, there's no folder.
        assert_eq!(HostBrowser::Brave.user_hosts_dir(Os::Mac, None, None), None);
        assert_eq!(
            HostBrowser::BraveOrigin.user_hosts_dir(Os::Linux, Some(app_data), None),
            None
        );
        // The machine-wide folders.
        for (os, brave, chrome) in [
            (
                Os::Mac,
                "/Library/Google/Chrome/NativeMessagingHosts",
                "/Library/Google/Chrome/NativeMessagingHosts",
            ),
            (
                Os::Linux,
                "/etc/opt/chrome/native-messaging-hosts",
                "/etc/opt/chrome/native-messaging-hosts",
            ),
        ] {
            assert_eq!(HostBrowser::Brave.unix_system_dir(os), brave);
            assert_eq!(HostBrowser::BraveOrigin.unix_system_dir(os), brave);
            assert_eq!(HostBrowser::Chrome.unix_system_dir(os), chrome);
        }
        assert_eq!(
            HostBrowser::Chromium.unix_system_dir(Os::Linux),
            "/etc/chromium/native-messaging-hosts"
        );
        assert_eq!(
            HostBrowser::Chromium.unix_system_dir(Os::Mac),
            "/Library/Application Support/Chromium/NativeMessagingHosts"
        );
        assert_eq!(
            HostBrowser::Edge.unix_system_dir(Os::Mac),
            "/Library/Microsoft/Edge/NativeMessagingHosts"
        );
        // `setup` says why for Brave where it reads Chrome's, and says nothing else.
        let says = |b: HostBrowser, os, system| b.reads_chromes(os, system).is_some();
        assert!(
            says(HostBrowser::Brave, Os::Mac, false) && says(HostBrowser::Brave, Os::Mac, true)
        );
        assert!(says(HostBrowser::Brave, Os::Linux, true));
        assert!(!says(HostBrowser::Brave, Os::Linux, false));
        for (os, system) in [(Os::Mac, false), (Os::Mac, true), (Os::Linux, true)] {
            assert_eq!(
                says(HostBrowser::BraveOrigin, os, system),
                says(HostBrowser::Brave, os, system)
            );
        }
        assert!(
            HostBrowser::BraveOrigin
                .reads_chromes(Os::Mac, false)
                .is_some_and(|why| why.starts_with("Brave Origin reads"))
        );
        assert!(!says(HostBrowser::BraveOrigin, Os::Linux, false));
        assert!(
            !says(HostBrowser::Brave, Os::Windows, false)
                && !says(HostBrowser::Brave, Os::Windows, true)
        );
        assert!(
            !says(HostBrowser::Chrome, Os::Mac, false)
                && !says(HostBrowser::Chromium, Os::Linux, true)
        );
    }

    /// The browsers that read one manifest file are the ones `uninstall` warns about: on Linux
    /// that is Brave, Brave Origin and Chrome machine-wide, and not Chromium.
    #[cfg(target_os = "linux")]
    #[test]
    fn brave_brave_origin_and_chrome_share_the_machine_wide_file_on_linux() {
        use HostBrowser::*;
        assert_eq!(Brave.sharing(true), [Chrome, BraveOrigin]);
        assert_eq!(BraveOrigin.sharing(true), [Chrome, Brave]);
        assert_eq!(Chrome.sharing(true), [Brave, BraveOrigin]);
        assert!(Chromium.sharing(true).is_empty());
        assert!(Brave.sharing(false).is_empty() && BraveOrigin.sharing(false).is_empty());
    }

    /// The extension of Brave Origin says "brave", as Brave's does: the browser that started the
    /// host, named as Brave's, says which it is. Another browser's word stands, whoever started it.
    #[test]
    fn the_extension_that_says_brave_runs_in_brave_origin_when_that_started_the_host() {
        let origin = || {
            Some(PathBuf::from(
                r"C:\Program Files\BraveSoftware\Brave-Origin\Application\brave.exe",
            ))
        };
        let brave = || Some(PathBuf::from("/opt/brave.com/brave/brave"));
        assert_eq!(
            HostBrowser::Brave.started_by(origin),
            HostBrowser::BraveOrigin
        );
        assert_eq!(HostBrowser::Brave.started_by(brave), HostBrowser::Brave);
        // Not told, as in a sandbox: it is the one the extension says.
        assert_eq!(HostBrowser::Brave.started_by(|| None), HostBrowser::Brave);
        // Another browser's word stands, and nothing is looked up for it.
        for other in [
            HostBrowser::Chrome,
            HostBrowser::Edge,
            HostBrowser::Chromium,
        ] {
            assert_eq!(
                other.started_by(|| panic!("looked up for {other:?}")),
                other
            );
        }
    }

    /// Brave, Brave Origin and Chromium read one registry key (their own is `Chromium`'s), and
    /// each has a manifest of its own for it to name.
    #[cfg(windows)]
    #[test]
    fn brave_brave_origin_and_chromium_share_a_registry_key_on_windows() {
        use HostBrowser::*;
        let key = Chromium.registry_key();
        assert_eq!(Brave.registry_key(), key);
        assert_eq!(BraveOrigin.registry_key(), key);
        assert_ne!(Chrome.registry_key(), key);
        assert!(key.ends_with(&format!(r"NativeMessagingHosts\{HOST_NAME}")));
        assert_ne!(
            BraveOrigin.manifest_path(false).unwrap(),
            Brave.manifest_path(false).unwrap()
        );
    }

    /// What `uninstall` warns about: the browsers that read the removed registration and then find
    /// none. Not those that still read another's.
    #[test]
    fn removing_a_registration_others_read_says_which_lose_the_host() {
        use HostBrowser::*;
        let of = |browser| Registration {
            browser,
            system: false,
            host: None,
            origins: Vec::new(),
        };
        let lost = |before: &[_], after: &[_]| stranded(before, after, Os::Windows);
        assert_eq!(
            lost(&[of(Brave)], &[]),
            [Edge, Brave, BraveOrigin, Chromium]
        );
        assert!(lost(&[of(Chrome), of(Brave)], &[of(Chrome)]).is_empty());
    }

    /// Windows gives each browser its own manifest, so none shares a file.
    #[cfg(windows)]
    #[test]
    fn no_browser_shares_a_manifest_file_on_windows() {
        for b in HostBrowser::value_variants() {
            assert!(
                b.sharing(false).is_empty() && b.sharing(true).is_empty(),
                "{b:?}"
            );
        }
    }

    /// The release stamps the version over this exact line (`.github/stamp-version.sh`).
    #[test]
    fn manifest_has_the_line_releases_stamp() {
        assert!(MANIFEST.contains("\n  \"version\": \"0.0.1\",\n"));
    }

    /// act.js and background.js share one global scope, where the later of two functions with
    /// one name replaces the other without a word.
    #[test]
    fn act_js_names_nothing_background_js_names() {
        let names = |code: &str| -> std::collections::HashSet<String> {
            let kinds = ["async function ", "function ", "const ", "let ", "class "];
            code.lines()
                .filter_map(|l| kinds.iter().find_map(|k| l.strip_prefix(k)))
                .filter_map(|rest| {
                    rest.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                })
                .map(str::to_owned)
                .collect()
        };
        let file = |n: &str| {
            let (_, code) = EXTENSION_FILES.iter().find(|(f, _)| *f == n).unwrap();
            std::str::from_utf8(code).unwrap()
        };
        let act = names(file("act.js"));
        assert!(act.contains("act"), "{act:?}");
        let background = names(file("background.js"));
        assert!(file("background.js").contains(r#"importScripts("act.js")"#));
        let shared: Vec<_> = act.intersection(&background).collect();
        assert!(shared.is_empty(), "both name {shared:?}");
    }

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
        assert!(has(&manifest["options_ui"]["page"]));
        // A file in the folder that the list forgets would be missing from `setup --unpacked`.
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("extension");
        for file in std::fs::read_dir(folder).unwrap() {
            let name = file.unwrap().file_name();
            assert!(
                EXTENSION_FILES.iter().any(|(f, _)| name == *f),
                "{name:?} is not embedded"
            );
        }
        let icons = [&manifest["icons"], &manifest["action"]["default_icon"]];
        for icon in icons.iter().flat_map(|i| i.as_object().unwrap().values()) {
            assert!(has(icon), "{icon} is not embedded");
        }
    }

    #[test]
    fn finds_the_store_copy_in_any_profile() {
        let dir = tempfile::tempdir().unwrap();
        let id = "ddkjiahejlhfcafbddmgiahcphecmpfh";
        std::fs::create_dir_all(dir.path().join("Default/Extensions/other/1.0_0")).unwrap();
        assert!(!has_extension(dir.path(), id));
        std::fs::create_dir_all(dir.path().join("Profile 2/Extensions").join(id)).unwrap();
        assert!(has_extension(dir.path(), id));
        assert!(!has_extension(&dir.path().join("missing"), id));
    }

    #[test]
    fn edge_may_have_the_chrome_web_store_s_copy() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_path_buf()];
        assert_eq!(HostBrowser::Edge.copies_in(&dirs), []);
        let cws = dir
            .path()
            .join("Default/Extensions")
            .join(CHROME_WEB_STORE_ID);
        std::fs::create_dir_all(&cws).unwrap();
        assert_eq!(HostBrowser::Edge.copies_in(&dirs), [Store::ChromeWebStore]);
        assert_eq!(
            HostBrowser::Chrome.copies_in(&dirs),
            [Store::ChromeWebStore]
        );
        // Edge's own store comes first when profiles have both.
        let edge = dir
            .path()
            .join("Profile 1/Extensions")
            .join(EDGE_ADD_ONS_ID);
        std::fs::create_dir_all(edge).unwrap();
        assert_eq!(
            HostBrowser::Edge.copies_in(&dirs),
            [Store::EdgeAddOns, Store::ChromeWebStore]
        );
        // Chrome can't add Edge Add-ons' copy.
        std::fs::remove_dir_all(cws).unwrap();
        assert_eq!(HostBrowser::Chrome.copies_in(&dirs), []);
    }

    /// A machine-wide setup writes no extension: each user's own does.
    #[test]
    fn setup_refuses_an_unpacked_extension_for_every_user() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            setup: SetupArgs,
        }
        let args = ["t", "--browser", "chrome", "--system", "--unpacked"];
        let refused = <Cli as clap::Parser>::try_parse_from(args).map(|cli| cli.setup);
        assert_eq!(
            refused.unwrap_err().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn the_host_accepts_the_unpacked_and_both_store_copies() {
        let ids = [EXTENSION_ID, CHROME_WEB_STORE_ID, EDGE_ADD_ONS_ID];
        // An extension ID is 32 letters from a to p; a typo would lock a store copy out.
        for id in ids {
            assert!(
                id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b)),
                "{id}"
            );
        }
        assert_eq!(allowed_origins(), ids.map(origin));
    }

    #[test]
    fn says_when_the_machine_wide_host_rejects_the_extension() {
        let registration = |system, origins: &[&str]| Registration {
            browser: HostBrowser::Edge,
            system,
            host: None,
            origins: origins.iter().copied().map(origin).collect(),
        };
        let store = "cimighlppcgcoapaliogpjjdehbnofhn";
        let old = registration(true, &[EXTENSION_ID]);
        assert!(old.rejects(EXTENSION_ID).is_none());
        let why = old.rejects(store).unwrap();
        assert!(why.contains("setup --system --browser edge"), "{why}");
        assert!(
            registration(true, &[EXTENSION_ID, store])
                .rejects(store)
                .is_none()
        );
        assert!(
            registration(false, &[EXTENSION_ID])
                .rejects(store)
                .is_none()
        );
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
            assert_eq!(path(HostBrowser::Brave), path(HostBrowser::Chrome));
            assert_eq!(path(HostBrowser::BraveOrigin), path(HostBrowser::Chrome));
        } else {
            assert_eq!(
                path(HostBrowser::Edge),
                Path::new("/etc/opt/edge/native-messaging-hosts").join(&file)
            );
            // brave-core overrides the machine-wide folder with Chrome's, so Brave shares Chrome's
            // file, not Chromium's.
            assert_eq!(path(HostBrowser::Brave), path(HostBrowser::Chrome));
            assert_eq!(path(HostBrowser::BraveOrigin), path(HostBrowser::Chrome));
            assert_ne!(path(HostBrowser::Brave), path(HostBrowser::Chromium));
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
