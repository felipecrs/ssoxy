//! Site behaviour stays data (AGENTS.md, ADR 0029): the code that ships names no built-in site.
//! A quirk of one site is a field in its file under `catalog/`, in a format users can write too.
//!
//! This reads the Rust source of every crate (`crates/*/src`) and the extension's JavaScript,
//! minus comments, `#[cfg(test)]` items and test-only files (`tests.rs`, anything under `tests/`,
//! and a file a `#[cfg(test)] mod x;` declares), and fails on a line that names a site of the
//! built-in catalog by its id, its name or its host's name. A name that has to stay goes in
//! [`ALLOWED`], [`ALLOWED_LINES`] or [`REGISTRY`], with the reason.
use ssoxy_webtools::sites::{Kind, Sites};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Names the shipped code may use, as `(start of the file's path under crates/, name, why)`.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "core/src/browser.rs",
        "google",
        "Chrome's vendor folder, not a site",
    ),
    (
        "core/src/policy.rs",
        "google",
        "Chrome's vendor folder and policy keys, not a site",
    ),
    (
        "extension/",
        "google",
        "Chrome's vendor folders, registry keys and web store, and its brand, not a site",
    ),
    ("capture/src/", "google", "Chrome's install folder"),
    ("ui/src/", "google", "Chrome's window name"),
    (
        "extension/extension/scopes.js",
        "github",
        "a doc comment links the Public Suffix List's wiki and gives `github.io` as a suffix",
    ),
    // TODO: remove once the site format can say how compare_prices treats a site's offers (its
    // steps 3 and 4: an offer whose link opens the aggregator's page keeps its listed price, and
    // is looked up for cashback by its seller, not by a store id). No issue tracks this yet.
    (
        "webtools/src/mcp/prompts.rs",
        "google",
        "compare_prices' steps tell the agent how to treat Google Shopping offers",
    ),
];

/// The project's own addresses, which hold a site's name and say nothing of that site: its
/// repository, and the reverse-DNS name of the extension's native host.
const OWN: &[&str] = &["github.com/felipecrs/ssoxy", "io.github.felipecrs.ssoxy"];

/// Lines that may name a site, as `(file under crates/, text the line contains, why)`.
const ALLOWED_LINES: &[(&str, &str, &str)] = &[
    (
        "webtools/src/actions/guard.rs",
        "\"pay.google.com\"",
        "one host in a list of payment providers: a payment provider is a concept, not a catalog site",
    ),
    (
        "webtools/src/skills.rs",
        "recipes/apis/google-home.md",
        "the name of a docs page whose copy the skill carries, not behaviour of the site",
    ),
    (
        "cookies/src/lib.rs",
        "Google Chrome.app",
        "the name of Chrome's app in macOS's privacy settings, not the search site",
    ),
];

/// Files that are data, not behaviour, and that name sites only as a list of every suffix does, as
/// `(file under crates/, why)`.
const DATA_FILES: &[(&str, &str)] = &[(
    "extension/extension/suffixes.js",
    "the Public Suffix List, generated: its private section names many companies' domains",
)];

/// Items that list the sites by file name: the built-in catalog itself, as `(file, the item's
/// first line)`.
const REGISTRY: &[(&str, &str)] = &[("webtools/src/sites.rs", "pub const BUILT_IN")];

