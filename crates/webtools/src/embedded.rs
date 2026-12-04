//! Items a page carries as data in one of its own scripts, which its scripts then draw as
//! results: read straight from the HTML, with no rendering, so a page the browser holds back
//! in a background tab reads as well as one in front.
use dom_query::Document;
use regex_automata::{Input, meta::Regex};
use serde_json::Value;

/// The entries of the array at `path` in the first value `pattern` finds in the page's inline
/// scripts: its first group, or else the whole match. A JS string literal there holds the
/// value as text; the value starts at its first `{` or `[`, read as [`lenient`] reads it.
/// `None` when no script holds such an array: the page lacks the data, which is not the same
/// as an empty list.
pub fn items(doc: &Document, pattern: &Regex, path: &str) -> Option<Vec<Value>> {
    let (mut cache, mut caps) = (pattern.create_cache(), pattern.create_captures());
    for script in doc.select("script:not([src])").nodes() {
        let text = script.text();
        pattern.search_captures_with(&mut cache, &Input::new(&*text), &mut caps);
        let Some(m) = caps
            .get_group(1)
            .or_else(|| caps.get_match().map(|m| m.span()))
        else {
            continue;
        };
        if let Some(Value::Array(all)) = value(&text[m.range()])
            .as_ref()
            .and_then(|v| crate::sites::lookup(v, path))
        {
            return Some(all.clone());
        }
    }
    None
}

fn value(found: &str) -> Option<Value> {
    let decoded;
    let text = match found.starts_with('"') {
        true => {
            decoded = serde_json::from_str::<String>(found).ok()?;
            decoded.as_str()
        }
        false => found,
    };
    let json = lenient(&text[text.find(['{', '['])?..]);
    // The first value: what follows it (`)`, `;`, more data) is the script's.
    serde_json::Deserializer::from_str(&json)
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// A JavaScript literal as JSON: a bare word other than `true`, `false` and `null` (a minified
/// variable, `NaN`, `undefined`) and an `@` reference to a value given elsewhere read as `null`.
fn lenient(js: &str) -> String {
    let mut out = String::with_capacity(js.len());
    let mut chars = js.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some((_, c)) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next().map(|(_, c)| c)),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '@' | '$' | '_' => {
                while chars
                    .next_if(|(_, c)| c.is_alphanumeric() || "$_".contains(*c))
                    .is_some()
                {}
                out.push_str("null");
            }
            // An exponent's `e` belongs to its number.
            c if c.is_alphabetic() && !out.ends_with(|p: char| p.is_ascii_digit() || p == '.') => {
                let mut end = at + c.len_utf8();
                while let Some((i, c)) =
                    chars.next_if(|(_, c)| c.is_alphanumeric() || "$_".contains(*c))
                {
                    end = i + c.len_utf8();
                }
                match &js[at..end] {
                    w @ ("true" | "false" | "null") => out.push_str(w),
                    _ => out.push_str("null"),
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_js_literal_as_json() {
        let js = r#"{"a":u,"b":NaN,"c":@12,"d":"u \"q\" @1 NaN","e":1e5,"f":[true,false,null],"g":-2.5}"#;
        let v: Value = serde_json::from_str(&lenient(js)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"a": null, "b": null, "c": null, "d": "u \"q\" @1 NaN", "e": 1e5,
                "f": [true, false, null], "g": -2.5})
        );
    }

    #[test]
    fn finds_the_items_in_a_script() {
        let payload = serde_json::to_string(r#"0:{"r":{"list":[{"t":"A"},{"t":u}]}}"#).unwrap();
        let html = format!(
            "<script src=\"x.js\"></script><script>var x = 1;</script>\
             <script>app.q({payload})</script>"
        );
        let doc = Document::from(html.as_str());
        let one = Regex::new(r#"app\.q\(("(?:[^"\\]|\\.)*")\)"#).unwrap();
        let got = items(&doc, &one, "r.list");
        assert_eq!(
            got.unwrap(),
            [
                serde_json::json!({"t": "A"}),
                serde_json::json!({"t": null})
            ]
        );
        // No script with the data, no such path, or not an array there: no data at all.
        let none = Regex::new("nothing").unwrap();
        assert_eq!(items(&doc, &none, "r.list"), None);
        assert_eq!(items(&doc, &one, "r.missing"), None);
        assert_eq!(items(&doc, &one, "r"), None);
    }

    #[test]
    fn an_empty_list_is_data() {
        let payload = serde_json::to_string(r#"0:{"r":{"list":[]}}"#).unwrap();
        let doc = Document::from(format!("<script>app.q({payload})</script>").as_str());
        let one = Regex::new(r#"app\.q\(("(?:[^"\\]|\\.)*")\)"#).unwrap();
        assert_eq!(items(&doc, &one, "r.list"), Some(vec![]));
    }
}
