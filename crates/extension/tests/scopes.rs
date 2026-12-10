//! The extension's `scopes.js` (docs/adr/0047-no-public-suffix-in-allow.md): the popup never offers
//! a permission on a public suffix, and the worker and the pages ignore one. It runs the real files
//! under `node` (`tests/scopes.mjs`), and holds their reading of the Public Suffix List to the
//! `psl` crate's, which the binary refuses by. Skipped on a machine without node, never in CI.
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

/// What `scopes.mjs` says of `input`, or `None` when there is no node to ask.
fn node(input: &Value) -> Option<Value> {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/scopes.mjs");
    let child = Command::new("node")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn();
    let Ok(mut child) = child else {
        assert!(
            std::env::var_os("CI").is_none(),
            "node is needed to test the extension's scopes.js"
        );
        eprintln!("skipped: no node on the PATH");
        return None;
    };
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "scopes.mjs failed");
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect()
}

#[test]
fn the_popup_offers_the_host_and_the_domains_below_its_public_suffix() {
    // (host, what the popup offers, in order)
    let table: &[(&str, &[&str])] = &[
        // The owner's case: a registrable domain under `com.br`, never `*.com.br`.
        (
            "shop.example.com.br",
            &["shop.example.com.br", "*.example.com.br"],
        ),
        ("example.com.br", &["example.com.br"]),
        ("com.br", &["com.br"]),
        (
            "a.b.example.co.uk",
            &["a.b.example.co.uk", "*.b.example.co.uk", "*.example.co.uk"],
        ),
        ("www.example.com", &["www.example.com", "*.example.com"]),
        ("example.com", &["example.com"]),
        // The private section counts: a user's page under `github.io` is the site.
        ("alice.github.io", &["alice.github.io"]),
        (
            "blog.alice.github.io",
            &["blog.alice.github.io", "*.alice.github.io"],
        ),
        ("github.io", &["github.io"]),
        // A wildcard rule (`*.ck`) and its exception (`!www.ck`).
        ("a.b.ck", &["a.b.ck"]),
        ("www.ck", &["www.ck"]),
        ("x.www.ck", &["x.www.ck", "*.www.ck"]),
        // Punycode: `公司.cn` and `café.com.br`.
        ("shop.xn--55qx5d.cn", &["shop.xn--55qx5d.cn"]),
        (
            "www.shop.xn--55qx5d.cn",
            &["www.shop.xn--55qx5d.cn", "*.shop.xn--55qx5d.cn"],
        ),
        (
            "www.xn--caf-dma.com.br",
            &["www.xn--caf-dma.com.br", "*.xn--caf-dma.com.br"],
        ),
        // A name the list doesn't know is a top level of its own.
        ("localhost", &["localhost"]),
        ("wiki.corp", &["wiki.corp"]),
        ("a.wiki.corp", &["a.wiki.corp", "*.wiki.corp"]),
        // Addresses have no parent domain.
        ("127.0.0.1", &["127.0.0.1"]),
        ("[::1]", &["[::1]"]),
    ];
    let hosts: Vec<_> = table.iter().map(|(h, _)| *h).collect();
    let Some(said) = node(&json!({ "hosts": hosts, "patterns": [] })) else {
        return;
    };
    for (host, offered) in table {
        assert_eq!(strings(&said["scopes"][host]), *offered, "{host}");
        // Nothing offered is a public suffix.
        for scope in strings(&said["scopes"][host]).iter().skip(1) {
            let domain = scope.strip_prefix("*.").unwrap();
            assert_ne!(
                psl::suffix_str(domain),
                Some(domain),
                "{host} offers {scope}"
            );
        }
    }
}

#[test]
fn a_permission_on_a_public_suffix_is_wide() {
    let table = [
        ("*://*.com.br/*", true),
        ("*://*.co.uk/*", true),
        ("*://*.com/*", true),
        ("*://*.github.io/*", true),
        ("https://*.com.br/*", true),
        ("*://*.xn--55qx5d.cn/*", true),
        ("*://*.com.ck/*", true),
        ("*://*.corp/*", true),
        ("*://*.example.com.br/*", false),
        ("*://*.alice.github.io/*", false),
        ("*://*.kawasaki.jp/*", false),
        ("*://*.city.kawasaki.jp/*", false),
        ("*://shop.example.com.br/*", false),
        // A host named whole covers nothing else, and `All sites` is its own, documented case.
        ("*://com.br/*", false),
        ("*://*/*", false),
        ("<all_urls>", false),
    ];
    let patterns: Vec<_> = table.iter().map(|(p, _)| *p).collect();
    let Some(said) = node(&json!({ "hosts": [], "patterns": patterns })) else {
        return;
    };
    for (pattern, wide) in table {
        assert_eq!(said["wide"][pattern], json!(wide), "{pattern}");
    }
}

#[test]
fn every_rule_of_the_bundled_list_reads_as_the_psl_crate_reads_it() {
    // Each rule of suffixes.js as a host, and one level above it, with `*` as a label.
    let Some(rules) = node(&json!({ "hosts": [], "patterns": [] })) else {
        return;
    };
    let rules = strings(&rules["rules"]);
    assert!(rules.len() > 9000, "{} rules", rules.len());
    let hosts: Vec<String> = rules
        .iter()
        .flat_map(|r| {
            let host = r.trim_start_matches('!').replace('*', "wild");
            [format!("www.{host}"), host]
        })
        .collect();
    let said = node(&json!({ "hosts": hosts, "patterns": [] })).unwrap();
    for host in &hosts {
        let psl = psl::suffix(host.as_bytes()).unwrap().as_bytes();
        let psl = psl.split(|b| *b == b'.').count();
        assert_eq!(said["suffix"][host], json!(psl), "{host}");
    }
}
