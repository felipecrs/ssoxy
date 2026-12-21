//! `vendored/config.schema.json` is what a build from crates.io embeds, where `schema/` is not
//! (`build.rs`, ADR 0088). It is a copy of the schema that `ssoxy-core`'s tests keep equal to the
//! config's structs. `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-tui vendored` rewrites it, after
//! `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema` rewrote the original.
use std::fs;
use std::path::Path;

#[test]
fn the_vendored_schema_is_the_schema() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = root.join("../../schema/config.schema.json");
    let copy = root.join("vendored/config.schema.json");
    let text = fs::read_to_string(&source).unwrap().replace("\r\n", "\n");
    if std::env::var_os("SSOXY_WRITE_SCHEMA").is_some() {
        fs::write(&copy, &text).unwrap();
    }
    let have = fs::read_to_string(&copy).unwrap().replace("\r\n", "\n");
    assert!(
        have == text,
        "crates/tui/vendored/config.schema.json is out of date: run \
         `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-tui vendored`"
    );
}
