//! `ssoxy-extension install` and `uninstall`: tell one browser where the native messaging host is,
//! and add the extension from its store (see `store.rs`) or write it for the browser to load
//! unpacked. The host's paths and registry keys are the ones from each
//! browser's native messaging docs: per user by default, machine-wide with `--system`
//! ([Chrome](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging#native-messaging-host-location),
//! [Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
use crate::{
    ACTIONS_EXTENSION_ID, CHROME_WEB_STORE_ID, EDGE_ADD_ONS_ID, EXTENSION_ID, HOST_NAME,
    INSTALL_FROM_STORE, policy,
    store::{self, Store},
};
use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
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
    ("group.html", include_bytes!("../extension/group.html")),
    ("popup.html", include_bytes!("../extension/popup.html")),
    ("popup.js", include_bytes!("../extension/popup.js")),
    ("icon-16.png", include_bytes!("../extension/icon-16.png")),
    ("icon-32.png", include_bytes!("../extension/icon-32.png")),
    ("icon-48.png", include_bytes!("../extension/icon-48.png")),
    ("icon-128.png", include_bytes!("../extension/icon-128.png")),
];

/// What "ssoxy actions" adds to the extension's files: the DevTools relay, and a service worker
/// that runs it before background.js. Not in the store package, which zips `extension/`.
const ACTIONS_FILES: [(&str, &[u8]); 2] = [
    ("relay.js", include_bytes!("../actions/relay.js")),
    ("actions.js", include_bytes!("../actions/actions.js")),
];

/// The public key of "ssoxy actions", which gives it its own ID, [`ACTIONS_EXTENSION_ID`].
const ACTIONS_KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwcF6i2M3ZE6rBUPPVAWS1iiXLlS9dnSQrxCK+jmNrkGIxSMcLsueOql7SFKNGQrcZpTwpUeHVJHr8XlrOxUvgZ3qirIJn0WiDBEmOhGoZ4TqDpqR4hdWFrUU2pA8CmvHwjADK/QNW35zk3Msae2VtBgOY+6H1yVwHnPzvwG/OE09GWF4KRXFAw+WFRKdSYV4utcj2cIImkK5V3Z3JmUpa3I8vi30ov2x0a+IfWgRkl24Ld/i1mI2drjwunjYT8rnasKtKUt3bYfiICNwnFBvhLz1qDQlTvyy5buyhrTwKmvJfsc0RlYmWoj4EtoMuxJNasiIObuO5TOtpXAncyNN7wIDAQAB";

/// The manifest of "ssoxy actions": the ssoxy extension plus `debugger`, which lets ssoxy drive
/// the tabs it opens (docs/adr/0022-extension-debugger.md), and `webNavigation`, to follow a tab a
/// click opens. `webNavigation` adds no install warning to `debugger`'s.
pub fn actions_manifest() -> String {
    let mut m: serde_json::Value = serde_json::from_str(MANIFEST).expect("the manifest is JSON");
    m["name"] = "ssoxy actions".into();
    m["description"] = "Gives ssoxy on this computer the cookies and pages of the sites you \
        allow, and lets it click on them for you, while the browser runs."
        .into();
    m["key"] = ACTIONS_KEY.into();
    m["background"]["service_worker"] = "actions.js".into();
    // Child sessions of cross-site frames (`DebuggerSession.sessionId`).
    m["minimum_chrome_version"] = "125".into();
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
}

