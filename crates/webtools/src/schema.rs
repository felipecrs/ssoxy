//! schema.org items a page describes about itself, from its JSON-LD and its microdata: the
//! products on most store pages, whatever the store, with no site-specific rules.
use dom_query::{Document, NodeRef, Selection};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Every item of schema.org type `ty` (such as `Product`) on the page, JSON-LD first. Items
/// nested in one already found (a product's related products) are left out.
pub fn objects(doc: &Document, ty: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for script in doc.select("script[type='application/ld+json']").nodes() {
        if let Ok(v) = serde_json::from_str::<Value>(script.text().trim()) {
            walk(&v, ty, &mut out);
        }
    }
    for node in doc.select("[itemscope][itemtype]").nodes() {
        let outer = node
            .ancestors_it(None)
            .any(|a| a.is_element() && is_microdata(&a, ty));
        if is_microdata(node, ty) && !outer {
            out.push(microdata(node));
        }
    }
    out
}

/// Under which [`products`] says which variant a product is, by its options.
pub const VARIANT: &str = "ssoxy:variant";
/// Under which [`products`] tells apart variants that may share a URL.
pub const ID: &str = "ssoxy:id";
/// Set by [`products`] on each row of a product's offers after the first.
pub const LATER: &str = "ssoxy:later";

/// The most offers of one product read apart, far more than are listed: what a page repeats
/// thousands of times would copy its product as often.
const OFFERS: usize = 1000;
/// The longest text a variant takes of its group.
const TAKEN: usize = 1000;

/// The page's products, each variant apart: a `ProductGroup`'s variants take what the group says
/// of them all, and a product whose `offers` lists several becomes one product per offer.
pub fn products(doc: &Document) -> Vec<Value> {
    let groups = objects(doc, "ProductGroup");
    let said: Vec<Group> = groups.iter().map(Group::new).collect();
    // Each variant's group, by the variant as written: searching every group for every product
    // would grow with the square of their number.
    let group_of: HashMap<String, &Group> = groups
        .iter()
        .zip(&said)
        .filter_map(|(g, said)| Some((g.get("hasVariant")?, said)))
        .flat_map(|(all, said)| list(all).iter().map(move |v| (v.to_string(), said)))
        .collect();
    // A variant may name its group by `@id` alone.
    let by_id: HashMap<&str, &Group> = groups
        .iter()
        .zip(&said)
        .filter_map(|(g, said)| Some((g.get("@id")?.as_str()?, said)))
        .collect();
    let found = objects(doc, "Product");
    // The variants written only in the group a product holds in `isVariantOf`, which the walk
    // stops short of.
    let beside: Vec<Value> = (found.iter())
        .filter_map(|p| Some((p, p.get("isVariantOf")?.get("hasVariant")?)))
        .flat_map(|(p, all)| {
            list(all).iter().filter(move |v| {
                // The shown product listed again says nothing that it doesn't.
                let said = v.as_object();
                v.get("offers").is_some()
                    && !said.is_some_and(|o| o.iter().all(|(k, x)| p.get(k) == Some(x)))
            })
        })
        .cloned()
        .collect();
    (found.into_iter().chain(beside))
        .map(|mut p| {
            if let Some(group) = group_of.get(&p.to_string()) {
                return variant(p, group);
            }
            // A variant written apart from its group names it in `isVariantOf`.
            let Some(of) = p.as_object_mut().and_then(|o| o.remove("isVariantOf")) else {
                return p;
            };
            match of
                .get("@id")
                .and_then(Value::as_str)
                .and_then(|id| by_id.get(id))
            {
                Some(group) => variant(p, group),
                None => variant(p, &Group::new(&of)),
            }
        })
        .flat_map(apart)
        .collect()
}

/// What a `ProductGroup` says of all its variants: only what is read of it, cut short, as each
/// variant takes a copy.
struct Group {
    /// The properties it `variesBy`.
    by: Vec<String>,
    /// Its `name` and `aggregateRating`.
    said: Map<String, Value>,
    /// It lists more than one variant, so each needs telling apart.
    several: bool,
}

