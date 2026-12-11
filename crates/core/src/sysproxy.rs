//! The Windows and macOS system proxy for upstream requests, with its bypass list. reqwest's
//! `system-proxy` reads both through hyper-util 0.1.21, which on macOS skips the bypass list
//! ([hyper-util#349](https://github.com/hyperium/hyper-util/pull/349)), "Exclude simple
//! hostnames" and the loopback default; on Windows skips `<local>` and the loopback default
//! ([hyper-util#280](https://github.com/hyperium/hyper-util/pull/280)) and reads a per-protocol
//! `ProxyServer` as one URL; and on both lets the system proxy win over `ALL_PROXY`.
// TODO: replace this module with reqwest's `system-proxy` once the hyper-util that reqwest uses has https://github.com/hyperium/hyper-util/pull/349 (macOS bypass list), https://github.com/hyperium/hyper-util/pull/280 (Windows `<local>` and loopback, keeping 0.1.21's `10.*` wildcards), macOS simple host names and loopback, Windows' per-protocol `ProxyServer` (one upstream issue drafted for these three), and `ALL_PROXY` over the system proxy (another upstream issue drafted); the owner files both.
// With only `http_proxy` set, ssoxy drops the system HTTPS proxy, which hyper-util keeps; that
// changes once its matcher takes over.

/// Bypass entries in the `NO_PROXY` form hyper-util matches, as hyper-util 0.1.21 writes Windows'
/// and #349 writes macOS': `*.example.com` covers the domain and its subdomains, as `example.com`
/// does there, and a partial network gets its missing octets, from macOS's `169.254/16` or
/// Windows' `10.*` and `192.168.*.*`. Measured on macOS 26.7 with `CFNetworkCopyProxiesForURL`,
/// macOS itself bypasses only the host for a plain `example.com`, and nothing for an entry with a
/// port, which stays as it is here and so matches nothing either.
// shortcut: other Windows wildcards (`ms*`, `*int*`) match nothing; match them ourselves if users ask.
#[cfg(any(target_os = "macos", windows, test))]
fn no_proxy<'a>(entries: impl IntoIterator<Item = &'a str>) -> String {
    let entry = |e: &str| {
        let e = e.trim().to_ascii_lowercase();
        let e = e.strip_prefix("*.").unwrap_or(&e).to_owned();
        let parts: Vec<_> = e.split('.').collect();
        let (mut net, bits) = match e.split_once('/') {
            Some((net, bits)) => (net.split('.').collect::<Vec<_>>(), bits.to_owned()),
            // Windows' `10.*` and `192.168.*.*`: wildcards for the last octets only.
            None => match parts.iter().position(|o| *o == "*") {
                Some(n) if (1..4).contains(&n) && parts[n..].iter().all(|o| *o == "*") => {
                    (parts[..n].to_vec(), (n * 8).to_string())
                }
                _ => return e.clone(),
            },
        };
        if net.len() > 4 || !net.iter().all(|o| o.parse::<u8>().is_ok()) {
            return e.clone();
        }
        net.resize(4, "0");
        format!("{}/{bits}", net.join("."))
    };
    let entries: Vec<_> = entries
        .into_iter()
        .map(entry)
        .filter(|e| !e.is_empty())
        .collect();
    entries.join(",")
}

/// Whether `host` (as `Url::host_str` gives it) skips the system proxy whatever the bypass list
/// says: loopback, and a simple host name (no dot) when `simple` (macOS's "Exclude simple
/// hostnames", Windows' `<local>`) is on.
#[cfg(any(target_os = "macos", windows, test))]
fn direct(host: &str, simple: bool) -> bool {
    match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => {
            host == "localhost" || host.ends_with(".localhost") || (simple && !host.contains('.'))
        }
    }
}

