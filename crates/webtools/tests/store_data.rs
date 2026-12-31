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
        // A bundle deal keeps its own page, with every item of the bundle.
        let bundle = url.contains("/BundleDeals2?productIds=1005007129568085:");
        assert!(url.ends_with(".html") || bundle, "{url}");
        assert!(
            !url.contains("pdp_npi") && !url.contains("utparam-url"),
            "{url}"
        );
    }
    assert!(got.iter().any(|u| u.contains("/BundleDeals2?")), "{got:?}");

    let got = links(page("https://www.amazon.com.br/s?k=ssd", "amazon.html"));
    let products: Vec<_> = got.iter().filter(|u| u.contains("/dp/")).collect();
    assert!(products.len() > 5, "{got:?}");
    for url in products {
        let asin = url
            .strip_prefix("https://www.amazon.com.br/dp/")
            .unwrap_or(url);
        // A fragment, as `#customerReviews`, stays.
        let asin = asin.split('#').next().unwrap();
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
            // `wid` picks the listing.
            "https://www.mercadolivre.com.br/outro-kit-protoboard/p/MLB1000000002#wid=MLB1000000003&sid=recos",
            // Another site's link stays as it is.
            "https://example.com/guide?zip_code=00000000#section",
        ]
    );
}

/// Only what tracks leaves a link: every parameter that changes what opens stays.
#[test]
fn a_store_link_keeps_what_opens() {
    let sites = Sites::built_in().unwrap();
    // A link and what it becomes; `""` for one that stays as it is.
    let amazon = [
        (
            "/b/ref=nav_cs/000-0000000-0000000?ie=UTF8&node=16243780011",
            "/b?ie=UTF8&node=16243780011",
        ),
        (
            "/gp/help/customer/display.html/ref=footer/000-0000000-0000000?nodeId=201909000",
            "/gp/help/customer/display.html?nodeId=201909000",
        ),
        (
            "/s/ref=sr_pg_2/000-0000000-0000000?k=ssd&page=2",
            "/s?k=ssd&page=2",
        ),
        ("/s?keywords=ssd", ""),
        ("/dp/B000000001?smid=A1SELLER&psc=1", ""),
        (
            "/dp/B000000001/ref=dp_olp_NEW?ie=UTF8&condition=new&aod=1",
            "/dp/B000000001?ie=UTF8&condition=new&aod=1",
        ),
        (
            "/Nome/dp/B000000001/ref=sr_1_1?keywords=ssd&dib=x&m=A1SELLER",
            "/dp/B000000001?m=A1SELLER",
        ),
        (
            "/Nome/dp/B000000001/ref=pd_x/000-0000000-0000000#customerReviews",
            "/dp/B000000001#customerReviews",
        ),
        (
            "/gp/product/B000000001/ref=ox_sc?smid=A1SELLER",
            "/gp/product/B000000001?smid=A1SELLER",
        ),
        (
            "/sspa/click?ie=UTF8&spc=abc&url=%2FNome%2Fdp%2FB000000002%2Fref%3Dsr_1%3Fpsc%3D1",
            "/dp/B000000002",
        ),
        ("/sspa/click?url=%2Fdp%2FB000000002%3Fsmid%3DA1SELLER", ""),
        (
            "/product-reviews/B000000001/ref=cm_cr?filterByStar=five_star&pf_rd_p=x",
            "/product-reviews/B000000001?filterByStar=five_star",
        ),
    ];
    let aliexpress = [
        (
            "/item/100.html?algo_pvid=a&pdp_ext_f=%7B%22sku_id%22%3A%2212%22%7D&pdp_npi=b",
            "/item/100.html?pdp_ext_f=%7B%22sku_id%22%3A%2212%22%7D",
        ),
        (
            "/item/101.html?algo_pvid=a&pdp_ext_f=%7B%22order%22%3A%222%22%7D",
            "/item/101.html",
        ),
        ("/item/101.html?sellerAdminSeq=9&couponId=7", ""),
        ("/item/101.html#nav-specification", ""),
        (
            "/ssr/300000512/BundleDeals2?productIds=111:1,222:2&utparam-url=x&pvid=y",
            "/ssr/300000512/BundleDeals2?productIds=111:1,222:2",
        ),
        ("/?returnUrl=https://www.aliexpress.com/item/123.html", ""),
        (
            "/send.htm?sellerId=5&itemUrl=//www.aliexpress.com/item/123.html",
            "",
        ),
    ];
    let mercadolivre = [
        (
            "/kit/p/MLB1#polycard_client=x&wid=MLB9&reco_id=z",
            "/kit/p/MLB1#wid=MLB9",
        ),
        ("/kit/p/MLB1#reco_backend=x", "/kit/p/MLB1"),
        (
            "/p/MLB1?tracking_id=a&ad_click_id=b&ad_domain=c&ad_position=1&item_id=MLB2#position=2&search_layout=stack&wid=MLB3",
            "/p/MLB1?item_id=MLB2#wid=MLB3",
        ),
        // The postal code is the user's own, so it goes though the map then opens without it.
        (
            "/p/MLB1?zip_code=00000000&device_id_variant=y&item_id=MLB2",
            "/p/MLB1?item_id=MLB2",
        ),
    ];
    for (site, links) in [
        ("https://www.amazon.com.br", &amazon[..]),
        ("https://pt.aliexpress.com", &aliexpress[..]),
        ("https://www.mercadolivre.com.br", &mercadolivre[..]),
    ] {
        let clean = sites
            .owner(&url::Url::parse(site).unwrap())
            .unwrap()
            .cleaner();
        for &(from, to) in links {
            let from = url::Url::parse(&format!("{site}{from}")).unwrap();
            let got = clean(&from).unwrap_or_else(|| from.to_string());
            let want = match to {
                "" => from.to_string(),
                to => format!("{site}{to}"),
            };
            assert_eq!(got, want, "{from}");
        }
    }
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
    // A `sku` or `url` alone says nothing either.
    for offers in [
        r#"[{"price": 10}, {"price": 12}]"#,
        r#"[{"sku": "1", "price": 10}, {"sku": "2", "price": 12}]"#,
        r#"[{"url": "/a", "price": 10}, {"url": "/b", "price": 12}]"#,
    ] {
        assert_eq!(variants(&listed(offers)), [(None, Some(10.0), None, url)]);
    }
}

