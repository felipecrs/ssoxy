//! Under the method `extension`, the user's own browser loads every page, and nothing else does:
//! no plain request, no quiet client, no browser of ssoxy's own (ADR 0030, ADR 0058). A runtime
//! test (`browser::tests::under_the_extension_no_other_client_loads_a_page`) shows it for a call;
//! this reads the source, so that a new path to an HTTP client or to ssoxy's own browser has to
//! come through the one place these tests look at, and fails when it doesn't.
//!
//! Like `no_site_in_code.rs`, it reads the shipped Rust source minus its tests.
use std::fs;
use std::path::{Path, PathBuf};

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Every `.rs` file under `crates/*/src`, as a path under `crates/` with `/`, and its text.
fn sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    for krate in fs::read_dir(crates()).unwrap().flatten() {
        walk(&krate.path().join("src"), &mut files);
    }
    let root = crates().canonicalize().unwrap();
    files
        .into_iter()
        .map(|f| {
            let rel = f.canonicalize().unwrap();
            let rel = rel.strip_prefix(&root).unwrap().to_string_lossy();
            let text = fs::read_to_string(&f).unwrap().replace("\r\n", "\n");
            (rel.replace('\\', "/"), text)
        })
        .collect()
}

/// `text` without what follows its first top-level `#[cfg(test)]`, where this codebase keeps its
/// tests, and without `//` comments.
fn shipped(text: &str) -> String {
    let end = text.find("\n#[cfg(test)]\n").unwrap_or(text.len());
    text[..end]
        .lines()
        .map(|l| l.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn only_the_quiet_module_uses_the_quiet_http_client() {
    for (file, text) in sources() {
        if file == "webtools/src/quiet.rs" {
            continue;
        }
        let text = shipped(&text);
        assert!(
            !text.contains("wreq"),
            "{file} names the quiet tier's HTTP client: it belongs in webtools/src/quiet.rs, which \
             only `Browser` in its own-browser state reaches (ADR 0058)"
        );
    }
}

#[test]
fn nothing_in_webtools_makes_a_plain_request() {
    // Neither a client of its own nor the one `ssoxy request` and the probe use in core.
    let manifest = fs::read_to_string(crates().join("webtools/Cargo.toml")).unwrap();
    let deps = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap_or_default();
    for client in [
        "reqwest",
        "ureq",
        "hyper",
        "isahc",
        "attohttpc",
        "surf",
        "curl",
    ] {
        let named = deps
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .any(|l| l.split(['=', ' ']).next() == Some(client));
        assert!(!named, "webtools depends on `{client}`, an HTTP client");
    }
    // The plain requests there are, and neither loads a page: the list of an action whose recipe
    // says it is a public JSON endpoint (ADR 0019, ADR 0030's last line), which reads data with no
    // session under every method, and `web catalog add`'s download of a site file the user named.
    // TODO: the owner decides whether the first goes through the user's browser under `extension`
    // (ADR 0058).
    let allowed = [
        ("webtools/src/tools/actions.rs", "ssoxy_core::upstream"),
        ("webtools/src/cli.rs", "ssoxy_core::upstream"),
    ];
    for (file, text) in sources() {
        if !file.starts_with("webtools/src/") {
            continue;
        }
        let text = shipped(&text);
        for path in [
            "ssoxy_core::request",
            "ssoxy_core::probe",
            "ssoxy_core::upstream",
            "reqwest",
        ] {
            let known = allowed.iter().any(|(f, p)| *f == file && *p == path);
            let found = text.matches(path).count();
            assert!(
                found == usize::from(known),
                "{file} reaches an HTTP client: {path}"
            );
        }
    }
}

/// The text of the function `name` in `text`: from its signature to the next function at the same
/// indent.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("no `fn {name}`"));
    let rest = &text[start..];
    let end = rest[1..]
        .find("\n    fn ")
        .or_else(|| rest[1..].find("\n    pub fn "))
        .or_else(|| rest[1..].find("\n    pub(crate) fn "))
        .or_else(|| rest[1..].find("\n    async fn "))
        .or_else(|| rest[1..].find("\n    pub(crate) async fn "))
        .map_or(rest.len(), |e| e + 1);
    &rest[..end]
}

#[test]
fn the_quiet_client_and_ssoxys_own_browser_start_only_under_the_own_browser() {
    let browser = fs::read_to_string(crates().join("webtools/src/browser.rs")).unwrap();
    let browser = shipped(&browser.replace("\r\n", "\n"));
    // The client is built in one place, which refuses the extension.
    assert_eq!(browser.matches("Quiet::new(").count(), 1);
    let enable = function(&browser, "enable_quiet");
    assert!(enable.contains("self.via != Via::Own") && enable.contains("Quiet::new("));
    // It is read through an accessor that is none under the extension.
    let quiet = function(&browser, "quiet");
    assert!(quiet.contains("self.via == Via::Own"), "{quiet}");
    // Its one use is in the arm that loads in ssoxy's own browser.
    let open = function(&browser, "open_once");
    let own_arm = open
        .split("Via::Own =>")
        .nth(1)
        .expect("an own-browser arm");
    assert!(own_arm.contains("self.quiet()"), "{open}");
    assert!(
        !open.split("Via::Own =>").next().unwrap().contains("quiet"),
        "the extension's arm of `open_once` reaches the quiet tier"
    );
    // And the browser itself refuses to start under the extension.
    let own = function(&browser, "own");
    assert!(own.contains("self.via != Via::Own"), "{own}");
    // No other file builds or reads either.
    for (file, text) in sources() {
        if file == "webtools/src/browser.rs" || file == "webtools/src/quiet.rs" {
            continue;
        }
        let text = shipped(&text);
        for call in ["Quiet::new(", ".quiet.get(", "quiet::Quiet"] {
            assert!(
                !text.contains(call),
                "{file} reaches the quiet tier: {call}"
            );
        }
    }
}