/// Whether a proxy is set: one of the variables, or the system's.
pub(crate) fn in_use() -> bool {
    let vars = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    if vars
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()))
    {
        return true;
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        system().is_some()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

/// The system proxy for HTTP and HTTPS, as one proxy for `ClientBuilder::proxy`, or `None` when
/// none is on or an `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` variable is set: those win, as
/// reqwest reads them when it is given no proxy. Hosts [`direct`] names and those on the bypass
/// list go direct, a `NO_PROXY` variable replacing that list as hyper-util does. Automatic proxy
/// configuration (a PAC file or WPAD) is not read.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn system() -> Option<reqwest::Proxy> {
    let vars = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    if vars
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()))
    {
        return None;
    }
    let Settings {
        http,
        https,
        bypass,
        simple,
    } = settings()?;
    if http.is_none() && https.is_none() {
        return None;
    }
    let env_no = ["NO_PROXY", "no_proxy"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|x| !x.trim().is_empty()));
    let no = env_no.unwrap_or_else(|| no_proxy(bypass.iter().map(String::as_str)));
    // Matches nothing but the bypass list: `intercept` is `None` for a host on it.
    let listed = hyper_util::client::proxy::matcher::Matcher::builder()
        .all("http://bypass.invalid".to_owned())
        .no(no)
        .build();
    Some(reqwest::Proxy::custom(move |url| {
        if direct(url.host_str()?, simple) {
            return None;
        }
        listed.intercept(&url.as_str().parse().ok()?)?;
        match url.scheme() {
            "http" => http.clone(),
            "https" => https.clone(),
            _ => None,
        }
    }))
}

/// The system proxy settings: proxy URLs for HTTP and HTTPS, the bypass entries, and whether
/// simple host names go direct.
#[cfg(any(target_os = "macos", windows))]
struct Settings {
    http: Option<String>,
    https: Option<String>,
    bypass: Vec<String>,
    simple: bool,
}