/// The products of a page whose data is `json`, as `fetch` lists them.
fn read(json: &str) -> Vec<items::Product> {
    let url = "https://store.example/coat";
    let html = format!(r#"<script type="application/ld+json">{json}</script>"#);
    let (found, _) = sites::described(&Page::from_html(url, html));
    items::products(found, "store", Default::default()).0
}

#[test]
fn a_variant_with_no_option_values_is_told_apart_by_its_sku() {
    let labels = |json: &str| {
        let got = read(json);
        got.into_iter().map(|p| p.variant).collect::<Vec<_>>()
    };
    let are = |l: [&str; 2]| l.map(|s| Some(s.to_owned()));
    // A shared name of their own tells them apart no better than the group's.
    let listed = r#"{"@type": "ProductGroup", "name": "Coat", "variesBy": "color", "hasVariant": [
        {"@type": "Product", "name": "Coat with hood", "sku": "C1", "offers": {"price": 10}},
        {"@type": "Product", "name": "Coat with hood", "offers": {"price": 11, "sku": "C2"}}]}"#;
    assert_eq!(labels(listed), are(["C1", "C2"]));
    // The group lists none: its variants name it by `@id`.
    let apart = r##"[{"@type": "ProductGroup", "@id": "#g", "name": "Coat"},
        {"@type": "Product", "sku": "C1", "isVariantOf": {"@id": "#g"}, "offers": {"price": 10}},
        {"@type": "Product", "sku": "C2", "isVariantOf": {"@id": "#g"}, "offers": {"price": 11}}]"##;
    assert_eq!(labels(apart), are(["C1", "C2"]));
    // With no SKU either, the title is all there is.
    let bare = r#"{"@type": "ProductGroup", "name": "Coat", "hasVariant": [
        {"@type": "Product", "name": "Coat with belt", "offers": {"price": 10}}]}"#;
    assert_eq!(labels(bare), [None]);
}

#[test]
fn a_variants_offers_keep_its_options() {
    let variant = |color: &str| {
        format!(
            r#"{{"@type": "Product", "color": "{color}", "offers": [
                 {{"name": "Standard", "price": 10}}, {{"name": "Express", "price": 12}}]}}"#
        )
    };
    let group = format!(
        r#"{{"@type": "ProductGroup", "name": "Coat", "variesBy": "color",
             "hasVariant": [{}, {}]}}"#,
        variant("Blue"),
        variant("Red")
    );
    let got = read(&group);
    let labels: Vec<_> = got.iter().filter_map(|p| p.variant.as_deref()).collect();
    assert_eq!(
        labels,
        [
            "Blue, Standard",
            "Blue, Express",
            "Red, Standard",
            "Red, Express"
        ]
    );
}

