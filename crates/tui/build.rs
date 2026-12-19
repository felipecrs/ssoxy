//! Puts the config file's JSON Schema where `src/fields.rs` includes it. A checkout has it at
//! `schema/config.schema.json`, outside the crate, and a crate downloaded from crates.io has only
//! the copy in `vendored/`, which `tests/vendored.rs` keeps equal (ADR 0086).
use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let checkout = manifest.join("../../crates/tui/build.rs").exists();
    let schema = match checkout {
        true => manifest.join("../../schema/config.schema.json"),
        false => manifest.join("vendored/config.schema.json"),
    };
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", schema.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("config.schema.json");
    fs::copy(&schema, &out).unwrap_or_else(|e| panic!("{}: {e}", schema.display()));
}
