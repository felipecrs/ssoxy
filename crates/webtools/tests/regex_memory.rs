//! What a site file's `matches` take in memory: compiled, after searching a hostile page, and
//! after searching from several threads, counted by the allocator. Not run by default:
//!
//! ```sh
//! cargo test --release -p ssoxy-webtools --test regex_memory -- --ignored --nocapture
//! ```
//!
//! It uses only the public API, so the same file measures an older commit too.

use ssoxy_webtools::page::Page;
use ssoxy_webtools::sites::{Kind, Sites};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator, only counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = NOW.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(n, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        if size > l.size() {
            let n = NOW.fetch_add(size - l.size(), Relaxed) + size - l.size();
            PEAK.fetch_max(n, Relaxed);
        } else {
            NOW.fetch_sub(l.size() - size, Relaxed);
        }
        unsafe { System.realloc(p, l, size) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1e6
}

/// A file of `count` search sites, each reading its title with `matches`.
fn file(count: usize, matches: &str) -> String {
    let sites: Vec<String> = (0..count)
        .map(|i| {
            format!(
                r#"{{"id": "s{i}", "name": "S", "kind": "search", "items": "li",
                    "url": "https://s{i}.example/?q={{query}}",
                    "fields": {{"title": {{"select": "a", "matches": {}}}}}}}"#,
                serde_json::to_string(matches).unwrap()
            )
        })
        .collect();
    format!(r#"{{"sites": [{}]}}"#, sites.join(","))
}

/// A file of one search site with `count` fields, each reading its text with `matches`.
fn fields(count: usize, matches: &str) -> String {
    let fields: Vec<String> = (0..count)
        .map(|i| {
            let m = serde_json::to_string(matches).unwrap();
            format!(r#""f{i}": {{"select": "a", "matches": {m}}}"#)
        })
        .collect();
    format!(
        r#"{{"sites": [{{"id": "s", "name": "S", "kind": "search", "items": "li",
            "url": "https://s.example/?q={{query}}", "fields": {{{}}}}}]}}"#,
        fields.join(",")
    )
}

/// A results page whose items' text is `text`.
fn page(items: usize, text: &str) -> Page {
    let li = format!("<li><a href=\"/r\">{text}</a></li>");
    Page::from_html(
        "https://s.example/",
        format!("<ul>{}</ul>", li.repeat(items)),
    )
}

/// Reads `page` with every site of `sites` on `threads` threads at once.
fn read_all(sites: &Sites, page: &Page, threads: usize) {
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                for s in sites.of(Kind::Search) {
                    let _ = std::hint::black_box(s.read(page, "q"));
                }
            });
        }
    });
}

#[test]
#[ignore]
fn regex_memory() {
    // 48 KB that matches both hostile rules, so the search fills its capture tables.
    let hostile = page(1, &format!("abcd{0}abc{0}", "x".repeat(8000)).repeat(3));
    let ordinary = page(50, "Notebook Gamer 15 polegadas R$ 4.299,90");
    let rules: &[(&str, &str, &Page)] = &[
        ("(a)(b)(c)(d)(?-u:x){8000}", "hostile", &hostile),
        ("(?s)(.*)(a)(b)(c)(?-u:x){8000}", "hostile", &hostile),
        (r"(\w+)\s(\w+)", "ordinary", &ordinary),
        (r"^(?:Avaliado com|Rated) .*?\. (.+)", "ordinary", &ordinary),
    ];
    println!(
        "rule | file | page | compiled | peak, 1 thread | kept after | peak, 9 threads | kept after 9 threads | read time"
    );
    for (rule, kind, page) in rules {
        for (shape, text) in [
            ("64 sites", file(64, rule)),
            ("1 site, 64 fields", fields(64, rule)),
        ] {
            let base = NOW.load(Relaxed);
            let sites = Sites::parse(&text).unwrap();
            let compiled = NOW.load(Relaxed) - base;
            PEAK.store(NOW.load(Relaxed), Relaxed);
            let start = Instant::now();
            read_all(&sites, page, 1);
            let took = start.elapsed();
            let peak = PEAK.load(Relaxed) - base;
            let kept = NOW.load(Relaxed) - base;
            PEAK.store(NOW.load(Relaxed), Relaxed);
            read_all(&sites, page, 9);
            let peak9 = PEAK.load(Relaxed) - base;
            let kept9 = NOW.load(Relaxed) - base;
            println!(
                "`{rule}` ×64 | {shape} | {kind} | {:.1} MB | {:.1} MB | {:.1} MB | {:.1} MB | {:.1} MB | {took:.2?}",
                mb(compiled),
                mb(peak),
                mb(kept),
                mb(peak9),
                mb(kept9)
            );
        }
    }
    // The built-in sites, on their own fixtures' kind of page.
    let base = NOW.load(Relaxed);
    let built_in = Sites::built_in().unwrap();
    println!("built-ins compiled: {:.1} MB", mb(NOW.load(Relaxed) - base));
    drop(built_in);
}
