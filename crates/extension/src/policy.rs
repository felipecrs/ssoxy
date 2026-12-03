//! What a browser's enterprise policies block for the ssoxy extension, and the change that would
//! allow it, following Chromium's own rules, which Edge and Brave share. The policies are defined in
//! <https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/>.
use crate::{EXTENSION_ID, HOST_NAME};
use serde_json::{Map, Value};
use ssoxy_core::policy::Policies;

/// Where the full story and the snippets for IT are.
pub(crate) const DOC: &str =
    "https://github.com/felipecrs/ssoxy/blob/master/docs/company-machines.md";

/// The permissions in the embedded extension's manifest, which `blocked_permissions` must spare.
fn permissions() -> Vec<String> {
    let manifest: Value = serde_json::from_str(crate::install::MANIFEST).unwrap_or_default();
    manifest["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some(p.as_str()?.to_owned()))
        .collect()
}

/// How the policies treat the extension's ID.
#[derive(Debug, PartialEq)]
enum Mode {
    Allowed,
    /// Blocked, and the policy that blocks it.
    Blocked(String),
    /// Installed by policy, so neither Developer mode nor a default block matters.
    Forced,
}

type Entry = Option<Map<String, Value>>;

/// The `ExtensionSettings` entries that apply: the one naming the ID (keys can list several IDs,
/// comma-separated) and the default, `*`.
fn settings(p: &Policies) -> (Entry, Entry) {
    let all = p.dict("ExtensionSettings").unwrap_or_default();
    let ours = all
        .iter()
        .find(|(k, _)| k.split(',').any(|id| id.trim() == EXTENSION_ID))
        .and_then(|(_, v)| v.as_object().cloned());
    (ours, all.get("*").and_then(Value::as_object).cloned())
}

fn installation_mode(entry: Option<&Map<String, Value>>) -> Option<&str> {
    entry?.get("installation_mode")?.as_str()
}

/// The default for extensions without a setting of their own, when that is to block them: the
/// legacy blocklist's `*`, or `CloudExtensionRequestEnabled`, which has users request each
/// extension; `ExtensionSettings`' `*` entry overrides both
/// ([`ExtensionManagement::Refresh`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/extension_management.cc)).
fn default_block(p: &Policies, star: Option<&Map<String, Value>>) -> Option<String> {
    match installation_mode(star) {
        Some(m @ ("blocked" | "removed")) => Some(format!(
            "ExtensionSettings sets \"installation_mode\": \"{m}\" for \"*\""
        )),
        Some(_) => None,
        None if p.list("ExtensionInstallBlocklist").contains(&"*") => {
            Some("ExtensionInstallBlocklist contains \"*\"".to_owned())
        }
        None => (p.bool("CloudExtensionRequestEnabled") == Some(true))
            .then(|| "CloudExtensionRequestEnabled is true".to_owned()),
    }
}

/// The ID's own installation mode, `None` when no policy names it. Chromium applies the allowlist,
/// then the blocklist, then the forcelist, then `ExtensionSettings`.
fn own_mode(p: &Policies, ours: Option<&Map<String, Value>>) -> Option<Mode> {
    let mut mode = None;
    if p.list("ExtensionInstallAllowlist").contains(&EXTENSION_ID) {
        mode = Some(Mode::Allowed);
    }
    if p.list("ExtensionInstallBlocklist").contains(&EXTENSION_ID) {
        mode = Some(Mode::Blocked(format!(
            "ExtensionInstallBlocklist contains {EXTENSION_ID}"
        )));
    }
    let forced = p.list("ExtensionInstallForcelist");
    if forced
        .iter()
        .any(|e| e.split(';').next() == Some(EXTENSION_ID))
    {
        mode = Some(Mode::Forced);
    }
    match installation_mode(ours) {
        Some(m @ ("blocked" | "removed")) => Some(Mode::Blocked(format!(
            "ExtensionSettings sets \"installation_mode\": \"{m}\" for {EXTENSION_ID}"
        ))),
        Some("force_installed" | "normal_installed") => Some(Mode::Forced),
        Some(_) => Some(Mode::Allowed),
        None => mode,
    }
}

/// Whether any policy names the ID. If one does, the ID inherits only `installation_mode` from
/// `ExtensionSettings`' `*` entry, not its hosts or permissions (the policy's description).
fn named(p: &Policies, ours: Option<&Map<String, Value>>) -> bool {
    ours.is_some() || own_mode(p, None).is_some()
}

/// A field of the `ExtensionSettings` entry that applies to the extension.
fn field<'a>(
    p: &Policies,
    ours: Option<&'a Map<String, Value>>,
    star: Option<&'a Map<String, Value>>,
    name: &str,
) -> Vec<&'a str> {
    let entry = if named(p, ours) { ours } else { star };
    entry
        .and_then(|e| e.get(name)?.as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// What `browser`'s policies block for the extension, one sentence each, naming the policy and the
/// change that would allow it. `system_host` says whether a machine-wide host is registered.
pub(crate) fn problems(p: &Policies, browser: &str, system_host: bool) -> Vec<String> {
    let mut out = Vec::new();
    let (ours, star) = settings(p);
    let mode = own_mode(p, ours.as_ref());
    if let Some(Mode::Blocked(why)) = &mode {
        out.push(format!(
            "{browser}'s policy blocks the ssoxy extension ({why}). IT can allow it by putting \
             {EXTENSION_ID} on ExtensionInstallAllowlist and off ExtensionInstallBlocklist, or \
             setting its \"installation_mode\" to \"allowed\" in ExtensionSettings."
        ));
    }
    let forced = mode == Some(Mode::Forced);
    // Chromium refuses every unpacked load when extensions are blocked by default, allowlisted
    // or not: it cannot know the ID before loading
    // (https://chromium.googlesource.com/chromium/src/+/main/extensions/browser/unpacked_installer.cc).
    if !forced && let Some(why) = default_block(p, star.as_ref()) {
        out.push(format!(
            "{browser}'s policy blocks extensions by default ({why}), and then {browser} loads no \
             unpacked extension, even one on ExtensionInstallAllowlist. Only a packed copy that IT \
             force-installs would load; see {DOC}."
        ));
    }
    // `ExtensionSettings`' `*` entry wins over the legacy policy, as in `default_block`.
    let types = star
        .as_ref()
        .and_then(|s| s.get("allowed_types")?.as_array())
        .map(|t| {
            let t = t.iter().filter_map(Value::as_str).collect();
            (t, "allowed_types in ExtensionSettings")
        })
        .or_else(|| {
            p.get("ExtensionAllowedTypes")?;
            Some((p.list("ExtensionAllowedTypes"), "ExtensionAllowedTypes"))
        });
    if let Some((types, from)) = types.filter(|(t, _)| !t.contains(&"extension")) {
        out.push(format!(
            "{browser}'s policy allows only these kinds of extension: {} ({from}). IT can add \
             \"extension\".",
            types.join(", ")
        ));
    }
    let blocked: Vec<_> = field(p, ours.as_ref(), star.as_ref(), "blocked_permissions")
        .into_iter()
        .filter(|b| permissions().iter().any(|p| p == b))
        .collect();
    if !blocked.is_empty() {
        out.push(format!(
            "{browser}'s policy blocks the {} permission the ssoxy extension needs \
             (blocked_permissions in ExtensionSettings). IT can give {EXTENSION_ID} an \
             ExtensionSettings entry of its own without them.",
            blocked.join(" and ")
        ));
    }
    if !forced && let Some(why) = developer_mode_off(p) {
        out.push(format!(
            "{browser}'s policy turns off Developer mode ({why}), which loading the extension \
             unpacked needs, and {browser} disables an unpacked extension already loaded. IT can \
             set ExtensionDeveloperModeSettings to 0, which allows Developer mode without \
             allowing DevTools."
        ));
    }
    let deny = p.list("NativeMessagingBlocklist");
    let denied = deny.contains(&"*") || deny.contains(&HOST_NAME);
    if denied && !p.list("NativeMessagingAllowlist").contains(&HOST_NAME) {
        let which = if deny.contains(&"*") {
            "\"*\""
        } else {
            HOST_NAME
        };
        out.push(format!(
            "{browser}'s policy blocks native messaging hosts (NativeMessagingBlocklist contains \
             {which}), which the extension talks to ssoxy through. IT can add {HOST_NAME} to \
             NativeMessagingAllowlist."
        ));
    }
    if p.bool("NativeMessagingUserLevelHosts") == Some(false) && !system_host {
        out.push(format!(
            "{browser}'s policy allows only native messaging hosts registered for the whole \
             machine (NativeMessagingUserLevelHosts is false), and ssoxy's is registered for this \
             user. An administrator can register it machine-wide with `ssoxy-extension install \
             --browser {} --system`.",
            browser.to_lowercase()
        ));
    }
    out
}

/// Why Developer mode is off, if a policy turns it off. `DeveloperToolsAvailability` = 2 does it
/// only while `ExtensionDeveloperModeSettings` is unset.
fn developer_mode_off(p: &Policies) -> Option<String> {
    match p.int("ExtensionDeveloperModeSettings") {
        Some(1) => Some("ExtensionDeveloperModeSettings is 1".to_owned()),
        Some(_) => None,
        None => (p.int("DeveloperToolsAvailability") == Some(2))
            .then(|| "DeveloperToolsAvailability is 2".to_owned()),
    }
}

/// The policy that keeps the extension from `host`'s cookies, if one does: `runtime_blocked_hosts`
/// without a `runtime_allowed_hosts` exception.
pub(crate) fn blocked_host(p: &Policies, host: &str) -> Option<String> {
    let (ours, star) = settings(p);
    let matches = |name| {
        field(p, ours.as_ref(), star.as_ref(), name)
            .into_iter()
            .find(|pattern| host_matches(pattern, host))
    };
    let pattern = matches("runtime_blocked_hosts")?;
    if matches("runtime_allowed_hosts").is_some() {
        return None;
    }
    let scope = if named(p, ours.as_ref()) {
        EXTENSION_ID
    } else {
        "\"*\""
    };
    Some(format!(
        "runtime_blocked_hosts in ExtensionSettings has {pattern} for {scope}, which keeps \
         extensions away from {host}'s cookies"
    ))
}

/// Whether a `runtime_blocked_hosts` pattern covers `host`. The patterns are match patterns
/// without a path (`*://*.example.com`, `https://example.com`, `<all_urls>`), and a host may end in
/// `.*` for any top-level domain.
fn host_matches(pattern: &str, host: &str) -> bool {
    if pattern == "<all_urls>" {
        return true;
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "*" | "http" | "https") {
        return false;
    }
    let pat = rest.split(['/', ':']).next().unwrap_or_default();
    let host = host.to_ascii_lowercase();
    let (sub, pat) = match pat.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None if pat == "*" => return true,
        None => (false, pat),
    };
    let pat = pat.to_ascii_lowercase();
    let same = |h: &str| match pat.strip_suffix(".*") {
        Some(base) => h
            .strip_prefix(base)
            .and_then(|tld| tld.strip_prefix('.'))
            .is_some_and(|tld| !tld.is_empty()),
        None => h == pat,
    };
    same(&host) || (sub && host.match_indices('.').any(|(i, _)| same(&host[i + 1..])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policies(v: Value) -> Policies {
        Policies::from(v.as_object().unwrap().clone())
    }

    fn says(p: Value, needle: &str) -> bool {
        problems(&policies(p), "Chrome", false)
            .iter()
            .any(|m| m.contains(needle))
    }

    #[test]
    fn no_policies_block_nothing() {
        assert!(problems(&policies(json!({})), "Chrome", false).is_empty());
    }

    #[test]
    fn a_default_block_stops_unpacked_loads_even_when_allowlisted() {
        let p = json!({
            "ExtensionInstallBlocklist": ["*"],
            "ExtensionInstallAllowlist": [EXTENSION_ID],
        });
        assert!(says(p, "loads no unpacked extension"));
        let settings = json!({"ExtensionSettings": {"*": {"installation_mode": "blocked"}}});
        assert!(says(
            settings,
            "\"installation_mode\": \"blocked\" for \"*\""
        ));
        let lifted = json!({
            "ExtensionInstallBlocklist": ["*"],
            "ExtensionSettings": {"*": {"installation_mode": "allowed"}},
        });
        assert!(problems(&policies(lifted), "Chrome", false).is_empty());
        let forced = json!({
            "ExtensionInstallBlocklist": ["*"],
            "ExtensionDeveloperModeSettings": 1,
            "ExtensionInstallForcelist": [format!("{EXTENSION_ID};https://example.com/u.xml")],
        });
        assert!(problems(&policies(forced), "Chrome", false).is_empty());
        let requests = json!({"CloudExtensionRequestEnabled": true});
        assert!(says(requests, "CloudExtensionRequestEnabled is true"));
        let lifted = json!({
            "CloudExtensionRequestEnabled": true,
            "ExtensionSettings": {"*": {"installation_mode": "allowed"}},
        });
        assert!(problems(&policies(lifted), "Chrome", false).is_empty());
    }

    #[test]
    fn the_blocklist_beats_the_allowlist_and_extension_settings_beat_both() {
        let both = json!({
            "ExtensionInstallBlocklist": [EXTENSION_ID],
            "ExtensionInstallAllowlist": [EXTENSION_ID],
        });
        assert!(says(both, "ExtensionInstallBlocklist contains mgdf"));
        let settings = json!({
            "ExtensionInstallBlocklist": [EXTENSION_ID],
            "ExtensionSettings": {format!("abc,{EXTENSION_ID}"): {"installation_mode": "allowed"}},
        });
        assert!(problems(&policies(settings), "Chrome", false).is_empty());
    }

    #[test]
    fn developer_mode_follows_devtools_only_while_its_own_policy_is_unset() {
        assert!(says(
            json!({"ExtensionDeveloperModeSettings": 1}),
            "Developer mode"
        ));
        assert!(says(
            json!({"DeveloperToolsAvailability": 2}),
            "DeveloperToolsAvailability is 2"
        ));
        let allowed = json!({"DeveloperToolsAvailability": 2, "ExtensionDeveloperModeSettings": 0});
        assert!(problems(&policies(allowed), "Chrome", false).is_empty());
    }

    #[test]
    fn native_messaging_needs_the_allowlist_or_a_machine_host() {
        assert!(says(
            json!({"NativeMessagingBlocklist": ["*"]}),
            "NativeMessagingAllowlist"
        ));
        let allowed = json!({
            "NativeMessagingBlocklist": ["*"],
            "NativeMessagingAllowlist": [HOST_NAME],
        });
        assert!(problems(&policies(allowed), "Chrome", false).is_empty());
        let user = json!({"NativeMessagingUserLevelHosts": 0});
        assert!(says(user.clone(), "--browser chrome --system"));
        assert!(problems(&policies(user), "Chrome", true).is_empty());
    }

    #[test]
    fn types_and_permissions() {
        assert!(says(
            json!({"ExtensionAllowedTypes": ["theme"]}),
            "theme (ExtensionAllowedTypes)"
        ));
        // ExtensionSettings' "*" entry wins over ExtensionAllowedTypes, either way.
        let star_allows = json!({
            "ExtensionAllowedTypes": ["theme"],
            "ExtensionSettings": {"*": {"allowed_types": ["extension"]}},
        });
        assert!(problems(&policies(star_allows), "Chrome", false).is_empty());
        let star_blocks = json!({
            "ExtensionAllowedTypes": ["extension"],
            "ExtensionSettings": {"*": {"allowed_types": ["theme"]}},
        });
        assert!(says(
            star_blocks,
            "theme (allowed_types in ExtensionSettings)"
        ));
        let star =
            json!({"ExtensionSettings": {"*": {"blocked_permissions": ["cookies", "tabs"]}}});
        assert!(says(star, "the cookies permission"));
        // An ID a policy names inherits only installation_mode from "*".
        let named = json!({
            "ExtensionInstallAllowlist": [EXTENSION_ID],
            "ExtensionSettings": {"*": {"blocked_permissions": ["cookies"]}},
        });
        assert!(problems(&policies(named), "Chrome", false).is_empty());
    }

    #[test]
    fn runtime_blocked_hosts_name_the_pattern_unless_allowed() {
        let p = policies(json!({"ExtensionSettings": {"*": {
            "runtime_blocked_hosts": ["*://*.corp.example"],
            "runtime_allowed_hosts": ["*://wiki.corp.example"],
        }}}));
        assert!(
            blocked_host(&p, "ci.corp.example")
                .unwrap()
                .contains("*://*.corp.example")
        );
        assert!(blocked_host(&p, "corp.example").is_some());
        assert!(blocked_host(&p, "wiki.corp.example").is_none());
        assert!(blocked_host(&p, "notcorp.example").is_none());
        let exempt = policies(json!({
            "ExtensionInstallAllowlist": [EXTENSION_ID],
            "ExtensionSettings": {"*": {"runtime_blocked_hosts": ["<all_urls>"]}},
        }));
        assert!(blocked_host(&exempt, "ci.corp.example").is_none());
    }

    #[test]
    fn host_patterns() {
        assert!(host_matches("https://Example.com", "example.com"));
        assert!(host_matches("*://*", "a.b"));
        assert!(host_matches("*://*.example.*", "ci.example.co"));
        assert!(host_matches("*://example.*", "example.org"));
        assert!(!host_matches("*://example.*", "example."));
        assert!(!host_matches("ftp://example.com", "example.com"));
        assert!(!host_matches("*://*.example.com", "badexample.com"));
        assert!(host_matches("*://*.example.com:443/path", "a.example.com"));
    }
}
