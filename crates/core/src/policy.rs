//! The enterprise policies a Chromium browser reads from the operating system: the registry on
//! Windows, managed preferences on macOS, JSON files on Linux. ssoxy reads them to say what an
//! organization blocks, and to find the profiles the `UserDataDir` policy moves.
//!
//! Only what the platform holds: policies a browser fetches from its vendor's cloud management
//! (Chrome Enterprise Core, the Edge management service), or for a signed-in work profile, show
//! only on the browser's own policy page (`chrome://policy`, `edge://policy`).
use crate::config::BrowserKind;
use serde_json::{Map, Value};
use std::path::PathBuf;

/// One browser's mandatory platform policies. Where the machine and the user both set one, the
/// browser's choice wins: the machine's on Windows, the user's on macOS.
#[derive(Debug, Default)]
pub struct Policies {
    map: Map<String, Value>,
    unread: Vec<String>,
}

impl From<Map<String, Value>> for Policies {
    fn from(map: Map<String, Value>) -> Self {
        Self {
            map,
            unread: Vec::new(),
        }
    }
}

/// One source of policies, or the path of one that is there but ssoxy couldn't read.
type Layer = Result<Map<String, Value>, String>;

impl Policies {
    /// Reads `browser`'s policies. A source ssoxy cannot reach counts as empty: ssoxy only reports
    /// policies, so one it cannot see is no reason to fail. One it finds but cannot read is in
    /// [`Self::unread`].
    pub fn read(browser: BrowserKind) -> Self {
        let mut all = Self::default();
        let Some(place) = place(browser) else {
            return all;
        };
        let mut layers: Vec<Layer> = platform::read(place).into_iter().collect();
        if cfg!(not(any(windows, target_os = "macos"))) && browser == BrowserKind::Chromium {
            layers.extend(SNAP_CHROMIUM.iter().flat_map(|dir| platform::read(dir)));
        }
        // Each platform lists its sources lowest precedence first.
        for layer in layers {
            match layer {
                Ok(map) => all.map.extend(map),
                Err(path) => all.unread.push(path),
            }
        }
        all
    }

    /// The policy files ssoxy found but couldn't read, such as a macOS plist holding a date, which
    /// `plutil` won't write as JSON.
    pub fn unread(&self) -> &[String] {
        &self.unread
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.map.get(name)
    }

    /// A boolean policy. The Windows registry stores them as 0 or 1.
    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            Value::Bool(b) => Some(*b),
            v => v.as_i64().map(|n| n != 0),
        }
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        self.get(name)?.as_i64()
    }

    /// A list policy's strings; empty when unset.
    pub fn list(&self, name: &str) -> Vec<&str> {
        self.get(name)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// A dictionary policy. The Windows registry and Group Policy store one as a JSON string.
    pub fn dict(&self, name: &str) -> Option<Map<String, Value>> {
        match self.get(name)? {
            Value::Object(m) => Some(m.clone()),
            Value::String(s) => serde_json::from_str(s).ok(),
            _ => None,
        }
    }
}

/// Where `browser` reads its platform policies: a registry key under `HKLM` and `HKCU` on Windows,
/// a managed preferences domain on macOS, a directory on Linux. From the vendors' docs:
/// [Chrome](https://support.google.com/chrome/a/answer/9037717),
/// [Edge](https://learn.microsoft.com/en-us/deployedge/configure-microsoft-edge),
/// [Brave](https://support.brave.app/hc/en-us/articles/360039248271-Group-Policy),
/// [Chromium](https://www.chromium.org/administrators/linux-quick-start/). Vivaldi documents none.
pub fn place(browser: BrowserKind) -> Option<&'static str> {
    use BrowserKind::*;
    let (windows, macos, linux) = match browser {
        Chrome => (
            r"SOFTWARE\Policies\Google\Chrome",
            "com.google.Chrome",
            "/etc/opt/chrome/policies/managed",
        ),
        Edge => (
            r"SOFTWARE\Policies\Microsoft\Edge",
            "com.microsoft.Edge",
            "/etc/opt/edge/policies/managed",
        ),
        Brave => (
            r"SOFTWARE\Policies\BraveSoftware\Brave",
            "com.brave.Browser",
            "/etc/brave/policies/managed",
        ),
        // The same key and folder as Brave: brave-core cuts the product name off the policy key,
        // and has no Origin case for the folder. Only the macOS domain is the app's bundle ID.
        BraveOrigin => (
            r"SOFTWARE\Policies\BraveSoftware\Brave",
            "com.brave.Browser.origin",
            "/etc/brave/policies/managed",
        ),
        Chromium => (
            r"SOFTWARE\Policies\Chromium",
            "org.chromium.Chromium",
            "/etc/chromium/policies/managed",
        ),
        Vivaldi => return None,
    };
    Some(if cfg!(windows) {
        windows
    } else if cfg!(target_os = "macos") {
        macos
    } else {
        linux
    })
}