/// System Settings > Network's proxies, read as reqwest's `system-proxy` reads them.
#[cfg(target_os = "macos")]
fn settings() -> Option<Settings> {
    use system_configuration::core_foundation::array::CFArray;
    use system_configuration::core_foundation::base::{CFType, TCFType};
    use system_configuration::core_foundation::number::CFNumber;
    use system_configuration::core_foundation::string::{CFString, CFStringRef};
    use system_configuration::dynamic_store::SCDynamicStoreBuilder;
    use system_configuration::sys::schema_definitions::{
        kSCPropNetProxiesExceptionsList, kSCPropNetProxiesExcludeSimpleHostnames,
        kSCPropNetProxiesHTTPEnable, kSCPropNetProxiesHTTPPort, kSCPropNetProxiesHTTPProxy,
        kSCPropNetProxiesHTTPSEnable, kSCPropNetProxiesHTTPSPort, kSCPropNetProxiesHTTPSProxy,
    };

    let settings = SCDynamicStoreBuilder::new("ssoxy").build()?.get_proxies()?;
    // SAFETY: constant CFStrings that SystemConfiguration exports.
    let (http_keys, https_keys, exceptions_key, simple_key) = unsafe {
        (
            (
                kSCPropNetProxiesHTTPEnable,
                kSCPropNetProxiesHTTPProxy,
                kSCPropNetProxiesHTTPPort,
            ),
            (
                kSCPropNetProxiesHTTPSEnable,
                kSCPropNetProxiesHTTPSProxy,
                kSCPropNetProxiesHTTPSPort,
            ),
            kSCPropNetProxiesExceptionsList,
            kSCPropNetProxiesExcludeSimpleHostnames,
        )
    };
    let int = |key: CFStringRef| settings.find(key)?.downcast::<CFNumber>()?.to_i32();
    let text = |key: CFStringRef| Some(settings.find(key)?.downcast::<CFString>()?.to_string());
    let proxy = |(on, host, port): (CFStringRef, CFStringRef, CFStringRef)| {
        (int(on)? == 1).then_some(())?;
        let host = text(host)?;
        Some(int(port).map_or_else(
            || format!("http://{host}"),
            |p| format!("http://{host}:{p}"),
        ))
    };
    let bypass = settings
        .find(exceptions_key)
        .and_then(|v| v.downcast::<CFArray>())
        .map(|list| {
            list.iter()
                // SAFETY: the items of a CFArray are CF objects.
                .filter_map(|e| unsafe { CFType::wrap_under_get_rule(*e) }.downcast::<CFString>())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    Some(Settings {
        http: proxy(http_keys),
        https: proxy(https_keys),
        bypass,
        simple: int(simple_key) == Some(1),
    })
}

/// The proxy in Settings > Network & internet > Proxy > Manual proxy setup: `ProxyEnable`,
/// `ProxyServer` and `ProxyOverride` in HKCU's Internet Settings, as WinINet reads them
/// (https://learn.microsoft.com/en-us/windows/win32/wininet/enabling-internet-functionality).
#[cfg(windows)]
fn settings() -> Option<Settings> {
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if key.get_u32("ProxyEnable").ok()? == 0 {
        return None;
    }
    let (http, https) = proxy_server(&key.get_string("ProxyServer").ok()?);
    let list = key.get_string("ProxyOverride").unwrap_or_default();
    let (local, bypass): (Vec<_>, Vec<_>) = list
        .split(';')
        .map(|e| e.trim().to_owned())
        .partition(|e| e.eq_ignore_ascii_case("<local>"));
    Some(Settings {
        http,
        https,
        bypass,
        simple: !local.is_empty(),
    })
}

/// The HTTP and HTTPS proxy URLs in Windows' `ProxyServer`: one `host:port` for every protocol, or
/// entries such as `http=host:80;https=host:443`, where a name on its own serves the protocols
/// without one. WinINet speaks plain HTTP to each (a "CERN proxy"), whatever scheme it is written
/// with; a `socks=` entry is ignored, as reqwest here has no SOCKS support.
#[cfg(any(windows, test))]
fn proxy_server(value: &str) -> (Option<String>, Option<String>) {
    let (mut http, mut https, mut all) = (None, None, None);
    for entry in value.split([';', ' ']).filter(|e| !e.is_empty()) {
        match entry.split_once('=') {
            Some((p, server)) if p.eq_ignore_ascii_case("http") => http = Some(server),
            Some((p, server)) if p.eq_ignore_ascii_case("https") => https = Some(server),
            Some(_) => {}
            None => all = all.or(Some(entry)),
        }
    }
    let url = |s: &str| {
        let host = s.split_once("://").map_or(s, |(_, host)| host);
        format!("http://{host}")
    };
    (http.or(all).map(url), https.or(all).map(url))
}

#[cfg(test)]
mod tests {
    use super::{direct, no_proxy, proxy_server};

    #[test]
    fn sends_loopback_and_simple_names_direct() {
        for host in [
            "localhost",
            "app.localhost",
            "127.0.0.1",
            "127.8.9.10",
            "[::1]",
            "[::ffff:127.0.0.1]",
        ] {
            assert!(direct(host, false), "{host}");
        }
        for host in ["example.com", "10.0.0.1", "[::2]", "intranet"] {
            assert!(!direct(host, false), "{host}");
        }
        assert!(direct("intranet", true));
        assert!(
            !direct("10.0.0.1", true),
            "an IP address is not a simple name"
        );
    }

    #[test]
    fn turns_macos_bypass_entries_into_no_proxy() {
        let macos = [
            "*.local",
            "169.254/16",
            " *.Corp.Example ",
            "intranet",
            "10.0.0.0/8",
            "intranet.example:8080",
            "",
        ];
        assert_eq!(
            no_proxy(macos),
            "local,169.254.0.0/16,corp.example,intranet,10.0.0.0/8,intranet.example:8080"
        );
    }

    #[test]
    fn turns_windows_bypass_entries_into_no_proxy() {
        let windows = "*.corp.example;10.*;192.168.*.*;172.16.5.*;10.*.1.*;ms*;*";
        assert_eq!(
            no_proxy(windows.split(';')),
            "corp.example,10.0.0.0/8,192.168.0.0/16,172.16.5.0/24,10.*.1.*,ms*,*"
        );
    }

    #[test]
    fn reads_windows_proxy_server() {
        let both = |http: &str, https: &str| (Some(http.to_owned()), Some(https.to_owned()));
        assert_eq!(
            proxy_server("proxy:8080"),
            both("http://proxy:8080", "http://proxy:8080")
        );
        assert_eq!(
            proxy_server("http=web:80;https=https://secure:443;ftp=ftp:21"),
            both("http://web:80", "http://secure:443")
        );
        assert_eq!(
            proxy_server("https=secure:443 fallback:3128"),
            both("http://fallback:3128", "http://secure:443")
        );
        assert_eq!(proxy_server("socks=socks:1080"), (None, None));
    }
}
