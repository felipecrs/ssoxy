//! Under the method `extension`, the user's own browser loads every page, and nothing else does:
//! no plain request, no quiet client, no browser of ssoxy's own (ADR 0030, ADR 0058). A runtime
//! test (`browser::tests::under_the_extension_no_other_client_loads_a_page`) shows it for a call;
//! this reads the source, so that a new path to an HTTP client or to ssoxy's own browser has to
//! come through the one place these tests look at, and fails when it doesn't. The type system does
//! the rest: the quiet client can't be made without an `OwnBrowser`, which only `Browser` makes, and
//! only for its own-browser method.
//!
//! The source is parsed as Rust (`syn`), without the items marked `#[cfg(test)]` wherever they
//! sit in a file, so that nothing after a test module hides, and compared as tokens, which leave
//! out comments and layout.
use quote::ToTokens;
use std::fs;
use std::path::{Path, PathBuf};
use syn::visit::Visit;
use syn::visit_mut::VisitMut;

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

/// Drops what is compiled for tests only, at any depth.
struct WithoutTests;

fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && {
            let tokens = a.meta.to_token_stream().to_string();
            tokens
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == "test")
                && !tokens.contains("not")
        }
    })
}

impl VisitMut for WithoutTests {
    fn visit_file_mut(&mut self, file: &mut syn::File) {
        file.items.retain(|i| !item_is_test(i));
        syn::visit_mut::visit_file_mut(self, file);
    }
    fn visit_item_mod_mut(&mut self, m: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut m.content {
            items.retain(|i| !item_is_test(i));
        }
        syn::visit_mut::visit_item_mod_mut(self, m);
    }
    fn visit_item_impl_mut(&mut self, i: &mut syn::ItemImpl) {
        i.items.retain(|i| match i {
            syn::ImplItem::Fn(f) => !is_test(&f.attrs),
            syn::ImplItem::Const(c) => !is_test(&c.attrs),
            _ => true,
        });
        syn::visit_mut::visit_item_impl_mut(self, i);
    }
    fn visit_block_mut(&mut self, b: &mut syn::Block) {
        b.stmts.retain(|s| match s {
            syn::Stmt::Item(i) => !item_is_test(i),
            _ => true,
        });
        syn::visit_mut::visit_block_mut(self, b);
    }
}

fn item_is_test(item: &syn::Item) -> bool {
    use syn::Item::*;
    let attrs = match item {
        Fn(i) => &i.attrs,
        Mod(i) => &i.attrs,
        Impl(i) => &i.attrs,
        Struct(i) => &i.attrs,
        Enum(i) => &i.attrs,
        Const(i) => &i.attrs,
        Static(i) => &i.attrs,
        Use(i) => &i.attrs,
        Type(i) => &i.attrs,
        Trait(i) => &i.attrs,
        Macro(i) => &i.attrs,
        _ => return false,
    };
    is_test(attrs)
}

/// The shipped code of `text`, parsed, without what is only for tests and without doc comments,
/// which parse as attributes that hold their words.
fn parse(text: &str) -> syn::File {
    let text: String = (text.lines())
        .filter(|l| !l.trim_start().starts_with("///") && !l.trim_start().starts_with("//!"))
        .flat_map(|l| [l, "\n"])
        .collect();
    let mut file = syn::parse_file(&text).expect("a Rust file");
    WithoutTests.visit_file_mut(&mut file);
    file
}

