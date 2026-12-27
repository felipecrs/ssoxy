//! What a browser's enterprise policies block for the ssoxy extension, and the change that would
//! allow it, following Chromium's own rules, which Edge and Brave share. The policies are defined in
//! <https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/>.
use crate::HOST_NAME;
use serde_json::{Map, Value};
use ssoxy_core::policy::Policies;

/// Where the full story and the snippets for IT are.
pub(crate) const DOC: &str = "https://ssoxy.felipecrs.com/guides/company-machines/";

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

/// The `ExtensionSettings` entries that apply: the one naming `id` (keys can list several IDs,
/// comma-separated) and the default, `*`.
fn settings(p: &Policies, id: &str) -> (Entry, Entry) {
    let all = p.dict("ExtensionSettings").unwrap_or_default();
    let ours = all
        .iter()
        .find(|(k, _)| k.split(',').any(|k| k.trim() == id))
        .and_then(|(_, v)| v.as_object().cloned());
    (ours, all.get("*").and_then(Value::as_object).cloned())
}

fn installation_mode(entry: Option<&Map<String, Value>>) -> Option<&str> {
    entry?.get("installation_mode")?.as_str()
}

/// The `ExtensionSettings` entry for the copies from a store, by the update URL `url` that store
/// gives them: its key, `update_url:<url>`, and the entry. Chromium drops one that tries to install
/// extensions, which only an ID's entry may.
fn by_update_url(p: &Policies, url: Option<&str>) -> Option<(String, Map<String, Value>)> {
    let key = format!("update_url:{}", url?);
    let entry = p.dict("ExtensionSettings")?.get(&key)?.as_object()?.clone();
    matches!(
        installation_mode(Some(&entry)),
        None | Some("allowed" | "blocked" | "removed")
    )
    .then_some((key, entry))
}

/// Why extensions without a setting of their own are blocked, if they are, and whether that is
/// `CloudExtensionRequestEnabled`, which has users request each extension and IT approve it where
/// ssoxy can't see. A copy from a store first takes its store's update URL entry, `by_url`, then
/// the `*` entry, which overrides the legacy blocklist's `*` and `CloudExtensionRequestEnabled`
/// ([`GetConfiguredInstallationMode` and `Refresh`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/extension_management.cc)).
fn default_block(
    p: &Policies,
    by_url: Option<&(String, Map<String, Value>)>,
    star: Option<&Map<String, Value>>,
) -> Option<(String, bool)> {
    let set = |scope: &str, m: &str| {
        format!("ExtensionSettings sets \"installation_mode\": \"{m}\" for \"{scope}\"")
    };
    if let Some((key, entry)) = by_url {
        match installation_mode(Some(entry)) {
            Some(m @ ("blocked" | "removed")) => return Some((set(key, m), false)),
            Some(_) => return None,
            None => {}
        }
    }
    match installation_mode(star) {
        Some(m @ ("blocked" | "removed")) => Some((set("*", m), false)),
        Some(_) => None,
        None if p.list("ExtensionInstallBlocklist").contains(&"*") => {
            Some(("ExtensionInstallBlocklist contains \"*\"".to_owned(), false))
        }
        None => (p.bool("CloudExtensionRequestEnabled") == Some(true))
            .then(|| ("CloudExtensionRequestEnabled is true".to_owned(), true)),
    }
}

/// The ID's own installation mode, `None` when no policy names it. Chromium applies the allowlist,
/// then the blocklist, then the forcelist, then `ExtensionSettings`.
fn own_mode(p: &Policies, ours: Option<&Map<String, Value>>, id: &str) -> Option<Mode> {
    let mut mode = None;
    if p.list("ExtensionInstallAllowlist").contains(&id) {
        mode = Some(Mode::Allowed);
    }
    if p.list("ExtensionInstallBlocklist").contains(&id) {
        mode = Some(Mode::Blocked(format!(
            "ExtensionInstallBlocklist contains {id}"
        )));
    }
    let forced = p.list("ExtensionInstallForcelist");
    if forced.iter().any(|e| e.split(';').next() == Some(id)) {
        mode = Some(Mode::Forced);
    }
    match installation_mode(ours) {
        Some(m @ ("blocked" | "removed")) => Some(Mode::Blocked(format!(
            "ExtensionSettings sets \"installation_mode\": \"{m}\" for {id}"
        ))),
        Some("force_installed" | "normal_installed") => Some(Mode::Forced),
        Some(_) => Some(Mode::Allowed),
        None => mode,
    }
}