#[test]
fn the_shown_variant_described_again_is_listed_once() {
    let got = read(
        r#"[{"@type": "Product", "name": "Coat", "offers": {"price": 10}},
            {"@type": "ProductGroup", "name": "Coat", "variesBy": "size", "hasVariant": [
              {"@type": "Product", "size": "S", "offers": {"price": 10}},
              {"@type": "Product", "size": "M", "offers": {"price": 11}}]}]"#,
    );
    let labels: Vec<_> = got.iter().map(|p| p.variant.as_deref()).collect();
    assert_eq!(labels, [Some("S"), Some("M")]);
}

#[test]
fn a_microdata_groups_variants_are_each_a_product() {
    let variant = |size: &str, price: &str| {
        format!(
            r#"<div itemprop="hasVariant" itemscope itemtype="https://schema.org/Product">
                 <meta itemprop="size" content="{size}"><meta itemprop="color" content="Red">
                 <div itemprop="offers" itemscope itemtype="https://schema.org/Offer">
                   <meta itemprop="price" content="{price}"></div></div>"#
        )
    };
    let html = format!(
        r#"<div itemscope itemtype="https://schema.org/ProductGroup">
             <h1 itemprop="name">Coat</h1>
             <link itemprop="variesBy" href="https://schema.org/size">
             <link itemprop="variesBy" href="https://schema.org/color">{}{}{}</div>"#,
        variant("S", "10"),
        variant("M", "11"),
        variant("L", "12")
    );
    let (found, _) = sites::described(&Page::from_html("https://store.example/coat", html));
    let got = items::products(found, "store", Default::default()).0;
    let labels: Vec<_> = got.iter().filter_map(|p| p.variant.as_deref()).collect();
    assert_eq!(labels, ["S, Red", "M, Red", "L, Red"]);
}

#[test]
fn a_group_written_inside_or_beside_its_variant() {
    let labels = |json: &str| {
        let got = read(json);
        got.iter()
            .map(|p| (p.variant.clone().unwrap_or_default(), p.price))
            .collect::<Vec<_>>()
    };
    let row = |label: &str, price: f64| (label.to_owned(), Some(price));
    // The shown product holds its group, and the group the other variants.
    assert_eq!(
        labels(
            r#"{"@type": "Product", "name": "Coat", "size": "S", "offers": {"price": 10},
                "isVariantOf": {"@type": "ProductGroup", "variesBy": "size", "hasVariant": [
                  {"@type": "Product", "name": "Coat", "size": "M", "offers": {"price": 11}},
                  {"@type": "Product", "name": "Coat", "size": "L", "offers": {"price": 12}}]}}"#
        ),
        [row("S", 10.0), row("M", 11.0), row("L", 12.0)]
    );
    // The group also lists the shown product, without its address.
    assert_eq!(
        labels(
            r#"{"@type": "Product", "name": "Coat", "size": "S", "url": "/coat?s",
                "offers": {"price": 10},
                "isVariantOf": {"@type": "ProductGroup", "variesBy": "size", "hasVariant": [
                  {"@type": "Product", "name": "Coat", "size": "S", "offers": {"price": 10}},
                  {"@type": "Product", "name": "Coat", "size": "M", "offers": {"price": 11}}]}}"#
        ),
        [row("S", 10.0), row("M", 11.0)]
    );
    // The group is named by `@id`, and varies by a property of its own.
    assert_eq!(
        labels(
            r##"[{"@type": "ProductGroup", "@id": "#g", "name": "Plug", "variesBy": "plug"},
                 {"@type": "Product", "isVariantOf": {"@id": "#g"}, "offers": {"price": 10},
                  "additionalProperty": [{"name": "plug", "value": "EU"}]},
                 {"@type": "Product", "isVariantOf": {"@id": "#g"}, "offers": {"price": 12},
                  "additionalProperty": {"name": "plug", "value": "UK"}}]"##
        ),
        [row("EU", 10.0), row("UK", 12.0)]
    );
}