#[test]
fn shipped_code_names_no_built_in_site() {
    let names = site_names();
    assert!(
        names.contains("mercadolivre"),
        "the catalog's names aren't being read: {names:?}"
    );
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    let files: Vec<_> = source_files(&crates)
        .into_iter()
        .map(|file| (fs::read_to_string(&file).unwrap(), file))
        .collect();
    let test_only: BTreeSet<_> = files
        .iter()
        .flat_map(|(source, file)| test_module_files(source, file))
        .collect();
    for (source, file) in &files {
        let rel = file.strip_prefix(&crates).unwrap().to_string_lossy();
        let rel = rel.replace('\\', "/");
        if test_only.contains(file)
            || rel.ends_with("/tests.rs")
            || rel.contains("/tests/")
            || DATA_FILES.iter().any(|(f, _)| *f == rel)
        {
            continue;
        }
        let allowed: Vec<_> = ALLOWED
            .iter()
            .filter(|(prefix, ..)| rel.starts_with(prefix))
            .map(|(_, name, _)| *name)
            .collect();
        let registry = REGISTRY.iter().filter(|(f, _)| *f == rel).map(|(_, m)| *m);
        for (n, line) in shipped(source, &registry.collect::<Vec<_>>()) {
            let mut line_lower = line.to_lowercase();
            for own in OWN {
                line_lower = line_lower.replace(own, "");
            }
            let hit = names
                .iter()
                .filter(|name| !allowed.contains(&name.as_str()))
                .find(|name| has_word(&line_lower, name));
            let allowed_line = ALLOWED_LINES
                .iter()
                .any(|(f, text, _)| *f == rel && line.contains(text));
            if let Some(name) = hit.filter(|_| !allowed_line) {
                found.push(format!("{rel}:{n}: `{name}`: {}", line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "code names a built-in site. Put what is special about it in its file under \
         crates/webtools/catalog/, or, if the code must name it, in ALLOWED (docs/adr/0029):\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_skips_comments_and_test_items() {
    let source = "\
// amazon
/// amazon
fn a() {
    let url = \"https://www.amazon.com.br\"; // amazon
    let words = \"bing\";
    #[cfg(test)]
    fn b() {
        amazon();
    }
    let rest = 1;
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() {}
}
const BUILT_IN: &[&str] = &[
    \"amazon\",
];
fn last() {}
";
    let lines: Vec<_> = shipped(source, &["const BUILT_IN"])
        .into_iter()
        .map(|(_, l)| l.trim())
        .collect();
    assert_eq!(
        lines,
        [
            "fn a() {",
            "let url = \"https://www.amazon.com.br\";",
            "let words = \"bing\";",
            "let rest = 1;",
            "}",
            "fn last() {}",
        ]
    );
    let declared = test_module_files(
        "#[cfg(test)]
mod tests;
mod real;
    #[cfg(test)]
    #[allow(dead_code)]
    mod more;
",
        Path::new("src/actions.rs"),
    );
    let declared: Vec<_> = declared
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(
        declared,
        [
            "src/actions/tests.rs",
            "src/actions/tests/mod.rs",
            "src/actions/more.rs",
            "src/actions/more/mod.rs"
        ]
    );
    assert!(has_word("a bing b", "bing"));
    assert!(!has_word("a string b", "bing"));
    assert!(has_word("google_hotels", "google"));
}

/// What names a built-in site, lowercase: its id, its name and its host's own name (`kabum` for
/// `www.kabum.com.br`), without the ones that contain another (`google_hotels` has `google`).
fn site_names() -> BTreeSet<String> {
    let sites = Sites::built_in().unwrap();
    let mut names = BTreeSet::new();
    for kind in [
        Kind::Search,
        Kind::Shop,
        Kind::Cashback,
        Kind::Stay,
        Kind::Flight,
        Kind::Promo,
        Kind::Site,
    ] {
        for site in sites.of(kind) {
            names.insert(site.id.to_lowercase());
            names.insert(site.name.to_lowercase());
            let host = site.host().unwrap_or_default();
            let mut labels: Vec<_> = host.split('.').collect();
            labels.pop();
            if matches!(labels.last(), Some(&("com" | "co" | "org" | "net"))) {
                labels.pop();
            }
            names.extend(labels.last().map(|l| l.to_lowercase()));
        }
    }
    names.retain(|n| n.len() >= 4);
    let all = names.clone();
    names.retain(|n| !all.iter().any(|o| o != n && has_word(n, o)));
    names
}

/// The files `source`, the file at `file`, declares as test-only modules (`#[cfg(test)] mod x;`),
/// where Rust looks for them: `x.rs` or `x/mod.rs` beside a `lib.rs`, `main.rs` or `mod.rs`, and
/// under the folder named for the file otherwise (`actions.rs` has `actions/x.rs`).
fn test_module_files(source: &str, file: &Path) -> Vec<PathBuf> {
    let parent = file.parent().unwrap();
    let dir = match file.file_stem().and_then(|s| s.to_str()) {
        Some("lib" | "main" | "mod") => parent.to_path_buf(),
        Some(stem) => parent.join(stem),
        None => return Vec::new(),
    };
    let mut lines = source.lines().map(str::trim_start);
    let mut files = Vec::new();
    while let Some(line) = lines.next() {
        if line.starts_with("#[cfg(test)]") {
            let item = lines.by_ref().find(|l| !l.starts_with("#["));
            let name = item.and_then(|l| l.strip_prefix("mod "));
            if let Some(name) = name.and_then(|n| n.strip_suffix(';')) {
                files.push(dir.join(format!("{name}.rs")));
                files.push(dir.join(name).join("mod.rs"));
            }
        }
    }
    files
}

/// Whether `text` has `word` as a whole word: not inside a longer run of letters and digits
/// (`bing` is not in `string`, and is in `bing_url` and `Bing.com`).
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// The numbered lines of `source` that run in the binary: without comments, `#[cfg(test)]` items
/// and the items that start with a line of `skip_items`.
///
/// shortcut: relies on rustfmt's layout (`cargo fmt --check` enforces it): an item ends at the
/// first line at its own indent that starts with `}` or `]`, or is its first line when that ends
/// in `;`. So a `#[cfg(test)]` item that is one line without a trailing `;` (`fn f() {}`), or that
/// ends in `;` only on a later line (a multi-line `const`), also skips the code after it up to the
/// next such closing line: a miss, never a false alarm. A block comment, or ` // ` inside a
/// string, would be read wrong too; switch to `syn` if any of these turns up.
fn shipped<'a>(source: &'a str, skip_items: &[&str]) -> Vec<(usize, &'a str)> {
    let lines: Vec<_> = source.lines().collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut kept = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let test_item = trimmed.starts_with("#[cfg(test)]");
        if test_item || skip_items.iter().any(|item| trimmed.starts_with(item)) {
            let at = indent(line);
            // The item's first line, past the attributes of a test item.
            let mut first = i;
            while test_item && lines[first].trim_start().starts_with("#[") {
                first += 1;
            }
            i = first + 1;
            // A one-line item (`use x;`) ends here; any other, at its closing line.
            if !lines[first].ends_with(';') {
                while !(indent(lines[i]) == at && lines[i].trim_start().starts_with(['}', ']'])) {
                    i += 1;
                }
                i += 1;
            }
            continue;
        }
        if !trimmed.starts_with("//") {
            let cut = line
                .match_indices(" // ")
                .find(|(at, _)| line[..*at].matches('"').count() % 2 == 0);
            kept.push((i + 1, cut.map_or(line, |(at, _)| &line[..at])));
        }
        i += 1;
    }
    kept
}

/// The `.rs` and `.js` files of the shipped code under `crates`: each crate's `src`, and the
/// extension's own folder.
fn source_files(crates: &Path) -> Vec<PathBuf> {
    let mut todo: Vec<_> = fs::read_dir(crates)
        .unwrap()
        .map(|e| e.unwrap().path().join("src"))
        .filter(|src| src.is_dir())
        .collect();
    todo.push(crates.join("extension/extension"));
    let mut files = Vec::new();
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else if path.extension().is_some_and(|e| e == "rs" || e == "js") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