/// Where the Chromium snap reads policies, instead of `/etc/chromium/policies/managed`: checked with
/// Chromium 158 from the Snap Store on Ubuntu 26.04, where a policy in either applied and one in
/// `/etc/chromium` did not.
const SNAP_CHROMIUM: [&str; 2] = [
    "/etc/chromium-browser/policies/managed",
    "/var/snap/chromium/current/policies/managed",
];

/// Whether Chrome is enrolled in Chrome Enterprise Core, whose policies come from Google's Admin
/// console and show only on `chrome://policy`. IT enrolls it with a token in the
/// `CloudManagementEnrollmentToken` policy or, on macOS and Linux, in a file
/// ([Google](https://support.google.com/chrome/a/answer/9301891)). The Edge management service
/// needs no token, only a work account signed in to Edge, so ssoxy can't tell for Edge.
/// `policies` are `browser`'s, as [`Policies::read`] gives them.
pub fn cloud_enrolled(browser: BrowserKind, policies: &Policies) -> bool {
    if browser != BrowserKind::Chrome {
        return false;
    }
    let file = if cfg!(target_os = "macos") {
        "/Library/Google/Chrome/CloudManagementEnrollmentToken"
    } else {
        "/etc/opt/chrome/policies/enrollment/CloudManagementEnrollmentToken"
    };
    policies.get("CloudManagementEnrollmentToken").is_some()
        || (!cfg!(windows) && std::path::Path::new(file).exists())
}

/// The directory the `UserDataDir` policy gives `browser`'s profiles, if it sets one. Browsers read
/// it on Windows and macOS only
/// ([definition](https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/Miscellaneous/UserDataDir.yaml)),
/// with the variables of
/// [Supported directory variables](https://support.google.com/chrome/a/answer/9866158).
pub fn user_data_dir(browser: BrowserKind) -> Option<PathBuf> {
    if !cfg!(any(windows, target_os = "macos")) {
        return None;
    }
    let raw = Policies::read(browser)
        .get("UserDataDir")?
        .as_str()?
        .to_owned();
    Some(expand(&raw, platform::variable).into())
}

/// `raw` with each variable the browser knows replaced, as the browser does it: quotes around the
/// whole value dropped, then each variable's first occurrence replaced
/// ([Windows](https://chromium.googlesource.com/chromium/src/+/main/chrome/install_static/policy_path_parser.cc),
/// [macOS](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/policy/policy_path_parser_mac.mm)).
fn expand(raw: &str, variable: impl Fn(&str) -> Option<String>) -> String {
    let quoted = |q| raw.len() > 1 && raw.starts_with(q) && raw.ends_with(q);
    let mut out = if quoted('"') || quoted('\'') {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    };
    for name in platform::VARIABLES {
        let var = format!("${{{name}}}");
        if out.contains(&var)
            && let Some(value) = variable(name)
        {
            out = out.replacen(&var, &value, 1);
        }
    }
    out
}