#[test]
fn splitting_loses_no_product() {
    let titles = |json: &str| {
        let got = read(json);
        got.into_iter().map(|p| p.title).collect::<Vec<_>>()
    };
    // Beside a warranty or an accessory that splits, at the same address.
    let warranty = r#"{"@type": "Product", "name": "Warranty", "offers": [
        {"name": "1 year", "price": 5}, {"name": "2 years", "price": 8}]}"#;
    let accessory = r#"{"@type": "ProductGroup", "name": "Stand", "variesBy": "color",
        "hasVariant": [{"@type": "Product", "color": "Black", "offers": {"price": 3}}]}"#;
    let main = r#"{"@type": "Product", "name": "TV", "offers": {"price": 900}}"#;
    for (other, name) in [(warranty, "Warranty"), (accessory, "Stand")] {
        let got = titles(&format!("[{other}, {main}]"));
        assert!(got.contains(&"TV".to_owned()), "{got:?}");
        assert!(got.contains(&name.to_owned()), "{got:?}");
    }
    // More variants than are kept leave room for the other products, whether they are offers,
    // offers with addresses of their own, or a group's.
    let entries = |one: &dyn Fn(usize) -> String| (0..150).map(one).collect::<Vec<_>>().join(",");
    let offers = format!(
        r#"{{"@type": "Product", "name": "Cable", "offers": [{}]}}"#,
        entries(&|i| format!(r#"{{"name": "{i}", "price": 10}}"#))
    );
    let linked = format!(
        r#"{{"@type": "Product", "name": "Cable", "offers": [{}]}}"#,
        entries(&|i| format!(r#"{{"name": "{i}", "price": 10, "url": "/cable?{i}"}}"#))
    );
    let group = format!(
        r#"{{"@type": "ProductGroup", "name": "Cable", "variesBy": "size", "hasVariant": [{}]}}"#,
        entries(&|i| format!(
            r#"{{"@type": "Product", "size": "{i}", "offers": {{"price": 10}}}}"#
        ))
    );
    for many in [offers, linked, group] {
        let got = titles(&format!("[{many}, {main}]"));
        assert_eq!(got.len(), items::ITEMS_MAX);
        assert_eq!(got[..2], ["Cable", "TV"]);
    }
}

#[test]
fn splitting_loses_no_price() {
    // A variant with no offers doesn't stand in for the priced product.
    let got = read(
        r#"[{"@type": "Product", "name": "TV", "offers": {"price": 900}},
            {"@type": "ProductGroup", "name": "TV", "variesBy": "size", "hasVariant": [
              {"@type": "Product", "name": "TV", "size": "55"}]}]"#,
    );
    assert!(got.iter().any(|p| p.price == Some(900.0)), "{got:?}");
    // Named offers with no price of their own stay one product, at the `lowPrice`.
    let got = read(
        r#"{"@type": "Product", "name": "TV", "offers": {"@type": "AggregateOffer",
              "lowPrice": 900, "offers": [{"name": "Black"}, {"name": "White"}]}}"#,
    );
    let prices: Vec<_> = got.iter().map(|p| p.price).collect();
    assert_eq!(prices, [Some(900.0)]);
}

/// What a hostile page repeats thousands of times is read without copying it all for each.
#[test]
fn a_page_repeating_variants_copies_little_for_each() {
    let entries = |one: &dyn Fn(usize) -> String| (0..4000).map(one).collect::<Vec<_>>().join(",");
    let described = |json: String| {
        let html = format!(r#"<script type="application/ld+json">{json}</script>"#);
        sites::described(&Page::from_html("https://store.example/coat", html)).0
    };
    // Each variant takes the group's name cut short.
    let got = described(format!(
        r#"{{"@type": "ProductGroup", "name": "{}", "hasVariant": [{}]}}"#,
        "n".repeat(100_000),
        entries(&|i| format!(
            r#"{{"@type": "Product", "size": "{i}", "offers": {{"price": 10}}}}"#
        ))
    ));
    assert_eq!((got.len(), got[0]["title"].len()), (4000, 1000));
    // A product's offers are read only so far.
    let got = described(format!(
        r#"{{"@type": "Product", "name": "Coat", "offers": [{}]}}"#,
        entries(&|i| format!(r#"{{"name": "{i}", "price": 10}}"#))
    ));
    assert_eq!(got.len(), 1000);
}
