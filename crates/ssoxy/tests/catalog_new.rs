//! `ssoxy web catalog new` and `check --saved` through the real binary, with no browser: the
//! saved page is read from the user's catalog, and a bad address stops before any page loads.
use serde_json::Value;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

const ENTRY: &str = r#"{
  "entries": [{
    "id": "mine", "name": "Mine", "kind": "shop",
    "test": { "query": "mouse", "min": 2, "fields": ["title", "url"] },
    "url": "https://mine.example/search?q={query}",
    "each": "li.card",
    "fields": { "title": "h3", "url": { "css": "a[href]", "attr": "href" } }
  }]
}"#;

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(["web", "catalog"])
        .args(args)
        .args(["--ask", "never", "--notify", "never"])
        .env("SSOXY_HOME", home)
        .env("SSOXY_CONFIG", home.join("config.jsonc"))
        .env("SSOXY_NO_OPEN", "1")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

fn json(out: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}: {stdout}{}", String::from_utf8_lossy(&out.stderr)))
}

fn home(page: Option<&str>) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.jsonc"), "{}").unwrap();
    let catalog = home.path().join("catalog");
    std::fs::create_dir_all(catalog.join("fixtures")).unwrap();
    std::fs::write(catalog.join("mine.jsonc"), ENTRY).unwrap();
    if let Some(html) = page {
        std::fs::write(catalog.join("fixtures").join("mine.html"), html).unwrap();
    }
    home
}

const GOOD: &str = r#"<ul><li class="card"><h3>A</h3><a href="/a">a</a></li><li class="card"><h3>B</h3><a href="/b">b</a></li><li class="card"><h3>C</h3><a href="/c">c</a></li></ul>"#;

#[test]
fn a_saved_page_that_meets_the_case_works() {
    let home = home(Some(GOOD));
    let out = run(home.path(), &["check", "--saved", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert_eq!(v["data"]["sites"][0]["site"], "mine");
    assert_eq!(v["data"]["sites"][0]["status"], "works");
    assert_eq!(v["data"]["method"], "saved page");
}

#[test]
fn a_saved_page_without_the_results_is_broken() {
    let home = home(Some("<ul><li>nothing</li></ul>"));
    let out = run(home.path(), &["check", "mine", "--saved", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(json(&out)["data"]["sites"][0]["status"], "broken");
}

#[test]
fn an_entry_with_no_saved_page_is_a_usage_error() {
    let home = home(None);
    for args in [["check", "--saved", "--json"], ["check", "mine", "--saved"]] {
        let out = run(home.path(), &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn an_address_without_the_query_stops_before_a_page_loads() {
    let home = home(None);
    let out = run(
        home.path(),
        &[
            "new",
            "https://shop.example/search?q=keyboard",
            "--query",
            "mouse",
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "invalid_input");
}

#[test]
fn yes_and_dry_run_are_not_given_together() {
    let home = home(None);
    let out = run(
        home.path(),
        &[
            "new",
            "https://shop.example/s?q=a",
            "--query",
            "a",
            "--dry-run",
            "--yes",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
}