impl Group {
    fn new(group: &Value) -> Self {
        let by = match group.get("variesBy") {
            Some(by) => strings(by)
                .take(8)
                // `https://schema.org/color` is the property `color`.
                .map(|s| cut(s.rsplit(['/', '#']).next().unwrap_or(s)))
                .collect(),
            None => ["color", "size", "material", "pattern"]
                .map(str::to_owned)
                .to_vec(),
        };
        let mut said = Map::new();
        if let Some(name) = group.get("name").and_then(Value::as_str) {
            said.insert("name".into(), cut(name).into());
        }
        if let Some(v) = group.get("aggregateRating") {
            said.insert("aggregateRating".into(), rating(v));
        }
        let several = group.get("hasVariant").is_some_and(|v| list(v).len() > 1);
        Self { by, said, several }
    }
}

fn cut(s: &str) -> String {
    s.chars().take(TAKEN).collect()
}

/// What is read of an `aggregateRating`, cut short, as a copy per offer or variant takes it.
fn rating(v: &Value) -> Value {
    let read = ["ratingValue", "ratingCount", "reviewCount"]
        .into_iter()
        .filter_map(|k| match list(v).first()?.get(k)? {
            Value::String(s) => Some((k.to_owned(), cut(s).into())),
            v @ Value::Number(_) => Some((k.to_owned(), v.clone())),
            _ => None,
        })
        .collect::<Map<_, _>>();
    read.into()
}

/// A number, or a text short enough for each offer to take a copy.
fn small(v: &Value) -> bool {
    v.is_number() || v.as_str().is_some_and(|s| s.len() <= TAKEN)
}

/// `p`, a variant of `group`: with the group's name and rating where it sells something and has
/// none, and labeled by its values of the properties the group `variesBy`, or else, among
/// several, by a name of its own or its `sku`. A variant sold on another page is only its `url`
/// there, so it gets no name and isn't listed.
fn variant(mut p: Value, group: &Group) -> Value {
    let Some(o) = p.as_object_mut() else { return p };
    if o.contains_key("offers") {
        for (key, v) in &group.said {
            o.entry(key.as_str()).or_insert_with(|| v.clone());
        }
    }
    let options: Vec<_> = (group.by.iter())
        .filter_map(|k| name_of(o.get(k).or_else(|| additional(o, k))?))
        .collect();
    let own = |name: &String| group.said.get("name").and_then(Value::as_str) != Some(name);
    let label = match options.is_empty() {
        false => Some(options.join(", ")),
        true if group.several => (o.get("name").and_then(name_of).filter(own))
            .or_else(|| name_of(o.get("sku").or_else(|| o.get("offers")?.get("sku"))?))
            .map(|s| cut(&s)),
        true => None,
    };
    if let Some(label) = label {
        o.insert(VARIANT.into(), label.into());
    }
    identify(o);
    p
}

/// A property schema.org has no name for, written under `additionalProperty`.
fn additional<'a>(o: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    list(o.get("additionalProperty")?)
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(name))?
        .get("value")
}

/// `p`, or one product per offer when its `offers` lists several, each under a `name` of its own.
/// A `sku` or `url` alone says nothing to a reader.
fn apart(mut p: Value) -> Vec<Value> {
    let offers = match p.get("offers") {
        Some(Value::Array(all)) => all,
        // An `AggregateOffer` with its offers.
        Some(o) => match o.get("offers") {
            Some(Value::Array(all)) => all,
            _ => return vec![p],
        },
        None => return vec![p],
    };
    let names: HashSet<_> = offers
        .iter()
        .filter_map(|o| o.get("name")?.as_str())
        .collect();
    // What each offer's copy of the product takes of it: any other shape stays one product.
    const READ: [&str; 5] = ["@id", "name", "sku", "url", VARIANT];
    if offers.len() < 2
        || names.len() < offers.len()
        || !READ.iter().all(|&k| p.get(k).is_none_or(small))
        // An `AggregateOffer`'s `lowPrice` is the only price of offers that have none.
        || (p.pointer("/offers/lowPrice").is_some()
            && !(offers.iter())
                .all(|o| o.get("price").or_else(|| o.get("priceSpecification")).is_some()))
    {
        return vec![p];
    }
    // Taken out, so that each copy of the product holds only its own offer.
    let Some(mut said) = p.as_object_mut().and_then(|o| o.remove("offers")) else {
        return vec![p];
    };
    let currency = said.get("priceCurrency").filter(|c| small(c)).cloned();
    let offers = said.get_mut("offers").map(Value::take).unwrap_or(said);
    let Value::Array(offers) = offers else {
        return vec![p];
    };
    if let Some(o) = p.as_object_mut() {
        o.retain(|k, v| match k.as_str() {
            "aggregateRating" => {
                *v = rating(v);
                true
            }
            k => READ.contains(&k),
        });
    }
    let one = |(at, mut offer): (usize, Value)| {
        if let (Some(o), Some(currency)) = (offer.as_object_mut(), &currency) {
            o.entry("priceCurrency").or_insert_with(|| currency.clone());
        }
        let mut p = p.clone();
        if let Some(o) = p.as_object_mut() {
            // The offer's own address is the variant's, and its name adds to the variant's options.
            if let Some(url) = offer.get("url") {
                o.insert("url".into(), url.clone());
            }
            if let Some(name) = offer.get("name").and_then(name_of) {
                let label = match o.get(VARIANT).and_then(Value::as_str) {
                    Some(options) => format!("{options}, {name}"),
                    None => name,
                };
                o.insert(VARIANT.into(), label.into());
            }
            o.insert("offers".into(), offer);
            identify(o);
            if at > 0 {
                o.insert(LATER.into(), true.into());
            }
        }
        p
    };
    // shortcut: past `OFFERS` they go uncounted.
    offers
        .into_iter()
        .take(OFFERS)
        .enumerate()
        .map(one)
        .collect()
}

