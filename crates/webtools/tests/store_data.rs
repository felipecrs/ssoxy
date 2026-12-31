//! What a saved store page says of its products and its links, read as `fetch` reads it.
use ssoxy_webtools::items;
use ssoxy_webtools::markdown::{self, Extract};
use ssoxy_webtools::page::Page;
use ssoxy_webtools::sites::{self, Sites};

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

/// The addresses of the links of `page`, as `fetch` writes them.
fn links(page: Page) -> Vec<String> {
    let sites = Sites::built_in().unwrap();
    let clean = sites.owner(&page.url).unwrap().cleaner();
    let doc = markdown::convert_cleaned(&page.html, &page.url, Extract::Page, &[], &clean);
    let after = doc.markdown.split("](").skip(1);
    after
        .map(|l| l.split([')', ' ']).next().unwrap().to_owned())
        .collect()
}

#[test]
fn a_store_pages_links_lose_their_tracking() {
    let got = links(page(
        "https://pt.aliexpress.com/w/wholesale-ssd.html",
        "aliexpress.html",
    ));
    assert!(got.len() > 5, "{got:?}");
    for url in &got {
        assert!(url.ends_with(".html"), "{url}");
    }
    // A bundle deal's card opens the item's page.
    assert!(got.contains(&"https://www.aliexpress.com/item/1005007129568085.html".to_owned()));

    let got = links(page("https://www.amazon.com.br/s?k=ssd", "amazon.html"));
    let products: Vec<_> = got.iter().filter(|u| u.contains("/dp/")).collect();
    assert!(products.len() > 5, "{got:?}");
    for url in products {
        let asin = url
            .strip_prefix("https://www.amazon.com.br/dp/")
            .unwrap_or(url);
        assert_eq!(asin.len(), 10, "{url}");
    }
    assert!(!got.iter().any(|u| u.contains("dib=")), "{got:?}");

    let got = links(page(
        "https://www.mercadolivre.com.br/kit-protoboard-400-pontos/p/MLB32057414",
        "mercadolivre-product.html",
    ));
    assert_eq!(
        got,
        [
            "https://envios.mercadolivre.com.br/shipping/agencies-map/pick-up?item_id=MLB1000000001&quantity=1",
            "https://www.mercadolivre.com.br/noindex/catalog/reviews/MLB32057414?noIndex=true&modal=true",
            "https://www.mercadolivre.com.br/outro-kit-protoboard/p/MLB1000000002",
            // Another site's link stays as it is.
            "https://example.com/guide?zip_code=00000000#section",
        ]
    );
}

#[test]
fn a_links_variant_and_a_session_id_in_its_path() {
    let html = r#"<a href="/item/100.html?algo_pvid=a&pdp_ext_f=%7B%22sku_id%22%3A%2212%22%7D&pdp_npi=b">A</a>
        <a href="/item/101.html?algo_pvid=a&pdp_ext_f=%7B%22order%22%3A%222%22%7D">B</a>"#;
    let got = links(Page::from_html(
        "https://pt.aliexpress.com/item/99.html",
        html,
    ));
    assert_eq!(
        got,
        [
            "https://pt.aliexpress.com/item/100.html?pdp_ext_f=%7B%22sku_id%22%3A%2212%22%7D",
            "https://pt.aliexpress.com/item/101.html",
        ]
    );

    let html = r#"<a href="/Nome-Do-Produto/dp/B000000001/ref=pd_x/000-0000000-0000000?psc=1">A</a>
        <a href="/product-reviews/B000000001/ref=cm_cr/000-0000000-0000000?pf_rd_p=x">B</a>
        <a href="/sspa/click?ie=UTF8&spc=abc&url=%2FNome%2Fdp%2FB000000002%2Fref%3Dsr_1">C</a>"#;
    let got = links(Page::from_html(
        "https://www.amazon.com.br/dp/B000000000",
        html,
    ));
    assert_eq!(
        got,
        [
            "https://www.amazon.com.br/dp/B000000001",
            "https://www.amazon.com.br/product-reviews/B000000001",
            "https://www.amazon.com.br/dp/B000000002",
        ]
    );
}

/// A product's variant, price, availability and URL.
type Variant<'a> = (Option<&'a str>, Option<f64>, Option<&'a str>, &'a str);

fn variants(found: &[items::Product]) -> Vec<Variant<'_>> {
    found
        .iter()
        .map(|p| {
            let availability = p.availability.as_deref();
            (p.variant.as_deref(), p.price, availability, p.url.as_str())
        })
        .collect()
}

#[test]
fn a_product_groups_variants_are_each_a_product() {
    let url = "https://store.example/coat";
    let got = products(url, "product-variants.html");
    assert_eq!(
        variants(&got),
        [
            (
                Some("small, Green"),
                Some(39.99),
                Some("InStock"),
                "https://store.example/coat?size=small&color=green"
            ),
            // Variants the page picks by script share its URL, and stay apart.
            (Some("small, light blue"), Some(39.99), Some("InStock"), url),
            (
                Some("large, light blue"),
                Some(49.99),
                Some("BackOrder"),
                url
            ),
        ]
    );
    // What the group says of them all.
    assert!(
        got.iter()
            .all(|p| p.rating == Some(4.5) && p.reviews == Some(12))
    );
}

#[test]
fn a_products_offers_that_say_which_they_are_are_each_a_product() {
    let url = "https://store.example/adapter";
    let listed = |offers: &str| {
        let html = format!(
            r#"<script type="application/ld+json">{{"@type": "Product", "name": "Adapter",
                 "url": "{url}", "offers": {offers}}}</script>"#
        );
        let (found, _) = sites::described(&Page::from_html(url, html));
        items::products(found, "store", Default::default()).0
    };
    let got = listed(
        r#"{"@type": "AggregateOffer", "priceCurrency": "BRL", "lowPrice": 10, "offers": [
             {"name": "UK plug", "price": 10, "availability": "https://schema.org/InStock"},
             {"name": "EU plug", "price": 12, "url": "/adapter?plug=eu",
              "availability": "https://schema.org/OutOfStock"}]}"#,
    );
    assert_eq!(
        variants(&got),
        [
            (Some("UK plug"), Some(10.0), Some("InStock"), url),
            (
                Some("EU plug"),
                Some(12.0),
                Some("OutOfStock"),
                "https://store.example/adapter?plug=eu"
            ),
        ]
    );
    assert!(got.iter().all(|p| p.currency.as_deref() == Some("BRL")));
    // Offers that don't say what tells them apart, as two prices of one product, are one product.
    let got = listed(r#"[{"price": 10}, {"price": 12}]"#);
    assert_eq!(variants(&got), [(None, Some(10.0), None, url)]);
}