#[cfg(windows)]
mod platform {
    use serde_json::{Map, Value};
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTSClientName, WTSFreeMemory, WTSQuerySessionInformationW,
        WTSWinStationName,
    };
    use windows::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };
    use windows::Win32::System::WindowsProgramming::GetUserNameW;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_Windows,
    };
    use windows::core::PWSTR;
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

    pub(super) const VARIABLES: [&str; 11] = [
        "windows",
        "program_files",
        "global_app_data",
        "profile",
        "local_app_data",
        "roaming_app_data",
        "documents",
        "user_name",
        "machine_name",
        "client_name",
        "session_name",
    ];

    pub(super) fn read(key: &str) -> [super::Layer; 2] {
        [CURRENT_USER, LOCAL_MACHINE]
            .map(|hive| Ok(hive.open(key).map(|k| policies(&k)).unwrap_or_default()))
    }

    /// A key's values, and each subkey as a list policy: Group Policy writes a list as a subkey
    /// whose values are named 1, 2, ...
    fn policies(key: &Key) -> Map<String, Value> {
        let mut out: Map<_, _> = key
            .values()
            .into_iter()
            .flatten()
            .filter_map(|(name, v)| Some((name, scalar(v)?)))
            .collect();
        for sub in key.keys().into_iter().flatten() {
            // Recommended policies, which the user may change.
            if sub == "Recommended" {
                continue;
            }
            let Ok(list) = key.open(&sub) else { continue };
            let mut items: Vec<_> = list.values().into_iter().flatten().collect();
            items.sort_by_key(|(n, _)| n.parse::<u64>().unwrap_or(u64::MAX));
            let items = items.into_iter().filter_map(|(_, v)| scalar(v)).collect();
            out.insert(sub, Value::Array(items));
        }
        out
    }

    fn scalar(v: windows_registry::Value) -> Option<Value> {
        match v.ty() {
            Type::U32 => u32::try_from(v).ok().map(Value::from),
            Type::U64 => u64::try_from(v).ok().map(Value::from),
            Type::String | Type::ExpandString => String::try_from(v).ok().map(Value::from),
            _ => None,
        }
    }

    pub(super) fn variable(name: &str) -> Option<String> {
        let path = |p: Option<std::path::PathBuf>| Some(p?.to_string_lossy().into_owned());
        match name {
            "windows" => path(crate::browser::known_folder(&FOLDERID_Windows)),
            "program_files" => path(crate::browser::known_folder(&FOLDERID_ProgramFiles)),
            "global_app_data" => path(crate::browser::known_folder(&FOLDERID_ProgramData)),
            "profile" => path(dirs::home_dir()),
            "local_app_data" => path(dirs::data_local_dir()),
            "roaming_app_data" => path(dirs::data_dir()),
            "documents" => path(dirs::document_dir()),
            // SAFETY (both): `wide` passes a buffer of `len` UTF-16 units, or none to get the size.
            "user_name" => wide(|buf, len| unsafe { GetUserNameW(buf, len) }),
            "machine_name" => wide(|buf, len| unsafe {
                GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf, len)
            }),
            "client_name" => session(WTSClientName),
            "session_name" => session(WTSWinStationName),
            _ => None,
        }
    }

    /// Calls a Win32 function that writes a string into a caller's buffer twice: once for the size.
    fn wide(call: impl Fn(Option<PWSTR>, *mut u32) -> windows::core::Result<()>) -> Option<String> {
        let mut len = 0;
        let _ = call(None, &mut len);
        let mut buf = vec![0u16; len as usize];
        call(Some(PWSTR(buf.as_mut_ptr())), &mut len).ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    /// A string about this Remote Desktop or Citrix session.
    fn session(class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS) -> Option<String> {
        let (mut buf, mut len) = (PWSTR::null(), 0);
        // SAFETY: on success Windows allocates a NUL-terminated string, copied, then freed with
        // WTSFreeMemory as it requires.
        unsafe {
            WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, class, &mut buf, &mut len)
                .ok()?;
            let s = buf.to_string().ok();
            WTSFreeMemory(buf.0.cast());
            s
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use serde_json::Map;

    pub(super) const VARIABLES: [&str; 4] = ["users", "documents", "user_name", "machine_name"];

    /// Managed preferences: an MDM profile installs them for the device in `/Library/Managed
    /// Preferences` and for one user in a folder named after them in it. Values the user writes with
    /// `defaults` are not policies. The browser reads them with `CFPreferencesCopyAppValue`, which
    /// gives the user's value over the machine's (checked on a hosted macOS 26 runner), so the
    /// user's file comes last.
    pub(super) fn read(domain: &str) -> [super::Layer; 2] {
        let dir = std::path::Path::new("/Library/Managed Preferences");
        let file = format!("{domain}.plist");
        [
            Some(dir.join(&file)),
            user().map(|u| dir.join(u).join(&file)),
        ]
        .map(|p| p.map_or(Ok(Map::new()), |p| plist(&p)))
    }

    /// The plist as JSON, through the system's `plutil`, so no plist parser ships in ssoxy.
    /// `plutil` refuses a plist with a date or data value in it.
    fn plist(path: &std::path::Path) -> super::Layer {
        if !path.exists() {
            return Ok(Map::new());
        }
        std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| serde_json::from_slice(&o.stdout).ok())
            .ok_or_else(|| path.display().to_string())
    }

    // shortcut: USER, else the home folder's name, which macOS names after the short user name;
    // look the user up with getpwuid_r if a login without USER and with a renamed home shows up.
    fn user() -> Option<String> {
        std::env::var("USER").ok().or_else(|| {
            Some(
                dirs::home_dir()?
                    .file_name()?
                    .to_string_lossy()
                    .into_owned(),
            )
        })
    }

    pub(super) fn variable(name: &str) -> Option<String> {
        match name {
            "users" => Some("/Users".to_owned()),
            "documents" => Some(dirs::document_dir()?.to_string_lossy().into_owned()),
            "user_name" => user(),
            "machine_name" => {
                let out = std::process::Command::new("/usr/sbin/scutil")
                    .args(["--get", "LocalHostName"])
                    .output()
                    .ok()?;
                let name = String::from_utf8(out.stdout).ok()?;
                Some(name.trim().to_owned()).filter(|n| !n.is_empty())
            }
            _ => None,
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub(super) const VARIABLES: [&str; 0] = [];

    /// Every file in the directory, in name order, a later file winning, as the browser reads them
    /// ([source](https://chromium.googlesource.com/chromium/src/+/main/components/policy/core/common/config_dir_policy_loader.cc)).
    /// A file the browser can't parse doesn't apply, so ssoxy skips it too.
    pub(super) fn read(dir: &str) -> Vec<super::Layer> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        files
            .iter()
            .filter_map(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok())
            .map(Ok)
            .collect()
    }

    pub(super) fn variable(_: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policies(v: Value) -> Policies {
        Policies::from(v.as_object().unwrap().clone())
    }

    #[test]
    fn reads_values_as_each_platform_stores_them() {
        let p = policies(json!({
            "NativeMessagingUserLevelHosts": 0,
            "DeveloperToolsAvailability": 2,
            "ExtensionInstallBlocklist": ["*", 3],
            "ExtensionSettings": "{\"*\": {\"installation_mode\": \"blocked\"}}",
        }));
        assert_eq!(p.bool("NativeMessagingUserLevelHosts"), Some(false));
        assert_eq!(p.int("DeveloperToolsAvailability"), Some(2));
        assert_eq!(p.list("ExtensionInstallBlocklist"), ["*"]);
        assert!(p.list("Missing").is_empty());
        let settings = p.dict("ExtensionSettings").unwrap();
        assert_eq!(settings["*"]["installation_mode"], "blocked");
    }

    #[test]
    fn expands_the_first_of_each_variable_inside_quotes() {
        let first = platform::VARIABLES.first().copied();
        let lookup = |name: &str| (Some(name) == first).then(|| "X".to_owned());
        let Some(var) = first.map(|v| format!("${{{v}}}")) else {
            assert_eq!(expand("'/a/${user_name}'", lookup), "/a/${user_name}");
            return;
        };
        assert_eq!(
            expand(&format!("\"{var}/{var}/${{nope}}\""), lookup),
            format!("X/{var}/${{nope}}")
        );
        assert_eq!(expand("\"", lookup), "\"", "a lone quote stays");
    }

    #[cfg(windows)]
    #[test]
    fn reads_group_policy_lists_and_skips_recommended() {
        let path = format!(r"Software\ssoxy-policy-test-{}", std::process::id());
        let key = windows_registry::CURRENT_USER.create(&path).unwrap();
        let _cleanup = Cleanup(&path);
        key.set_u32("NativeMessagingUserLevelHosts", 0).unwrap();
        key.set_string("ExtensionSettings", r#"{"*":{}}"#).unwrap();
        let list = key.create("ExtensionInstallBlocklist").unwrap();
        list.set_string("10", "b").unwrap();
        list.set_string("2", "a").unwrap();
        key.create("Recommended").unwrap().set_u32("X", 1).unwrap();
        let p = Policies::from(platform::read(&path)[0].clone().unwrap());
        assert_eq!(p.bool("NativeMessagingUserLevelHosts"), Some(false));
        assert_eq!(
            p.list("ExtensionInstallBlocklist"),
            ["a", "b"],
            "in numeric order"
        );
        assert!(p.dict("ExtensionSettings").is_some());
        assert!(p.get("Recommended").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn expands_windows_folders_and_names() {
        let got = expand(
            r"${local_app_data}\x\${user_name}\${machine_name}",
            platform::variable,
        );
        let user = std::env::var("USERNAME").unwrap();
        let local = dirs::data_local_dir().unwrap();
        let want = format!(r"{}\x\{user}\", local.display());
        assert!(
            got.to_lowercase().starts_with(&want.to_lowercase()),
            "{got}"
        );
        assert!(!got.contains("${"), "{got}");
        assert!(
            platform::variable("session_name").is_some(),
            "every logon has a session"
        );
    }

    #[cfg(windows)]
    struct Cleanup<'a>(&'a str);

    #[cfg(windows)]
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = windows_registry::CURRENT_USER.remove_tree(self.0);
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn a_later_file_wins_on_linux() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.json"), r#"{"X": 1, "Y": 1}"#).unwrap();
        std::fs::write(dir.path().join("b.json"), r#"{"X": 2}"#).unwrap();
        std::fs::write(dir.path().join("c.json"), "not json").unwrap();
        let mut all = Map::new();
        for layer in platform::read(dir.path().to_str().unwrap()) {
            all.extend(layer.unwrap());
        }
        assert_eq!(all, json!({"X": 2, "Y": 1}).as_object().unwrap().clone());
    }
}