/// Gives a variant an id of its own, from what tells it apart.
fn identify(o: &mut Map<String, Value>) {
    let offer = o.get("offers");
    let said = [
        o.get("sku"),
        offer.and_then(|x| x.get("sku")),
        o.get("url"),
        offer.and_then(|x| x.get("url")),
        o.get(VARIANT),
        o.get("name"),
    ];
    let id: Vec<_> = said
        .iter()
        .map(|v| v.and_then(name_of).unwrap_or_default())
        .collect();
    o.insert(ID.into(), id.join("|").into());
}

/// A value's text: a string or number, the `name` or `value` of an object, the first of a list.
fn name_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Object(o) => o.get("name").or_else(|| o.get("value")).and_then(name_of),
        Value::Array(all) => all.iter().find_map(name_of),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

/// The strings of a value: itself, or those of a list.
fn strings(v: &Value) -> impl Iterator<Item = &str> {
    list(v).iter().filter_map(Value::as_str)
}

/// A value's entries: itself, or those of a list.
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice)
}

/// The entries of the page's schema.org lists (`ItemList`) that are not products: a site's
/// search results, its articles.
pub fn listed(doc: &Document) -> Vec<Value> {
    objects(doc, "ItemList")
        .iter()
        .filter_map(|l| l.get("itemListElement")?.as_array().cloned())
        .flatten()
        .map(|e| match e.get("item") {
            Some(item @ Value::Object(_)) => item.clone(),
            _ => e,
        })
        .filter(|e| !is_type(e.get("@type"), "Product"))
        .collect()
}

fn walk(v: &Value, ty: &str, out: &mut Vec<Value>) {
    match v {
        Value::Object(o) if is_type(o.get("@type"), ty) => out.push(v.clone()),
        Value::Object(o) => o.values().for_each(|v| walk(v, ty, out)),
        Value::Array(all) => all.iter().for_each(|v| walk(v, ty, out)),
        _ => {}
    }
}

/// `"@type": "Product"`, `"https://schema.org/Product"` or a list holding one of those.
fn is_type(t: Option<&Value>, ty: &str) -> bool {
    match t {
        Some(Value::String(s)) => s == ty || s.ends_with(&format!("/{ty}")),
        Some(Value::Array(all)) => all.iter().any(|t| is_type(Some(t), ty)),
        _ => false,
    }
}

fn is_microdata(node: &NodeRef, ty: &str) -> bool {
    node.has_attr("itemscope")
        && node
            .attr("itemtype")
            .is_some_and(|t| t.split_whitespace().any(|t| t.ends_with(&format!("/{ty}"))))
}

