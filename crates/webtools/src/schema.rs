//! schema.org items a page describes about itself, from its JSON-LD and its microdata: the
//! products on most store pages, whatever the store, with no site-specific rules.
use dom_query::{Document, NodeRef, Selection};
use serde_json::{Map, Value};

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