/// `tokens` as one line with a space only between two words: `Quiet::new(` finds a call of it
/// wherever it is, whatever the layout, a comment holds nothing, and two words never run together
/// into a name that isn't there.
fn norm(tokens: &impl ToTokens) -> String {
    let text = tokens.to_token_stream().to_string();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    for part in text.split_whitespace() {
        let joins = out.chars().last().is_some_and(word) && part.chars().next().is_some_and(word);
        if joins {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// The shipped code of `text`, normalized.
fn shipped(text: &str) -> String {
    norm(&parse(text))
}

/// Each function called `name` in `file`, as its tokens with no space in them.
fn functions(file: &syn::File, name: &str) -> Vec<String> {
    struct Find<'a>(&'a str, Vec<String>);
    impl<'ast> Visit<'ast> for Find<'_> {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            if f.sig.ident == self.0 {
                self.1.push(compact(f));
            }
            syn::visit::visit_item_fn(self, f);
        }
        fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
            if f.sig.ident == self.0 {
                self.1.push(compact(f));
            }
            syn::visit::visit_impl_item_fn(self, f);
        }
    }
    fn compact(t: &impl ToTokens) -> String {
        norm(t)
    }
    let mut find = Find(name, Vec::new());
    find.visit_file(file);
    assert!(!find.1.is_empty(), "no `fn {name}`");
    find.1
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

#[test]
fn the_quiet_client_and_ssoxys_own_browser_start_only_under_the_own_browser() {
    let text = fs::read_to_string(crates().join("webtools/src/browser.rs")).unwrap();
    let file = parse(&text.replace("\r\n", "\n"));
    let browser = shipped(&text);
    // The client is made in one place, which asks for the proof that the browser is ssoxy's own.
    assert_eq!(browser.matches("Quiet::new(").count(), 1);
    let enable = &functions(&file, "enable_quiet")[0];
    assert!(
        enable.contains("self.own_token()") && enable.contains("Quiet::new(own,"),
        "{enable}"
    );
    // The proof is made in one place, for the own browser alone, and nowhere else can make it: its
    // field is private to the module.
    // (The definition and the one constructor.)
    assert_eq!(browser.matches("OwnBrowser(())").count(), 2);
    let token = &functions(&file, "own_token")[0];
    assert!(
        token.contains("self.via==Via::Own") && token.contains("OwnBrowser(())"),
        "{token}"
    );
    assert!(
        browser.contains("struct OwnBrowser(());"),
        "the proof's field is not private"
    );
    // It is read through an accessor that is none under the extension.
    for quiet in functions(&file, "quiet") {
        assert!(quiet.contains("self.via==Via::Own"), "{quiet}");
    }
    // Its one use is in the arm that loads in ssoxy's own browser.
    let open = &functions(&file, "open_once")[0];
    let own_arm = open.split("Via::Own=>").nth(1).expect("an own-browser arm");
    assert!(own_arm.contains("self.quiet()"), "{open}");
    assert!(
        !open.split("Via::Own=>").next().unwrap().contains("quiet"),
        "the extension's arm of `open_once` reaches the quiet tier"
    );
    // And the browser itself refuses to start under the extension.
    for own in functions(&file, "own") {
        assert!(own.contains("self.via!=Via::Own"), "{own}");
    }
    // No other file builds, proves or reads either.
    for (file, text) in sources() {
        if file == "webtools/src/browser.rs" || file == "webtools/src/quiet.rs" {
            continue;
        }
        let text = shipped(&text);
        for call in [
            "Quiet::new(",
            ".quiet.get(",
            "quiet::Quiet",
            "OwnBrowser(",
            "own_token",
        ] {
            assert!(
                !text.contains(call),
                "{file} reaches the quiet tier: {call}"
            );
        }
    }
}

#[test]
fn code_after_a_test_module_is_still_read() {
    let file = "mod a {} #[cfg(test)] mod tests { fn x() { let _ = wreq::Client::new(); } } \
                fn later() { let _ = wreq::Client::new(); } \
                #[cfg(test)] fn only_for_tests() { let _ = reqwest::Client::new(); }";
    let shipped = shipped(file);
    assert!(shipped.contains("fn later"), "{shipped}");
    assert!(shipped.contains("wreq::Client::new()"), "{shipped}");
    assert!(!shipped.contains("reqwest"), "{shipped}");
    assert!(!shipped.contains("fn x"), "{shipped}");
}
