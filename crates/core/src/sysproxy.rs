//! The macOS system proxy for upstream requests, with its bypass list. reqwest's `system-proxy`
//! reads macOS's proxy through hyper-util, which skips the bypass list and so would send internal
//! hosts to the proxy ([hyper-util#349](https://github.com/hyperium/hyper-util/pull/349)). Windows
//! uses reqwest's (see Cargo.toml).
// TODO: remove once https://github.com/hyperium/hyper-util/pull/349 is merged and released in the hyper-util that reqwest uses.

/// macOS's bypass entries ("Bypass proxy settings for these hosts & domains") in the `NO_PROXY`
/// form hyper-util matches, as hyper-util#349 does: `*.example.com` covers the domain and its
/// subdomains, as `example.com` does there, and a partial network such as macOS's default
/// `169.254/16` gets its missing octets. Measured on macOS 26.7 with `CFNetworkCopyProxiesForURL`,
/// macOS itself bypasses only the host for a plain `example.com`, and nothing for an entry with a
/// port, which stays as it is here and so matches nothing either.
#[cfg(any(target_os = "macos", test))]
fn no_proxy<'a>(entries: impl IntoIterator<Item = &'a str>) -> String {
    let entry = |e: &str| {
        let e = e.trim().to_ascii_lowercase();
        let e = e.strip_prefix("*.").unwrap_or(&e).to_owned();
        let Some((net, bits)) = e.split_once('/') else {
            return e;
        };
        let mut octets: Vec<_> = net.split('.').collect();
        if octets.len() < 4 && octets.iter().all(|o| o.parse::<u8>().is_ok()) {
            octets.resize(4, "0");
            return format!("{}/{bits}", octets.join("."));
        }
        e
    };
    let entries: Vec<_> = entries
        .into_iter()
        .map(entry)
        .filter(|e| !e.is_empty())
        .collect();
    entries.join(",")
}

/// Whether `host` (as `Url::host_str` gives it) skips the system proxy whatever the bypass list
/// says: loopback, and a simple host name (no dot) when `simple` ("Exclude simple hostnames") is on.
#[cfg(any(target_os = "macos", test))]
fn direct(host: &str, simple: bool) -> bool {
    match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => {
            host == "localhost" || host.ends_with(".localhost") || (simple && !host.contains('.'))
        }
    }
}

/// The proxy set in System Settings > Network for HTTP and HTTPS, as one proxy for
/// `ClientBuilder::proxy`, or `None` when none is on or an `HTTP_PROXY`, `HTTPS_PROXY` or
/// `ALL_PROXY` variable is set: those win, as reqwest reads them when it is given no proxy. Hosts
/// [`direct`] names and those on the bypass list go direct, a `NO_PROXY` variable replacing that
/// list as in hyper-util#349. Automatic proxy configuration (a PAC file or WPAD) is not read.
#[cfg(target_os = "macos")]
pub(crate) fn macos() -> Option<reqwest::Proxy> {
    use hyper_util::client::proxy::matcher::Matcher;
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
    let (http, https) = (proxy(http_keys), proxy(https_keys));
    if http.is_none() && https.is_none() {
        return None;
    }
    let exceptions: Vec<String> = settings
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
    let simple = int(simple_key) == Some(1);
    let env_no = ["NO_PROXY", "no_proxy"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|x| !x.trim().is_empty()));
    let no = env_no.unwrap_or_else(|| no_proxy(exceptions.iter().map(String::as_str)));
    // Matches nothing but the bypass list: `intercept` is `None` for a host on it.
    let listed = Matcher::builder()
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

#[cfg(test)]
mod tests {
    use super::{direct, no_proxy};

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
}
