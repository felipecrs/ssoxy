//! Under the method `extension`, the user's own browser loads every page it may, and nothing else
//! does but one thing: a page the extension refused (the user hasn't allowed its site), or can't
//! be asked about (the browser is closed or gave no answer, ADR 0106), may load with no session
//! at all, in the quiet client (ADR 0066, which narrows ADR 0030 and ADR 0058) or,
//! when it needs its scripts, in ssoxy's own browser behind the guard that keeps it off private
//! addresses (ADR 0094; `screenshot`'s browser, below, is older). And before a tab, the quiet
//! client asks with no session where a caller's address leads (ADR 0096). Never a plain request,
//! never the quiet client with a session. Two runtime
//! tests (`browser::tests::under_the_extension_ssoxys_own_browser_never_starts_and_the_quiet_client_needs_the_load_to_say_so`
//! and the quiet module's) show it for a call; this reads the source, so that a new path to an
//! HTTP client or to ssoxy's own browser has to come through the one place these tests look at,
//! and fails when it doesn't. The one path that loads a page is `Browser::anonymous`, which loads
//! through `Quiet::fetch_anonymous` and through `Browser::sessionless`, whose pages get a context of
//! their own; `Browser::landing` asks `Anonymous::landing` where an address goes. None sends a
//! cookie or reaches a private address.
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
        let mut text = shipped(&text);
        // `download` (ADR 0099) reads the responses `Quiet::get` gives it, and builds no client.
        if file == "webtools/src/download.rs" {
            text = text
                .replace("wreq::Response", "")
                .replace("wreq::header", "");
        }
        assert!(
            !text.contains("wreq"),
            "{file} names the quiet tier's HTTP client: it belongs in webtools/src/quiet.rs, which \
             only `Browser` reaches (ADR 0058, ADR 0066)"
        );
    }
}

/// The one exception to "never ssoxy's own browser": under `extension` with no `render`, `screenshot`
/// takes its picture in a browser of ssoxy's own, which is a second `Web` that only it reads (ADR 0069).
/// Any other file that reads it would load a page of another tool there.
#[test]
fn only_screenshot_reads_the_web_of_ssoxys_own_browser() {
    for (file, text) in sources() {
        // `tools.rs` sets it once, in `with_pictures`; every tool in it would read it as `self.pictures`.
        if file == "webtools/src/tools.rs" {
            assert_eq!(shipped(&text).matches(".pictures").count(), 1, "{file}");
            continue;
        }
        if file == "webtools/src/tools/screenshot.rs" {
            continue;
        }
        assert!(
            !shipped(&text).contains(".pictures"),
            "{file} reads `Web::pictures`, the browser of ssoxy's own that only `screenshot` uses (ADR 0069)"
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
    // The one plain request there is, and it loads no page: `web catalog add`'s download of a
    // site file the user named.
    let allowed = [("webtools/src/cli.rs", "ssoxy_core::upstream")];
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
    // The client is made in one place, and read in three: the own browser's accessor, which is none
    // under the extension; the extension's, which is none otherwise and hands out only the wrapper
    // that loads with no session; and the version it sends.
    assert_eq!(browser.matches("Quiet::new(").count(), 1);
    assert_eq!(browser.matches("self.quiet.get()").count(), 3);
    for quiet in functions(&file, "quiet") {
        assert!(quiet.contains("self.via==Via::Own"), "{quiet}");
    }
    let wrapper = &functions(&file, "anonymous_quiet")[0];
    assert!(
        wrapper.contains("self.via==Via::User") && wrapper.contains("Quiet::anonymous"),
        "{wrapper}"
    );
    assert!(functions(&file, "quiet_version")[0].contains("Quiet::major"));
    // The extension's arms of `open_once` don't name it: they ask `anonymous` after the
    // extension's refusal, and when the caller says the extension can't be asked (ADR 0106), and
    // only then.
    let open = &functions(&file, "open_once")[0];
    let (user_arm, own_arm) = open.split_once("Via::Own=>").expect("an own-browser arm");
    assert!(!user_arm.contains("quiet"), "{user_arm}");
    assert!(
        user_arm.contains("refusal(&e)") && user_arm.contains("Via::User if load.no_extension=>"),
        "{user_arm}"
    );
    assert_eq!(browser.matches("self.anonymous(").count(), 2);
    // `anonymous` loads through the one method with no session, when the load says it may, and
    // never through the one that has it.
    let anonymous = &functions(&file, "anonymous")[0];
    assert!(
        anonymous.contains("load.anonymous") && anonymous.contains("self.anonymous_quiet()"),
        "{anonymous}"
    );
    assert!(!anonymous.contains("self.quiet()"), "{anonymous}");
    // Its own browser is the guarded one, made in one place, and its pages get no session.
    let guarded = &functions(&file, "sessionless")[0];
    assert!(
        guarded.contains("Via::Own") && guarded.contains("public_only.set("),
        "{guarded}"
    );
    assert_eq!(browser.matches("self.sessionless()").count(), 1);
    assert!(anonymous.contains("isolated:true"), "{anonymous}");
    // It gets no cookie: only `seed` sets any, and nothing seeds it.
    assert!(!anonymous.contains("seed("), "{anonymous}");
    // The other use of it is `landing`, which only asks where an address goes, when the load says it
    // may, and loads no page.
    let landing = &functions(&file, "landing")[0];
    assert!(
        landing.contains("load.lookup")
            && landing.contains("self.anonymous_quiet()")
            && landing.contains("quiet.landing("),
        "{landing}"
    );
    assert!(!landing.contains("self.quiet()"), "{landing}");
    // And `pdf`, which fetches with no session a file no tab may open (ADR 0098).
    let pdf = &functions(&file, "pdf")[0];
    assert!(
        pdf.contains("self.anonymous_quiet()") && !pdf.contains("self.quiet()"),
        "{pdf}"
    );
    assert_eq!(browser.matches("self.anonymous_quiet()").count(), 3);
    // The session's method is for ssoxy's own browser: its one use is in that arm.
    assert!(own_arm.contains("quiet.fetch("), "{own_arm}");
    assert_eq!(browser.matches("quiet.fetch(").count(), 1);
    // And the browser itself refuses to start under the extension.
    for own in functions(&file, "own") {
        assert!(own.contains("self.via!=Via::Own"), "{own}");
    }
    // No other file builds or reads the quiet tier.
    for (file, text) in sources() {
        // `download` is ssoxy's own request for a file, never a page of a tool: it sends the
        // session only to a host of `allow` (ADR 0099, `download::tests`).
        if [
            "webtools/src/browser.rs",
            "webtools/src/quiet.rs",
            "webtools/src/download.rs",
        ]
        .contains(&file.as_str())
        {
            continue;
        }
        let text = shipped(&text);
        for call in [
            "Quiet::new(",
            ".quiet.get(",
            "quiet::Quiet",
            "quiet::Anonymous",
            "fetch_anonymous",
            "sessionless",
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