/// A microdata item as JSON-LD would write it: each `itemprop` under it (and not under a nested
/// item) as a key, nested items as objects. The first value of a repeated property wins, but a
/// group's `hasVariant` and `variesBy` are lists.
fn microdata(item: &NodeRef) -> Value {
    let mut o = Map::new();
    if let Some(t) = item.attr("itemtype") {
        o.insert("@type".into(), Value::String(t.to_string()));
    }
    for prop in Selection::from(*item).select("[itemprop]").nodes() {
        let owner = prop
            .ancestors_it(None)
            .find(|a| a.is_element() && a.has_attr("itemscope"));
        if owner.is_none_or(|o| o.id != item.id) {
            continue;
        }
        let Some(names) = prop.attr("itemprop") else {
            continue;
        };
        let value = if prop.has_attr("itemscope") {
            microdata(prop)
        } else {
            let attr = match prop.node_name().as_deref() {
                Some("meta") => "content",
                Some("a" | "link" | "area") => "href",
                Some("img" | "audio" | "video" | "source" | "iframe" | "embed") => "src",
                Some("time") => "datetime",
                Some("data" | "meter") => "value",
                _ => "content",
            };
            let v = prop
                .attr(attr)
                .map(|v| v.to_string())
                .unwrap_or_else(|| crate::dom::text(prop));
            Value::String(v)
        };
        // Each name takes a copy of the value, so a page naming one many times, or a nested item
        // under two names at every level, would multiply it.
        let most = if prop.has_attr("itemscope") { 1 } else { 8 };
        for name in names.split_whitespace().take(most) {
            if !matches!(name, "hasVariant" | "variesBy") {
                o.entry(name).or_insert_with(|| value.clone());
            } else if let Value::Array(all) =
                o.entry(name).or_insert_with(|| Value::Array(Vec::new()))
            {
                all.push(value.clone());
            }
        }
    }
    Value::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_json_ld() {
        let doc = Document::from(
            r#"<script type="application/ld+json">{"@context": "https://schema.org", "@graph": [
                 {"@type": "BreadcrumbList"},
                 {"@type": "ItemList", "itemListElement": [
                   {"@type": "ListItem", "item": {"@type": "Product", "name": "A",
                     "isRelatedTo": {"@type": "Product", "name": "nested"}}},
                   {"@type": "ListItem", "item": {"@type": ["Product", "Thing"], "name": "B"}}]}]}
               </script><script type="application/ld+json">not json</script>"#,
        );
        let names: Vec<_> = objects(&doc, "Product")
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["A", "B"]);
        assert!(listed(&doc).is_empty(), "products are not list entries");
    }

    #[test]
    fn reads_list_entries() {
        let doc = Document::from(
            r#"<script type="application/ld+json">{"@type": "ItemList", "itemListElement": [
                 {"@type": "ListItem", "position": 1, "url": "/a", "name": "A"},
                 {"@type": "ListItem", "item": {"@type": "Article", "headline": "B", "url": "/b"}}]}
               </script>"#,
        );
        let got = listed(&doc);
        assert_eq!(got[0]["name"], "A");
        assert_eq!(got[1]["headline"], "B");
    }

    #[test]
    fn an_offers_copy_of_its_product_holds_only_what_is_read() {
        let doc = Document::from(
            r#"<script type="application/ld+json">{"@type": "Product", "name": "A",
                 "description": "long", "review": [{"name": "r"}],
                 "offers": [{"name": "x", "price": 1}, {"name": "y", "price": 2}]}</script>"#,
        );
        let got = products(&doc);
        assert_eq!(got.len(), 2);
        assert!(
            got.iter()
                .all(|p| p.get("description").is_none() && p.get("review").is_none())
        );
    }

    #[test]
    fn microdata_copies_a_value_for_few_names() {
        let doc = Document::from(
            r#"<div itemscope itemtype="https://schema.org/ProductGroup">
                 <div itemprop="hasVariant hasVariant hasVariant" itemscope
                      itemtype="https://schema.org/Product">
                   <div itemprop="a b" itemscope><meta itemprop="c d e f g h i j k" content="x">
                   </div></div></div>"#,
        );
        let got = objects(&doc, "ProductGroup");
        assert_eq!(got[0]["hasVariant"].as_array().unwrap().len(), 1);
        let variant = &got[0]["hasVariant"][0];
        assert!(variant.get("a").is_some() && variant.get("b").is_none());
        assert!(variant["a"].get("j").is_some() && variant["a"].get("k").is_none());
    }

    #[test]
    fn reads_microdata() {
        let doc = Document::from(
            r#"<div itemscope itemtype="https://schema.org/Product">
                 <h1 itemprop="name">Kettle</h1><a itemprop="url" href="/k">k</a>
                 <div itemprop="offers" itemscope itemtype="https://schema.org/Offer">
                   <meta itemprop="price" content="99.90"><meta itemprop="priceCurrency" content="BRL">
                   <span itemprop="name">not the product's name</span>
                 </div></div>"#,
        );
        let got = objects(&doc, "Product");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["name"], "Kettle");
        assert_eq!(got[0]["url"], "/k");
        assert_eq!(got[0]["offers"]["price"], "99.90");
        assert_eq!(got[0]["offers"]["priceCurrency"], "BRL");
    }
}
