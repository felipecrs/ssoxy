//! `main` installs the hook that ends the process on a panic (ADR 0067) before anything else: a
//! thread or a hook started ahead of it would not be covered. The hook itself is tested where it
//! lives, in `ssoxy_core::panic`; this reads the one line that matters, as `no_fallback.rs` reads
//! what it must.
use std::fs;
use std::path::Path;

#[test]
fn main_installs_the_hook_before_anything_else() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs");
    let text = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let body = text
        .split_once("fn main() -> std::process::ExitCode {\n")
        .expect("a `fn main`")
        .1;
    let first = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("//"))
        .unwrap();
    assert_eq!(
        first, "ssoxy_core::panic::abort_on_panic(ssoxy_webtools::RENDERER_THREAD);",
        "the first statement of `main`"
    );
}
