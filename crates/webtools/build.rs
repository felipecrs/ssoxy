//! Puts the files the crate embeds from outside its folder where `src/` includes them: the skill's
//! `SKILL.md`, the docs pages it is made from, and the server's icon. A checkout has them at the
//! repository's root, where the pages are the ones `src/skills.rs` lists as `page!`; a crate
//! downloaded from crates.io has only the copies in `vendored/`, which `tests/vendored.rs` keeps
//! equal to the originals (ADR 0088). Each file has its original at `source`, and its copy at the
//! same path under OUT_DIR.
use std::path::{Path, PathBuf};
use std::{env, fs};

/// Where a vendored file has its original, relative to the repository's root.
fn source(vendored: &str) -> String {
    match vendored {
        "SKILL.md" => "skills/ssoxy-connect/SKILL.md".to_owned(),
        "icon.svg" => "docs/web-store/icon.svg".to_owned(),
        page => format!(
            "site/src/content/docs/{}",
            page.strip_prefix("docs/").unwrap()
        ),
    }
}

fn files(dir: &Path, base: &Path, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files(&path, base, out),
            false => out.push(
                path.strip_prefix(base)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/"),
            ),
        }
    }
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../..");
    let checkout = manifest.join("../../crates/webtools/build.rs").exists();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    let vendored = manifest.join("vendored");
    let mut names = Vec::new();
    match checkout {
        // Read the list from `src/`, so that a page just added there builds before it has a copy.
        true => {
            let skills = manifest.join("src/skills.rs");
            println!("cargo:rerun-if-changed={}", skills.display());
            let text = fs::read_to_string(skills).unwrap();
            names.extend(["SKILL.md".to_owned(), "icon.svg".to_owned()]);
            for (at, m) in text.match_indices("page!(\"") {
                let rest = &text[at + m.len()..];
                names.push(format!("docs/{}", &rest[..rest.find('"').unwrap()]));
            }
        }
        false => files(&vendored, &vendored, &mut names),
    }
    for name in names {
        let from = match checkout {
            true => root.join(source(&name)),
            false => vendored.join(&name),
        };
        println!("cargo:rerun-if-changed={}", from.display());
        let to = out.join(&name);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(&from, &to).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
    }
}
