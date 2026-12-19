//! `vendored/` holds the copies of the files outside this crate that a build from crates.io
//! embeds, where the repository is not (`build.rs`, ADR 0088): the skill's `SKILL.md`, the docs
//! pages `src/skills.rs` lists as `page!`, and the server's icon. This fails when a copy differs
//! from its original, or one is missing or left over.
//! `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills vendored` rewrites them.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_owned()
}

/// Every vendored file and its original, by the path below `vendored/`.
fn expected() -> Vec<(String, PathBuf)> {
    let root = crate_dir().join("../..");
    let skills = fs::read_to_string(crate_dir().join("src/skills.rs")).unwrap();
    let pages = skills.match_indices("page!(\"").map(|(at, m)| {
        let rest = &skills[at + m.len()..];
        rest[..rest.find('"').unwrap()].to_owned()
    });
    let mut files = vec![
        (
            "SKILL.md".to_owned(),
            root.join("skills/ssoxy-connect/SKILL.md"),
        ),
        ("icon.svg".to_owned(), root.join("docs/web-store/icon.svg")),
    ];
    files.extend(pages.map(|p| {
        (
            format!("docs/{p}"),
            root.join("site/src/content/docs").join(p),
        )
    }));
    files
}

fn on_disk(dir: &Path, base: &Path, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => on_disk(&path, base, out),
            false => {
                out.insert(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/"),
                );
            }
        }
    }
}

#[test]
fn the_vendored_files_are_their_originals() {
    let vendored = crate_dir().join("vendored");
    let expected = expected();
    assert!(expected.len() > 3, "found no page! in src/skills.rs");
    if std::env::var_os("SSOXY_WRITE_SKILLS").is_some() {
        let _ = fs::remove_dir_all(&vendored);
        for (name, original) in &expected {
            let to = vendored.join(name);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(
                &to,
                fs::read_to_string(original).unwrap().replace("\r\n", "\n"),
            )
            .unwrap();
        }
    }
    let mut found = BTreeSet::new();
    on_disk(&vendored, &vendored, &mut found);
    let want: BTreeSet<String> = expected.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(
        found, want,
        "crates/webtools/vendored holds other files than src/ embeds: run \
         `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills vendored`"
    );
    for (name, original) in &expected {
        let have = fs::read_to_string(vendored.join(name))
            .unwrap()
            .replace("\r\n", "\n");
        let text = fs::read_to_string(original).unwrap().replace("\r\n", "\n");
        assert!(
            have == text,
            "crates/webtools/vendored/{name} is out of date: run \
             `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills vendored`"
        );
    }
}