/// Whether any policy names the ID. If one does, the ID inherits only `installation_mode` from
/// `ExtensionSettings`' `*` entry, not its hosts or permissions (the policy's description).
fn named(p: &Policies, ours: Option<&Map<String, Value>>, id: &str) -> bool {
    ours.is_some() || own_mode(p, None, id).is_some()
}

/// The strings in the list `name` of an `ExtensionSettings` entry.
fn strings<'a>(entry: Option<&'a Map<String, Value>>, name: &str) -> Vec<&'a str> {
    entry
        .and_then(|e| e.get(name)?.as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The permissions an `ExtensionSettings` entry blocks: its `blocked_permissions` but for its own
/// `allowed_permissions` ([`IndividualSettings::Parse`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management_internal.cc#L160-L181)).
fn blocked_permissions(entry: Option<&Map<String, Value>>) -> Vec<&str> {
    let allowed = strings(entry, "allowed_permissions");
    strings(entry, "blocked_permissions")
        .into_iter()
        .filter(|p| !allowed.contains(p))
        .collect()
}

/// What `browser`'s policies say about the extension `id`, one sentence each, naming the policy and
/// the change that would allow it.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Problems {
    /// What they block.
    pub(crate) sure: Vec<String>,
    /// What they block unless IT allowed it where ssoxy can't see.
    pub(crate) maybe: Vec<String>,
}

