//! schema.org items a page describes about itself, from its JSON-LD and its microdata: the
//! products on most store pages, whatever the store, with no site-specific rules.
use dom_query::{Document, NodeRef, Selection};
use serde_json::{Map, Value};
use std::collections::HashSet;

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

/// The page's products, each variant apart: a `ProductGroup`'s variants take what the group says
/// of them all, and a product whose `offers` lists several becomes one product per offer.
pub fn products(doc: &Document) -> Vec<Value> {
    let groups = objects(doc, "ProductGroup");
    let group_of = |p: &Value| {
        groups.iter().find(|g| match g.get("hasVariant") {
            Some(Value::Array(all)) => all.contains(p),
            one => one == Some(p),
        })
    };
    objects(doc, "Product")
        .into_iter()
        .map(|p| {
            // A variant written apart from its group names it in `isVariantOf`.
            match group_of(&p).or_else(|| p.get("isVariantOf")) {
                Some(group) => {
                    let group = group.clone();
                    variant(p, &group)
                }
                None => p,
            }
        })
        .flat_map(apart)
        .collect()
}

/// `p`, a variant of `group`: with the group's name and rating where it sells something and has
/// none, and labeled by its values of the properties the group `variesBy`. A variant sold on
/// another page is only its `url` there, so it gets no name and isn't listed.
fn variant(mut p: Value, group: &Value) -> Value {
    let by: Vec<String> = match group.get("variesBy") {
        Some(by) => strings(by)
            // `https://schema.org/color` is the property `color`.
            .map(|s| s.rsplit(['/', '#']).next().unwrap_or(s).to_owned())
            .collect(),
        None => ["color", "size", "material", "pattern"]
            .map(str::to_owned)
            .to_vec(),
    };
    let Some(o) = p.as_object_mut() else { return p };
    if o.contains_key("offers") {
        for key in ["name", "aggregateRating"] {
            if let Some(v) = group.get(key) {
                o.entry(key).or_insert_with(|| v.clone());
            }
        }
    }
    let options: Vec<_> = by.iter().filter_map(|k| name_of(o.get(k)?)).collect();
    if !options.is_empty() {
        o.insert(VARIANT.into(), options.join(", ").into());
    }
    identify(o);
    p
}

/// `p`, or one product per offer when its `offers` lists several that each say which they are, by
/// a `name`, `sku` or `url` of its own.
fn apart(p: Value) -> Vec<Value> {
    let offers = match p.get("offers") {
        Some(Value::Array(all)) => all,
        // An `AggregateOffer` with its offers.
        Some(o) => match o.get("offers") {
            Some(Value::Array(all)) => all,
            _ => return vec![p],
        },
        None => return vec![p],
    };
    let own = |key: &str| {
        let values: HashSet<_> = offers.iter().filter_map(|o| o.get(key)?.as_str()).collect();
        values.len() == offers.len()
    };
    if offers.len() < 2 || !["name", "sku", "url"].into_iter().any(own) {
        return vec![p];
    }
    let currency = p.get("offers").and_then(|o| o.get("priceCurrency"));
    let one = |offer: &Value| {
        let mut offer = offer.clone();
        if let (Some(o), Some(currency)) = (offer.as_object_mut(), currency) {
            o.entry("priceCurrency").or_insert_with(|| currency.clone());
        }
        let mut p = p.clone();
        if let Some(o) = p.as_object_mut() {
            // The offer's own address and name are the variant's.
            if let Some(url) = offer.get("url") {
                o.insert("url".into(), url.clone());
            }
            if let Some(name) = offer.get("name").and_then(name_of) {
                o.insert(VARIANT.into(), name.into());
            }
            o.insert("offers".into(), offer);
            identify(o);
        }
        p
    };
    offers.iter().map(one).collect()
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
    let all = v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice);
    all.iter().filter_map(Value::as_str)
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
/// item) as a key, nested items as objects. The first value of a repeated property wins.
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
        for name in names.split_whitespace() {
            o.entry(name).or_insert_with(|| value.clone());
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
