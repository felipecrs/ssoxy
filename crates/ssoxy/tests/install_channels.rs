//! The install channels (ADR 0088) each name the release's targets, repository and signer in a
//! file of their own: the install scripts, the npm package, the binstall metadata and the MCP
//! Registry name. This fails when one drifts from the release workflow or from SECURITY.md.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn read(path: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

/// What follows each `marker` in `text`, up to the first character that `keep` refuses.
fn after(text: &str, marker: &str, keep: fn(char) -> bool) -> BTreeSet<String> {
    text.match_indices(marker)
        .map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            rest[..rest.find(|c| !keep(c)).unwrap_or(rest.len())].to_string()
        })
        .collect()
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// The targets of the release workflow's `build` matrix.
fn release_targets() -> BTreeSet<String> {
    after(&read(".github/workflows/ci.yaml"), ", target: ", word)
}

#[test]
fn the_release_builds_the_six_targets_the_channels_serve() {
    let expected: BTreeSet<String> = [
        "aarch64-apple-darwin",
        "aarch64-pc-windows-msvc",
        "aarch64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
    ]
    .map(String::from)
    .into();
    assert_eq!(
        release_targets(),
        expected,
        "the build matrix of .github/workflows/ci.yaml changed"
    );

    // The npm package builds a platform package per target.
    assert_eq!(
        after(&read("packaging/npm/build.mjs"), "target: '", word),
        expected
    );
    // The scripts put the target together from the CPU and the OS, so the OS part must be in it.
    let sh = read("site/public/install.sh");
    assert!(sh.contains("os=unknown-linux-gnu") && sh.contains("os=apple-darwin"));
    assert!(sh.contains("arch=x86_64") && sh.contains("arch=aarch64"));
    let ps1 = read("site/public/install.ps1");
    assert!(
        ps1.contains("$arch-pc-windows-msvc")
            && ps1.contains("'x86_64'")
            && ps1.contains("'aarch64'")
    );
}

#[test]
fn binstall_takes_a_zip_for_windows_and_a_tarball_for_the_rest() {
    let manifest = read("crates/ssoxy/Cargo.toml");
    assert!(manifest.contains(r#"pkg-url = "{ repo }/releases/download/v{ version }/{ name }-{ target }.{ archive-format }""#));
    assert!(manifest.contains(r#"pkg-fmt = "tgz""#));
    let zipped = after(&manifest, "[package.metadata.binstall.overrides.", |c| {
        c != ']'
    });
    let windows: BTreeSet<String> = release_targets()
        .into_iter()
        .filter(|t| t.contains("windows"))
        .collect();
    assert_eq!(
        zipped, windows,
        "each Windows target, and only those, overrides pkg-fmt with zip"
    );
    assert_eq!(
        manifest.matches(r#"pkg-fmt = "zip""#).count(),
        windows.len()
    );
    // The archives are named and packed as the manifest says (the `build` job, "Package the binary").
    let ci = read(".github/workflows/ci.yaml");
    assert!(
        ci.contains(r#"asset="ssoxy-${{ matrix.target }}""#)
            && ci.contains("${asset}.zip")
            && ci.contains("${asset}.tar.gz")
    );
}

#[test]
fn the_scripts_and_the_security_notes_name_the_same_signer_and_repository() {
    let pins = |text: &str| after(text, "ps1_", |c| c.is_ascii_alphanumeric());
    let security = pins(&read("SECURITY.md"));
    assert_eq!(security.len(), 1, "SECURITY.md names one packslip signer");
    assert_eq!(pins(&read("site/public/install.sh")), security);
    assert_eq!(pins(&read("site/public/install.ps1")), security);

    let repository = read("Cargo.toml");
    let repository = after(&repository, "repository = \"https://github.com/", |c| {
        c != '"'
    });
    assert_eq!(repository.len(), 1);
    assert_eq!(
        after(&read("site/public/install.sh"), "repo=", |c| c != '\n'),
        repository
    );
    assert_eq!(
        after(&read("site/public/install.ps1"), "$repo = '", |c| c != '\''),
        repository
    );
}

#[test]
fn the_mcp_registry_name_is_the_same_in_the_npm_package_and_the_crate_readme() {
    let npm = after(
        &read("packaging/npm/ssoxy/package.json"),
        "\"mcpName\": \"",
        |c| c != '"',
    );
    let readme = after(&read("crates/ssoxy/README.md"), "`mcp-name: ", |c| c != '`');
    assert_eq!(npm.len(), 1);
    assert_eq!(npm, readme);
    assert_eq!(
        after(
            &read("packaging/mcp-registry/server.json"),
            "\"name\": \"",
            |c| c != '"'
        )
        .into_iter()
        .next(),
        npm.into_iter().next()
    );
}

#[test]
fn the_crates_name_each_other_through_the_workspace_pin_that_the_release_stamps() {
    // crates.io refuses a dependency with no version, and the release stamps that of the root's
    // `[workspace.dependencies]`; a path in a crate's own `[dependencies]` would not get one.
    let root = read("Cargo.toml");
    let pins = root.split("[workspace.dependencies]").nth(1).unwrap();
    let pins = &pins[..pins.find("\n[").unwrap_or(pins.len())];
    let published: Vec<&str> = pins.lines().filter(|l| l.starts_with("ssoxy-")).collect();
    assert_eq!(published.len(), 10, "{pins}");
    for line in &published {
        assert!(line.contains("version = \"=0.0.0-development\""), "{line}");
    }
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let manifest = read(&format!("crates/{name}/Cargo.toml"));
        for section in ["[dependencies]", "[build-dependencies]"] {
            let Some((_, rest)) = manifest.split_once(&format!("\n{section}\n")) else {
                continue;
            };
            let body = &rest[..rest.find("\n[").unwrap_or(rest.len())];
            assert!(
                !body.contains("path ="),
                "crates/{name}/Cargo.toml: a path in {section}; name the crate with `workspace = true`"
            );
        }
    }
}