/// What `browser`'s policies block for the extension `id`. `store` is the extension's page in the
/// store the browser has it from and the update URL that store gives it, `None` when it is loaded
/// unpacked. `entry` says whether `setup` has the browser add it from there through an entry: one
/// it just wrote, or with `--system` the one each user's `setup` writes. `system_host` says whether a machine-wide host is registered, and `cloud` whether the
/// browser also takes policies from its vendor's cloud, which ssoxy can't read.
pub(crate) fn problems(
    p: &Policies,
    browser: &str,
    system_host: bool,
    cloud: bool,
    id: &str,
    store: Option<(&str, &str)>,
    entry: bool,
) -> Problems {
    let mut out = Problems::default();
    let (ours, star) = settings(p, id);
    let mode = own_mode(p, ours.as_ref(), id);
    if let Some(Mode::Blocked(why)) = &mode {
        out.sure.push(format!(
            "{browser}'s policy blocks the ssoxy extension ({why}). IT can allow it by putting \
             {id} on ExtensionInstallAllowlist and off ExtensionInstallBlocklist, or setting its \
             \"installation_mode\" to \"allowed\" in ExtensionSettings."
        ));
    }
    let forced = mode == Some(Mode::Forced);
    let by_url = by_update_url(p, store.map(|(_, url)| url));
    // A policy that names the extension gives it settings of its own, which start with `*`'s
    // installation mode, and Chromium reads those before the update URL's entry
    // ([`AccessById`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L1104-L1112), [`GetConfiguredInstallationMode`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L224-L239)).
    let named = named(p, ours.as_ref(), id);
    let url_mode = by_url.as_ref().filter(|_| !named);
    let blocked_by_default = default_block(p, url_mode, star.as_ref()).filter(|_| !forced);
    let hides = named
        && by_url
            .as_ref()
            .is_some_and(|(_, e)| installation_mode(Some(e)) == Some("allowed"));
    let hidden = if hides {
        format!(
            " The entry for {id} takes \"*\"'s installation_mode, so the store's update URL entry \
             doesn't apply to it."
        )
    } else {
        String::new()
    };
    match (blocked_by_default, store) {
        // Chromium refuses every unpacked load when extensions are blocked by default, allowlisted
        // or not: it cannot know the ID before loading ([`IsLoadingUnpackedAllowed`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/extensions/browser/unpacked_installer.cc#L346-L356)).
        // CloudExtensionRequestEnabled alone blocks them by default too ([`Refresh`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L747-L750)).
        (Some((why, _)), None) => out.sure.push(format!(
            "{browser}'s policy blocks extensions by default ({why}), and then {browser} loads no \
             unpacked extension, even one on ExtensionInstallAllowlist. Only a packed copy that IT \
             force-installs would load; see {DOC}."
        )),
        (Some((why, true)), Some(_)) if mode.is_none() => out.maybe.push(format!(
            "{browser}'s policy has users request each extension ({why}), so the ssoxy extension \
             works only once IT approves the request, which ssoxy can't check. IT can also put \
             {id} on ExtensionInstallAllowlist."
        )),
        (Some((why, false)), Some(_)) if mode.is_none() => {
            let allow = format!(
                "IT can allow the ssoxy extension by putting {id} on ExtensionInstallAllowlist, or \
                 setting its \"installation_mode\" to \"allowed\" in ExtensionSettings."
            );
            if cloud {
                out.maybe.push(format!(
                    "{browser}'s policy blocks extensions by default ({why}), unless cloud \
                     policies, which ssoxy can't read, allow the ssoxy extension.{hidden} {allow}"
                ));
            } else {
                out.sure.push(format!(
                    "{browser}'s policy blocks extensions by default ({why}).{hidden} {allow}"
                ));
            }
        }
        _ => {}
    }
    // The browser reads no registry key or External Extensions folder under this policy
    // (`ExternalProviderImpl::CreateExternalProviders` in
    // https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/external_provider_impl.cc).
    if let Some((page, _)) = store
        && entry
        && !forced
        && p.bool("BlockExternalExtensions") == Some(true)
    {
        out.sure.push(format!(
            "{browser}'s policy keeps other programs from adding extensions \
             (BlockExternalExtensions), so ssoxy can't have {browser} add its extension. Add it \
             from {page} instead."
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
        out.sure.push(format!(
            "{browser}'s policy allows only these kinds of extension: {} ({from}). IT can add \
             \"extension\".",
            types.join(", ")
        ));
    }
    // The entries whose blocked_permissions apply, by key: the extension's own and its store's
    // update URL's, which add up, or else `*`'s, `None`, which an entry of its own replaces
    // ([`GetBlockedAPIPermissions`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L587-L613)).
    let lists: Vec<(Option<String>, Vec<&str>)> = if named || by_url.is_some() {
        let url = by_url
            .iter()
            .map(|(key, e)| (Some(format!("\"{key}\"")), blocked_permissions(Some(e))));
        std::iter::once((Some(id.to_owned()), blocked_permissions(ours.as_ref())))
            .chain(url)
            .collect()
    } else {
        vec![(None, blocked_permissions(star.as_ref()))]
    };
    let blocked: Vec<_> = permissions()
        .into_iter()
        .filter(|perm| lists.iter().any(|(_, l)| l.contains(&perm.as_str())))
        .collect();
    if !blocked.is_empty() {
        let fixes: Vec<_> = lists
            .iter()
            .filter_map(|(key, list)| {
                let held: Vec<_> = blocked
                    .iter()
                    .map(String::as_str)
                    .filter(|b| list.contains(b))
                    .collect();
                if held.is_empty() {
                    return None;
                }
                Some(match key {
                    Some(key) => format!("take {} off the entry for {key}", held.join(" and ")),
                    None => format!(
                        "give {id} an entry of its own without them, with \"installation_mode\": \
                         \"allowed\", since it would otherwise take \"*\"'s"
                    ),
                })
            })
            .collect();
        out.sure.push(format!(
            "{browser}'s policy blocks the {} permission the ssoxy extension needs \
             (blocked_permissions in ExtensionSettings). IT can {}.",
            blocked.join(" and "),
            fixes.join(", and ")
        ));
    }
    if !forced
        && store.is_none()
        && let Some(why) = developer_mode_off(p)
    {
        out.sure.push(format!(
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
        out.sure.push(format!(
            "{browser}'s policy blocks native messaging hosts (NativeMessagingBlocklist contains \
             {which}), which the extension talks to ssoxy through. IT can add {HOST_NAME} to \
             NativeMessagingAllowlist."
        ));
    }
    if p.bool("NativeMessagingUserLevelHosts") == Some(false) && !system_host {
        out.sure.push(format!(
            "{browser}'s policy allows only native messaging hosts registered for the whole \
             machine (NativeMessagingUserLevelHosts is false), and ssoxy's is registered for this \
             user. An administrator can register it machine-wide with `ssoxy setup \
             --browser {} --system`.",
            // As `--browser` takes it: "Brave Origin" is brave-origin.
            browser.to_lowercase().replace(' ', "-")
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

/// The policy that keeps the extension from `host`'s cookies, if one does, and the change that
/// would let it through: `runtime_blocked_hosts` without a `runtime_allowed_hosts` exception, in
/// the extension's own `ExtensionSettings` entry if a policy names it, or else in `*`'s.
pub(crate) fn blocked_host(p: &Policies, host: &str, id: &str) -> Option<String> {
    let (ours, star) = settings(p, id);
    let named = named(p, ours.as_ref(), id);
    let entry = if named { ours.as_ref() } else { star.as_ref() };
    let matches = |name| {
        strings(entry, name)
            .into_iter()
            .find(|pattern| host_matches(pattern, host))
    };
    let pattern = matches("runtime_blocked_hosts")?;
    if matches("runtime_allowed_hosts").is_some() {
        return None;
    }
    // An entry of its own would take `*`'s installation_mode, and IT may force-install the
    // extension in the one it has, so suggest a new one only in place of `*`'s.
    let (scope, fix) = if named {
        (
            id,
            format!("adding {host} to runtime_allowed_hosts in the entry for {id}"),
        )
    } else {
        (
            "\"*\"",
            format!(
                "giving {id} an ExtensionSettings entry of its own, with \"installation_mode\": \
                 \"allowed\" since it would otherwise take \"*\"'s"
            ),
        )
    };
    Some(format!(
        "runtime_blocked_hosts in ExtensionSettings has {pattern} for {scope}, which keeps \
         extensions away from {host}'s cookies. IT can exempt the ssoxy extension by {fix}"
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
    use crate::EXTENSION_ID;
    use serde_json::json;

    fn unpacked(p: &Policies, system_host: bool) -> Vec<String> {
        problems(p, "Chrome", system_host, false, EXTENSION_ID, None, false).sure
    }

    fn blocked_host_of(p: &Policies, host: &str) -> Option<String> {
        blocked_host(p, host, EXTENSION_ID)
    }

    fn policies(v: Value) -> Policies {
        Policies::from(v.as_object().unwrap().clone())
    }

    fn says(p: Value, needle: &str) -> bool {
        unpacked(&policies(p), false)
            .iter()
            .any(|m| m.contains(needle))
    }

    #[test]
    fn no_policies_block_nothing() {
        assert!(unpacked(&policies(json!({})), false).is_empty());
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
        assert!(unpacked(&policies(lifted), false).is_empty());
        let forced = json!({
            "ExtensionInstallBlocklist": ["*"],
            "ExtensionDeveloperModeSettings": 1,
            "ExtensionInstallForcelist": [format!("{EXTENSION_ID};https://example.com/u.xml")],
        });
        assert!(unpacked(&policies(forced), false).is_empty());
        let requests = json!({"CloudExtensionRequestEnabled": true});
        assert!(says(requests, "CloudExtensionRequestEnabled is true"));
        let lifted = json!({
            "CloudExtensionRequestEnabled": true,
            "ExtensionSettings": {"*": {"installation_mode": "allowed"}},
        });
        assert!(unpacked(&policies(lifted), false).is_empty());
    }

    const STORE: Option<(&str, &str)> =
        Some(("https://store.example/x", "https://store.example/crx"));

    /// The problems with the store copy `storeid`, on a machine without cloud policies.
    fn store(p: &Policies, entry: bool) -> Problems {
        problems(p, "Chrome", false, false, "storeid", STORE, entry)
    }

    #[test]
    fn from_the_store_the_allowlist_gets_past_a_default_block() {
        let sure = |p: Value| store(&policies(p), true).sure;
        let blocked = sure(json!({"ExtensionInstallBlocklist": ["*"]}));
        assert!(
            blocked[0].contains("putting storeid on ExtensionInstallAllowlist"),
            "{blocked:?}"
        );
        let allowed = json!({
            "ExtensionInstallBlocklist": ["*"],
            "ExtensionInstallAllowlist": ["storeid"],
        });
        assert!(sure(allowed).is_empty());
        assert!(sure(json!({"ExtensionDeveloperModeSettings": 1})).is_empty());
        let external = sure(json!({"BlockExternalExtensions": true}));
        assert!(
            external[0].contains("Add it from https://store.example/x instead"),
            "{external:?}"
        );
        // A policy naming the unpacked ID says nothing about the store's.
        assert!(sure(json!({"ExtensionInstallBlocklist": [EXTENSION_ID]})).is_empty());
        assert!(unpacked(&policies(json!({"BlockExternalExtensions": true})), false).is_empty());
        // Without an entry, as when the store copy is already there, the policy doesn't matter.
        let external = policies(json!({"BlockExternalExtensions": true}));
        assert_eq!(store(&external, false), Problems::default());
    }

    #[test]
    fn the_store_s_update_url_entry_comes_between_the_id_s_and_the_default() {
        let store = |p: Value| store(&policies(p), true);
        let allowed = json!({"ExtensionSettings": {
            "*": {"installation_mode": "blocked"},
            "update_url:https://store.example/crx": {"installation_mode": "allowed"},
        }});
        assert_eq!(store(allowed.clone()), Problems::default());
        // An unpacked copy has no update URL, so the entry doesn't reach it.
        assert!(unpacked(&policies(allowed), false)[0].contains("loads no unpacked extension"));
        let blocked = store(json!({"ExtensionSettings": {
            "update_url:https://store.example/crx": {"installation_mode": "blocked"},
        }}));
        assert!(
            blocked.sure[0].contains("\"blocked\" for \"update_url:https://store.example/crx\""),
            "{blocked:?}"
        );
        // The ID's own setting wins over the update URL's.
        let own = json!({
            "ExtensionInstallAllowlist": ["storeid"],
            "ExtensionSettings": {
                "update_url:https://store.example/crx": {"installation_mode": "blocked"},
            },
        });
        assert_eq!(store(own), Problems::default());
        // An update URL entry may not install extensions, so Chromium ignores it.
        let forced = json!({"ExtensionSettings": {
            "*": {"installation_mode": "blocked"},
            "update_url:https://store.example/crx": {"installation_mode": "force_installed"},
        }});
        assert!(store(forced).sure[0].contains("for \"*\""));
    }

    #[test]
    fn requested_extensions_may_be_approved_where_ssoxy_can_t_see() {
        let p = policies(json!({"CloudExtensionRequestEnabled": true}));
        let found = store(&p, false);
        assert!(found.sure.is_empty(), "{found:?}");
        assert!(
            found.maybe[0].contains("once IT approves the request"),
            "{found:?}"
        );
        // Unpacked, the request policy blocks it like any default block.
        assert!(!unpacked(&p, false).is_empty());
    }

    #[test]
    fn cloud_policies_may_allow_a_store_copy_past_a_default_block() {
        let p = policies(json!({"ExtensionInstallBlocklist": ["*"]}));
        let found = problems(&p, "Chrome", false, true, "storeid", STORE, false);
        assert!(found.sure.is_empty(), "{found:?}");
        assert!(
            found.maybe[0].contains("unless cloud policies"),
            "{found:?}"
        );
        // Nothing lets an unpacked copy past it.
        let unpacked = problems(&p, "Chrome", false, true, EXTENSION_ID, None, false);
        assert!(!unpacked.sure.is_empty(), "{unpacked:?}");
    }

    #[test]
    fn blocked_permissions_of_the_store_s_update_url_entry_replace_the_default_s() {
        let star_only = json!({"ExtensionSettings": {
            "*": {"installation_mode": "blocked", "blocked_permissions": ["nativeMessaging"]},
            "update_url:https://store.example/crx": {"installation_mode": "allowed"},
        }});
        assert_eq!(
            store(&policies(star_only.clone()), false),
            Problems::default()
        );
        // Unpacked, "*" applies: its default block and its permissions.
        let unpacked = unpacked(&policies(star_only), false);
        assert!(
            unpacked.iter().any(|m| m.contains("nativeMessaging")),
            "{unpacked:?}"
        );
        let by_url = json!({"ExtensionSettings": {
            "update_url:https://store.example/crx": {"blocked_permissions": ["nativeMessaging"]},
        }});
        let found = store(&policies(by_url), false);
        assert!(
            found.sure[0].contains(
                "IT can take nativeMessaging off the entry for \"update_url:https://store.example/crx\"."
            ),
            "{found:?}"
        );
        // The extension's own entry adds to the update URL's.
        let both = json!({"ExtensionSettings": {
            "storeid": {"blocked_permissions": ["cookies"]},
            "update_url:https://store.example/crx": {"blocked_permissions": ["nativeMessaging"]},
        }});
        let found = store(&policies(both), false);
        assert!(
            found.sure[0].contains("the cookies and nativeMessaging permission"),
            "{found:?}"
        );
        assert!(
            found.sure[0].contains(
                "IT can take cookies off the entry for storeid, and take nativeMessaging off the \
                 entry for \"update_url:https://store.example/crx\"."
            ),
            "{found:?}"
        );
        // From "*", an entry of its own must keep it allowed.
        let star = json!({"ExtensionSettings": {"*": {"blocked_permissions": ["cookies"]}}});
        let found = store(&policies(star), false);
        assert!(
            found.sure[0].contains("with \"installation_mode\": \"allowed\""),
            "{found:?}"
        );
    }

    #[test]
    fn an_entry_of_the_extension_s_own_hides_the_update_url_s_installation_mode() {
        // It takes "*"'s blocked mode, so the update URL's allow doesn't reach it.
        let blocked = json!({"ExtensionSettings": {
            "*": {"installation_mode": "blocked"},
            "update_url:https://store.example/crx": {"installation_mode": "allowed"},
            "storeid": {"runtime_allowed_hosts": ["*://*.example.com"]},
        }});
        let found = store(&policies(blocked), false);
        assert!(
            found.sure[0].contains("so the store's update URL entry doesn't apply to it"),
            "{found:?}"
        );
        // And "*"'s allowed mode, so the update URL's block doesn't either.
        let allowed = json!({"ExtensionSettings": {
            "*": {"installation_mode": "allowed"},
            "update_url:https://store.example/crx": {"installation_mode": "blocked"},
            "storeid": {"toolbar_pin": "force_pinned"},
        }});
        assert_eq!(store(&policies(allowed), false), Problems::default());
        // On the allowlist, the extension is named too.
        let listed = json!({
            "ExtensionInstallAllowlist": ["storeid"],
            "ExtensionSettings": {
                "*": {"installation_mode": "blocked"},
                "update_url:https://store.example/crx": {"installation_mode": "blocked"},
            },
        });
        assert_eq!(store(&policies(listed), false), Problems::default());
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
        assert!(unpacked(&policies(settings), false).is_empty());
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
        assert!(unpacked(&policies(allowed), false).is_empty());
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
        assert!(unpacked(&policies(allowed), false).is_empty());
        let user = json!({"NativeMessagingUserLevelHosts": 0});
        assert!(says(user.clone(), "--browser chrome --system"));
        // The flag takes a browser's id, which for this one is not its name lowercased.
        let origin = problems(
            &policies(user.clone()),
            "Brave Origin",
            false,
            false,
            EXTENSION_ID,
            None,
            false,
        );
        let fix = "--browser brave-origin --system";
        assert!(origin.sure.iter().any(|m| m.contains(fix)), "{origin:?}");
        assert!(unpacked(&policies(user), true).is_empty());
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
        assert!(unpacked(&policies(star_allows), false).is_empty());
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
        assert!(unpacked(&policies(named), false).is_empty());
    }

    #[test]
    fn runtime_blocked_hosts_name_the_pattern_unless_allowed() {
        let p = policies(json!({"ExtensionSettings": {"*": {
            "runtime_blocked_hosts": ["*://*.corp.example"],
            "runtime_allowed_hosts": ["*://wiki.corp.example"],
        }}}));
        assert!(
            blocked_host_of(&p, "ci.corp.example")
                .unwrap()
                .contains("*://*.corp.example")
        );
        assert!(blocked_host_of(&p, "corp.example").is_some());
        assert!(blocked_host_of(&p, "wiki.corp.example").is_none());
        assert!(blocked_host_of(&p, "notcorp.example").is_none());
        let exempt = policies(json!({
            "ExtensionInstallAllowlist": [EXTENSION_ID],
            "ExtensionSettings": {"*": {"runtime_blocked_hosts": ["<all_urls>"]}},
        }));
        assert!(blocked_host_of(&exempt, "ci.corp.example").is_none());
    }

    #[test]
    fn runtime_blocked_hosts_fixes_keep_the_extension_s_own_entry() {
        let star = policies(json!({"ExtensionSettings": {"*": {
            "runtime_blocked_hosts": ["*://*.corp.example"],
        }}}));
        assert_eq!(
            blocked_host_of(&star, "ci.corp.example").unwrap(),
            format!(
                "runtime_blocked_hosts in ExtensionSettings has *://*.corp.example for \"*\", which \
                 keeps extensions away from ci.corp.example's cookies. IT can exempt the ssoxy \
                 extension by giving {EXTENSION_ID} an ExtensionSettings entry of its own, with \
                 \"installation_mode\": \"allowed\" since it would otherwise take \"*\"'s"
            )
        );
        // Its own entry may force-install it, so the fix stays in that entry.
        let forced = policies(json!({"ExtensionSettings": {EXTENSION_ID: {
            "installation_mode": "force_installed",
            "update_url": "https://clients2.google.com/service/update2/crx",
            "runtime_blocked_hosts": ["*://*.corp.example"],
        }}}));
        let why = blocked_host_of(&forced, "ci.corp.example").unwrap();
        assert!(
            why.ends_with(&format!(
                "for {EXTENSION_ID}, which keeps extensions away from ci.corp.example's cookies. \
                 IT can exempt the ssoxy extension by adding ci.corp.example to \
                 runtime_allowed_hosts in the entry for {EXTENSION_ID}"
            )),
            "{why}"
        );
        assert!(!why.contains("installation_mode"), "{why}");
    }

    #[test]
    fn an_entry_s_allowed_permissions_lift_its_own_blocked_permissions() {
        let own = json!({"ExtensionSettings": {"storeid": {
            "blocked_permissions": ["cookies", "nativeMessaging"],
            "allowed_permissions": ["cookies", "nativeMessaging"],
        }}});
        assert_eq!(store(&policies(own), false), Problems::default());
        // Only within one entry: the update URL's still blocks what it lists.
        let across = json!({"ExtensionSettings": {
            "storeid": {"allowed_permissions": ["nativeMessaging"]},
            "update_url:https://store.example/crx": {"blocked_permissions": ["nativeMessaging"]},
        }});
        let found = store(&policies(across), false);
        assert!(
            found.sure[0].contains(
                "IT can take nativeMessaging off the entry for \"update_url:https://store.example/crx\"."
            ),
            "{found:?}"
        );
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
