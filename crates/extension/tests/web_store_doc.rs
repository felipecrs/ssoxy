//! The Chrome Web Store takes at most 1,000 characters in each permission justification, and
//! `docs/web-store.md` holds the text the owner pastes there.

use std::collections::BTreeSet;

const LIMIT: usize = 1000;

#[test]
fn every_permission_justification_fits_the_stores_limit() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/web-store.md"
    ))
    .expect("docs/web-store.md");
    let rows: Vec<_> = doc
        .lines()
        .skip_while(|l| l.trim() != "| Permission | Justification |")
        .skip(2)
        .take_while(|l| l.starts_with('|'))
        .collect();
    assert!(
        rows.len() >= 9,
        "the permission table moved: {} rows",
        rows.len()
    );
    for row in rows {
        let (permission, text) = row.trim_start_matches("| ").split_once(" | ").expect(row);
        let text = text.trim_end_matches(" |");
        let n = text.chars().count();
        assert!(
            n <= LIMIT,
            "{permission}: {n} characters, the limit is {LIMIT}"
        );
    }
}

/// Edge Add-ons refuses a description with a link that doesn't load, such as a placeholder host in
/// a command example, and wants at least 250 characters.
#[test]
fn the_description_links_only_to_the_repository() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/web-store.md"
    ))
    .expect("docs/web-store.md");
    let text = doc
        .split_once("The description goes in")
        .and_then(|(_, rest)| rest.split_once("```text\n"))
        .and_then(|(_, rest)| rest.split_once("```"))
        .expect("the description block")
        .0;
    assert!(text.chars().count() >= 250);
    let links: Vec<_> = text
        .split("http")
        .skip(1)
        .map(|t| {
            t.split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ')'])
        })
        .collect();
    assert!(!links.is_empty());
    for link in links {
        assert_eq!(
            link, "s://github.com/felipecrs/ssoxy",
            "a link Edge may not load"
        );
    }
}

/// The Chrome Web Store's test instructions tab takes 500 characters at most.
#[test]
fn the_test_instructions_fit_the_chrome_tab() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/web-store.md"
    ))
    .expect("docs/web-store.md");
    let text = doc
        .split_once("Test instructions, in the Chrome Web Store")
        .and_then(|(_, rest)| rest.split_once("```text\n"))
        .and_then(|(_, rest)| rest.split_once("```"))
        .expect("the test instructions block")
        .0
        .trim();
    assert!(
        text.chars().count() <= 500,
        "{} characters",
        text.chars().count()
    );
}

/// The docs page a security reviewer reads has one table row per permission the manifest asks for,
/// no more and no fewer, and says there are none of the keys below.
#[test]
fn the_permissions_page_matches_the_manifest() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../extension/manifest.json")).unwrap();
    let page = include_str!("../../../site/src/content/docs/concepts/extension-permissions.md");
    let rows: BTreeSet<_> = page
        .lines()
        .filter_map(|l| Some(l.strip_prefix("| `")?.split_once('`')?.0))
        .collect();
    let asked: BTreeSet<_> = ["permissions", "optional_host_permissions"]
        .iter()
        .flat_map(|key| manifest[*key].as_array().unwrap())
        .map(|permission| permission.as_str().unwrap())
        .collect();
    assert_eq!(rows, asked);
    for key in [
        "host_permissions",
        "optional_permissions",
        "content_scripts",
        "externally_connectable",
    ] {
        assert!(
            manifest.get(key).is_none(),
            "the page says there is no {key}"
        );
    }
}
