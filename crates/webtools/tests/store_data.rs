//! What a saved store page says of its products and its links, read as `fetch` reads it.
use ssoxy_webtools::items;
use ssoxy_webtools::page::Page;
use ssoxy_webtools::sites;

fn page(url: &str, file: &str) -> Page {
    let path = format!("{}/tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
    Page::from_html(url, std::fs::read_to_string(path).unwrap())
}

/// The products of the page at `url`, saved as `file`, as `fetch` lists them.
fn products(url: &str, file: &str) -> Vec<items::Product> {
    let (found, _) = sites::described(&page(url, file));
    items::products(found, "store", Default::default()).0
}

#[test]
fn reviews_count_every_rating_not_only_the_written_ones() {
    let got = products(
        "https://www.mercadolivre.com.br/kit-protoboard-400-pontos/p/MLB32057414",
        "mercadolivre-product.html",
    );
    assert_eq!(got[0].reviews, Some(494));
}
