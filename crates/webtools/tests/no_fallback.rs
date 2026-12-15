//! Under the method `extension`, the user's own browser loads every page it may, and nothing else
//! does but one thing: a page the extension refused (the user hasn't allowed its site) may load in
//! the quiet client with no session at all (ADR 0066, which narrows ADR 0030 and ADR 0058), or, when
//! what it got needs its scripts, be drawn by the renderer with no session either (ADR 0067). Never
//! ssoxy's own browser, never a plain request, never the quiet client with a session. Two runtime
//! tests (`browser::tests::under_the_extension_ssoxys_own_browser_never_starts_and_the_quiet_client_needs_the_load_to_say_so`
//! and the quiet module's) show it for a call; this reads the source, so that a new path to an
//! HTTP client or to ssoxy's own browser has to come through the one place these tests look at,
//! and fails when it doesn't. The one path is `Browser::anonymous`, which loads through
//! `Quiet::fetch_anonymous`, the only method of the client that sends no cookie and can't reach a
//! private address.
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
             only `Browser` reaches (ADR 0058, ADR 0066)"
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
fn under_the_extension_the_quiet_client_loads_only_a_refused_page_with_no_session() {
    let text = fs::read_to_string(crates().join("webtools/src/browser.rs")).unwrap();
    let file = parse(&text.replace("\r\n", "\n"));
    let browser = shipped(&text);
    // The client is made in one place, and read in four: the own browser's accessor, which is none
    // under the extension; the extension's, which is none otherwise and hands out only the wrapper
    // that loads with no session; the version it sends; and the renderer's, for that version only.
    assert_eq!(browser.matches("Quiet::new(").count(), 1);
    assert_eq!(browser.matches("self.quiet.get()").count(), 4);
    for quiet in functions(&file, "quiet") {
        assert!(quiet.contains("self.via==Via::Own"), "{quiet}");
    }
    let wrapper = &functions(&file, "anonymous_quiet")[0];
    assert!(
        wrapper.contains("self.via==Via::User") && wrapper.contains("Quiet::anonymous"),
        "{wrapper}"
    );
    assert!(functions(&file, "quiet_version")[0].contains("Quiet::major"));
    // The extension's arm of `open_once` doesn't name it: it asks `anonymous` after the extension's
    // refusal, and only then.
    let open = &functions(&file, "open_once")[0];
    let (user_arm, own_arm) = open.split_once("Via::Own=>").expect("an own-browser arm");
    assert!(!user_arm.contains("quiet"), "{user_arm}");
    assert!(
        user_arm.contains("refusal(&e)") && user_arm.contains("self.anonymous("),
        "{user_arm}"
    );
    assert_eq!(browser.matches("self.anonymous(").count(), 1);
    // `anonymous` loads through the one method with no session, when the load says it may, and
    // never through the one that has it.
    let anonymous = &functions(&file, "anonymous")[0];
    assert!(
        anonymous.contains("load.anonymous") && anonymous.contains("self.anonymous_quiet()"),
        "{anonymous}"
    );
    assert!(!anonymous.contains("self.quiet()"), "{anonymous}");
    assert_eq!(browser.matches("self.anonymous_quiet()").count(), 1);
    // The session's method is for ssoxy's own browser: its one use is in that arm.
    assert!(own_arm.contains("quiet.fetch("), "{own_arm}");
    assert_eq!(browser.matches("quiet.fetch(").count(), 1);
    // And the browser itself refuses to start under the extension.
    for own in functions(&file, "own") {
        assert!(own.contains("self.via!=Via::Own"), "{own}");
    }
    // No other file builds or reads the quiet tier.
    for (file, text) in sources() {
        if file == "webtools/src/browser.rs" || file == "webtools/src/quiet.rs" {
            continue;
        }
        let text = shipped(&text);
        for call in [
            "Quiet::new(",
            ".quiet.get(",
            "quiet::Quiet",
            "quiet::Anonymous",
            "fetch_anonymous",
        ] {
            assert!(
                !text.contains(call),
                "{file} reaches the quiet tier: {call}"
            );
        }
    }
}

/// The renderer (ADR 0067) is no second way to load a page: it draws only what `Browser::anonymous`
/// asks, after the quiet client fetched that page with no session, and it takes no session.
#[test]
fn under_the_extension_the_renderer_draws_only_a_refused_page_with_no_session() {
    let text = fs::read_to_string(crates().join("webtools/src/browser.rs")).unwrap();
    let file = parse(&text.replace("\r\n", "\n"));
    let browser = shipped(&text);
    // Made in one place, which exists only under the extension and only with the quiet tier on
    // (`web.quiet: false` and a proxy on the machine turn it off), and read from `anonymous` alone.
    assert_eq!(browser.matches("Renderer::start(").count(), 1);
    let renderer = &functions(&file, "renderer")[0];
    assert!(
        renderer.contains("self.via==Via::User") && renderer.contains("self.quiet.get()"),
        "{renderer}"
    );
    assert_eq!(browser.matches("self.renderer()").count(), 2);
    let anonymous = &functions(&file, "anonymous")[0];
    assert_eq!(
        anonymous.matches("self.renderer()").count(),
        2,
        "{anonymous}"
    );
    assert!(
        anonymous.contains("client.fetch(") && anonymous.contains("renderer.load("),
        "{anonymous}"
    );
    // The quiet client fetched the page first, judged it, and judges what was drawn the same way.
    assert!(
        anonymous.contains("draws_itself(&page,load)") && anonymous.contains("answers(&drawn"),
        "{anonymous}"
    );
    // What it takes is a URL and a selector: no cookie, no jar, no load.
    let engine = fs::read_to_string(crates().join("webtools/src/render.rs")).unwrap();
    let engine = functions(&parse(&engine.replace("\r\n", "\n")), "load");
    assert!(
        engine
            .iter()
            .all(|f| f.contains("url:&Url,ready:Option<&str>")),
        "{engine:?}"
    );
    // No other file starts it or draws a page, but the quiet module's tests, a file of tests only.
    for (file, text) in sources() {
        let own = ["browser.rs", "render.rs", "quiet/fingerprint.rs"];
        if own.iter().any(|f| file == format!("webtools/src/{f}")) {
            continue;
        }
        let text = shipped(&text);
        for call in ["render::Renderer", "Renderer::start(", "obscura_"] {
            assert!(!text.contains(call), "{file} reaches the renderer: {call}");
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