#[derive(Args, Debug, Clone)]
pub struct InstallArgs {
    #[command(flatten)]
    pub host: HostArgs,
    /// Write the extension for you to load unpacked in Developer mode, instead of having the
    /// browser add it from its store. For a browser that can't reach the store, or to try a change
    /// to the extension.
    #[arg(long)]
    pub unpacked: bool,
    /// Write "ssoxy actions" instead of the ssoxy extension, to load unpacked: the same, plus the
    /// browser's debugger, so ssoxy-webtools can run actions in your browser without remote
    /// debugging. The browser then shows a "started debugging this browser" bar while an action
    /// runs.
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
        let dir = self.flatpak_profile()?.join("NativeMessagingHosts");
        Some(dir.join(format!("{HOST_NAME}.json")))
    }

    /// The user data folder of the browser's Flathub Flatpak, if that is installed.
    #[cfg(target_os = "linux")]
    pub(crate) fn flatpak_profile(self) -> Option<PathBuf> {
        let (id, profile) = self.flatpak();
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

    /// The browser's policies that stop the extension from working: the copy from `store`, or the
    /// unpacked one when `None`. `entry` says whether `install` has the browser add it from its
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

/// One host manifest `install` wrote.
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
                 with `ssoxy-extension install --system --browser {1}` from this version",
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

/// Whether `install` wrote the extension for the user to load unpacked, in some browser.
fn wrote_unpacked() -> bool {
    extension_dir(false).is_ok_and(|d| d.exists())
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

/// The origins the host answers: the extension loaded unpacked and from each store, and "ssoxy
/// actions".
fn allowed_origins() -> Vec<String> {
    [
        EXTENSION_ID,
        CHROME_WEB_STORE_ID,
        EDGE_ADD_ONS_ID,
        ACTIONS_EXTENSION_ID,
    ]
    .into_iter()
    .map(origin)
    .collect()
}

pub fn install(args: InstallArgs) -> Result<u8> {
    let InstallArgs {
        host: args,
        unpacked,
        actions,
    } = args;
    let (browser, page) = (args.browser.name(), args.browser.extensions_page());
    // The copy the browser will have, for the checks at the end: a store's unless `--unpacked`,
    // and with `--system` the one each user then adds. Edge may have the Chrome Web Store's
    // already, which `install` keeps rather than add a second.
    // "ssoxy actions" has no store listing: it is always loaded unpacked.
    let from_store = (INSTALL_FROM_STORE && !unpacked && !actions).then(|| {
        let has = args.browser.store_copy().filter(|_| !args.system);
        has.unwrap_or(args.browser.store())
    });
    let id = match from_store {
        Some(store) => store.id(),
        None if actions => ACTIONS_EXTENSION_ID,
        None => EXTENSION_ID,
    };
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
    crate::win::set_registry(args.system, &args.browser.registry_key(), None, &path)
        .with_context(|| format!("setting {}", hive_key(args.system, args.browser)))
        .map_err(|e| needs_admin(e, args.system))?;
    let moves = if host == exe {
        "; run this command again if that file moves or an upgrade removes it"
    } else {
        ", a link that follows upgrades"
    };
    let mut entry = false;
    if args.system {
        // Each user's `install` then writes one, so BlockExternalExtensions would stop them.
        entry = from_store.is_some() && args.browser.takes_entries();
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
        let flag = if actions { " --actions" } else { "" };
        println!(
            "Each user still adds the extension: `ssoxy-extension install --browser \
             {browser}{flag}` does it or says how, unless IT installs it by policy."
        );
    } else if let Some(listing) = from_store {
        let own = listing == args.browser.store();
        let entries = if own {
            store::add(args.browser, id)?
        } else {
            Vec::new()
        };
        entry = !entries.is_empty();
        println!(
            "Registered the ssoxy native messaging host for {browser}: it starts {}{moves}.",
            host.display()
        );
        let (name, store, page) = (args.browser.kind().name(), listing.name(), listing.page());
        if !own {
            println!(
                "\n{name} already has the ssoxy extension from {store}, so ssoxy doesn't add a \
                 second copy from {}. In a {name} profile that doesn't have it yet, add it from \
                 {page}",
                args.browser.store().name()
            );
        } else if entries.is_empty() {
            println!(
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
            println!(
                "Asked {name} to add the ssoxy extension from {store} ({}).\n\n{when}{ask}. If it \
                 doesn't, for example because you removed the extension before, add it from {page}",
                entries.join(", ")
            );
            if cfg!(windows) && args.browser != HostBrowser::Edge {
                println!(
                    "Chrome, Brave and Chromium all read that key, so each of them that is \
                     installed offers the extension."
                );
            }
            // A snap keeps its profile under ~/snap, so it never sees the entry.
            #[cfg(target_os = "linux")]
            if let Some(snap) = args
                .browser
                .snap()
                .filter(|s| Path::new("/snap/bin").join(s).exists())
            {
                println!(
                    "If you use the {snap} snap, it doesn't read that entry: add the extension \
                     there from {page}"
                );
            }
        }
        println!(
            "\nThen open the site you use with ssoxy, click the ssoxy icon in the toolbar (under \
             the puzzle piece) and allow the site."
        );
        if wrote_unpacked() {
            println!(
                "\nIf you loaded the ssoxy extension unpacked before (ID {EXTENSION_ID}), remove \
                 that copy on {}.",
                args.browser.extensions_page()
            );
        }
    } else {
        let ext = extension_dir(actions)?;
        let manifest = actions_manifest();
        let extra = if actions { &ACTIONS_FILES[..] } else { &[] };
        for (name, contents) in EXTENSION_FILES.iter().chain(extra) {
            let contents = match (actions, *name) {
                (true, "manifest.json") => manifest.as_bytes(),
                _ => contents,
            };
            write(&ext.join(name), contents, false)?;
        }
        let ext = ext.display();
        let (what, id) = match actions {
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
        if actions {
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
    let stale = registered()
        .into_iter()
        .find(|r| r.system && r.browser == args.browser)
        .and_then(|r| r.rejects(id))
        .filter(|_| !args.system);
    if let Some(stale) = stale {
        println!("\nBut {stale}.");
    }
    let policies = Policies::read(args.browser.kind());
    let problems = args.browser.policy_problems(&policies, from_store, entry);
    if problems != policy::Problems::default() {
        println!(
            "\nYour organization's policies for {} {}stop this from working:",
            args.browser.kind().name(),
            if problems.sure.is_empty() { "may " } else { "" }
        );
        for p in problems.sure.iter().chain(&problems.maybe) {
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
pub(crate) fn remove(path: &Path) -> Result<()> {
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
                let manifest = other.manifest_path(args.system)?;
                crate::win::set_registry(args.system, &key, None, &manifest)
            }
            None => crate::win::delete_registry(args.system, &key).map(drop),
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
    if let Some(id) = (!args.system).then(|| args.browser.store().id()) {
        let name = args.browser.kind().name();
        // On Windows, Chrome, Brave and Chromium share the entry: keep it while another uses it.
        #[cfg(windows)]
        let shared = HostBrowser::value_variants()
            .iter()
            .find(|b| {
                b.entry_key(id) == args.browser.entry_key(id)
                    && b.manifest_path(false).is_ok_and(|p| p.exists())
            })
            .filter(|_| crate::win::registry_has(false, &args.browser.entry_key(id), "update_url"));
        #[cfg(unix)]
        let shared: Option<&HostBrowser> = None;
        // Whether that told the user what happens to the copy from the browser's own store.
        let told = if let Some(other) = shared {
            println!(
                "{name} keeps the ssoxy extension from {0}: it reads the same entry as {1}, which \
                 still uses it. Remove the extension on {2}, or run `ssoxy-extension uninstall \
                 --browser {3}` too.",
                args.browser.store().name(),
                other.kind().name(),
                args.browser.extensions_page(),
                other.name()
            );
            true
        } else if store::remove(args.browser, id)? {
            println!(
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
            println!(
                "{name} has the ssoxy extension from {}: remove it on {}.",
                copy.name(),
                args.browser.extensions_page()
            );
        }
    }
    for ext in [extension_dir(false)?, extension_dir(true)?] {
        // The extension's files are the user's: `--system` runs as an administrator. A
        // machine-wide host still serves this user, who still loads the extension from there.
        if args.system || !registered().is_empty() || !ext.exists() {
            continue;
        }
        // Only the files `install` wrote, in case the user keeps something of theirs there.
        for (name, _) in EXTENSION_FILES.iter().chain(&ACTIONS_FILES) {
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
        // "ssoxy actions" runs its own service worker, which loads the relay and background.js.
        let actions: serde_json::Value = serde_json::from_str(&actions_manifest()).unwrap();
        let worker = actions["background"]["service_worker"].as_str();
        let (_, code) = ACTIONS_FILES
            .iter()
            .find(|(n, _)| Some(*n) == worker)
            .unwrap();
        let code = std::str::from_utf8(code).unwrap();
        for file in ["relay.js", "background.js"] {
            assert!(code.contains(file), "{file} is not loaded");
        }
    }

    /// The relay and background.js share one global scope, where the later of two functions with
    /// one name replaces the other without a word.
    #[test]
    fn the_relay_names_nothing_background_js_names() {
        let names = |code: &str| -> std::collections::HashSet<String> {
            let kinds = ["async function ", "function ", "const ", "let ", "class "];
            code.lines()
                .filter_map(|l| kinds.iter().find_map(|k| l.strip_prefix(k)))
                .map(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$'))
                .filter_map(|mut words| words.next().map(str::to_owned))
                .collect()
        };
        let file = |n: &str| {
            let mut all = ACTIONS_FILES.iter().chain(EXTENSION_FILES.iter());
            let (_, code) = all.find(|(f, _)| *f == n).unwrap();
            std::str::from_utf8(code).unwrap()
        };
        let relay = names(file("relay.js"));
        assert!(relay.contains("relay"), "{relay:?}");
        let background = names(file("background.js"));
        let shared: Vec<_> = relay.intersection(&background).collect();
        assert!(shared.is_empty(), "both name {shared:?}");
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

    #[test]
    fn the_host_accepts_the_unpacked_and_both_store_copies() {
        let ids = [
            EXTENSION_ID,
            CHROME_WEB_STORE_ID,
            EDGE_ADD_ONS_ID,
            ACTIONS_EXTENSION_ID,
        ];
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
        assert!(why.contains("install --system --browser edge"), "{why}");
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
