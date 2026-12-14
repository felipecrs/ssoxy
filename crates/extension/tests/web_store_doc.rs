//! The Chrome Web Store takes at most 1,000 characters in each permission justification, and
//! `docs/web-store.md` holds the text the owner pastes there.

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
        rows.len() >= 8,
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
