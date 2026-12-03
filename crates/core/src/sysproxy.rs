//! The macOS system proxy for upstream requests, with its bypass list. reqwest's `system-proxy`
//! reads macOS's proxy through hyper-util, which skips the bypass list and so would send internal
//! hosts to the proxy ([hyper-util#349](https://github.com/hyperium/hyper-util/pull/349)). Windows
//! uses reqwest's (see Cargo.toml).
// TODO: use reqwest's `system-proxy` on macOS and delete this module once https://github.com/hyperium/hyper-util/pull/349 is merged and released.

/// macOS's bypass entries ("Bypass proxy settings for these hosts & domains") in the `NO_PROXY`
/// form hyper-util matches: `*.example.com` covers the domain and its subdomains, as `example.com`
/// does there, and a partial network such as macOS's default `169.254/16` gets its missing octets.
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

/// The proxy set in System Settings > Network for HTTP and HTTPS, as one proxy for
/// `ClientBuilder::proxy`, or `None` when none is on or an `HTTP_PROXY`, `HTTPS_PROXY` or
/// `ALL_PROXY` variable is set: those win, as reqwest reads them when it is given no proxy. Loopback
/// hosts, the bypass list and, if ticked, simple host names go direct. Automatic proxy
/// configuration (a PAC file or WPAD) is not read.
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
    // Matches nothing but the bypass list: `intercept` is `None` for a host on it.
    let listed = Matcher::builder()
        .all("http://bypass.invalid".to_owned())
        .no(no_proxy(exceptions.iter().map(String::as_str)))
        .build();
    Some(reqwest::Proxy::custom(move |url| {
        let host = url.host_str()?;
        let ip = host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .ok();
        if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback()) {
            return None;
        }
        if simple && ip.is_none() && !host.contains('.') {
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
    use super::no_proxy;

    #[test]
    fn turns_macos_bypass_entries_into_no_proxy() {
        let macos = [
            "*.local",
            "169.254/16",
            " *.Corp.Example ",
            "intranet",
            "10.0.0.0/8",
            "",
        ];
        assert_eq!(
            no_proxy(macos),
            "local,169.254.0.0/16,corp.example,intranet,10.0.0.0/8"
        );
    }
}
