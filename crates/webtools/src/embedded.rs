//! Items a page carries as data in one of its own scripts, which its scripts then draw as
//! results: read straight from the HTML, with no rendering, so a page the browser holds back
//! in a background tab reads as well as one in front.
use dom_query::Document;
use regex_automata::{Input, meta::Regex};
use serde_json::Value;

/// The entries of the array at `path` in the data that starts where `pattern` matches in the
/// page's inline scripts: right after the match, a quoted string holds the data as text, or the
/// data follows as it is; either way it starts at its first `{` or `[`, read as [`lenient`]
/// reads it. Every match is tried, and a list with entries wins over an empty one. `None` when
/// no match leads to such an array: the page lacks the data, which is not an empty list.
pub fn items(doc: &Document, pattern: &Regex, path: &str) -> Option<Vec<Value>> {
    let mut cache = pattern.create_cache();
    let mut empty = None;
    for script in doc.select("script:not([src])").nodes() {
        let text = script.text();
        let mut at = 0;
        while let Some(m) = pattern.search_with(&mut cache, &Input::new(&*text).range(at..)) {
            if let Some(Value::Array(all)) = value(&text[m.end()..])
                .as_ref()
                .and_then(|v| crate::sites::lookup(v, path))
            {
                match all.is_empty() {
                    true => empty = Some(Vec::new()),
                    false => return Some(all.clone()),
                }
            }
            // An empty match would find itself again.
            if m.is_empty() {
                break;
            }
            at = m.end();
        }
    }
    empty
}

fn value(rest: &str) -> Option<Value> {
    let rest = rest.trim_start();
    let decoded;
    let text = match rest.starts_with('"') {
        true => {
            // The string alone: what follows it is the script's.
            decoded = serde_json::Deserializer::from_str(rest)
                .into_iter::<String>()
                .next()?
                .ok()?;
            decoded.as_str()
        }
        false => rest,
    };
    let json = lenient(&text[text.find(['{', '['])?..]);
    // The first value: what follows it (`)`, `;`, more data) is the script's.
    serde_json::Deserializer::from_str(&json)
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// JSON as a JavaScript literal may write it: an unquoted key reads as that key; any other bare
/// name (a minified variable, `NaN`, `Infinity`, `-Infinity`, `undefined`) and an `@` reference
/// to a value given elsewhere read as `null`. Strings in single quotes, comments and trailing
/// commas are not read.
fn lenient(js: &str) -> String {
    let mut out = String::with_capacity(js.len());
    let mut chars = js.char_indices().peekable();
    let word = |c: &char| c.is_alphanumeric() || "$_".contains(*c);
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
            '@' => {
                while chars.next_if(|(_, c)| word(c)).is_some() {}
                out.push_str("null");
            }
            // An exponent's `e` belongs to its number.
            c if (c.is_alphabetic() || "$_".contains(c))
                && !out.ends_with(|p: char| p.is_ascii_digit() || p == '.') =>
            {
                let mut end = at + c.len_utf8();
                while let Some((i, c)) = chars.next_if(|(_, c)| word(c)) {
                    end = i + c.len_utf8();
                }
                match &js[at..end] {
                    key if js[end..].trim_start().starts_with(':') => {
                        out.push('"');
                        out.push_str(key);
                        out.push('"');
                    }
                    w @ ("true" | "false" | "null") => out.push_str(w),
                    _ => {
                        // `-Infinity`'s sign goes with it.
                        if out.ends_with('-') {
                            out.pop();
                        }
                        out.push_str("null");
                    }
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
        let js = r#"{"a":u,"b":NaN,"c":@12,"d":"u \"q\" @1 NaN","e":1e5,"f":[true,false,null],"g":-2.5,
            h:-Infinity,$i:{_j:undefined}}"#;
        let v: Value = serde_json::from_str(&lenient(js)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"a": null, "b": null, "c": null, "d": "u \"q\" @1 NaN", "e": 1e5,
                "f": [true, false, null], "g": -2.5, "h": null, "$i": {"_j": null}})
        );
    }

    fn page(scripts: &[String]) -> Document {
        let html: String = scripts
            .iter()
            .map(|s| format!("<script>{s}</script>"))
            .collect();
        Document::from(format!("<script src=\"x.js\"></script>{html}").as_str())
    }

    fn call(json: &str) -> String {
        format!(
            "app.q({})",
            serde_json::to_string(&format!("0:{json}")).unwrap()
        )
    }

    #[test]
    fn finds_the_items_in_a_script() {
        let doc = page(&[
            "var x = 1;".into(),
            call(r#"{"r":{"list":[{"t":"A"},{"t":u}]}}"#),
        ]);
        let q = Regex::new(r"app\.q\(").unwrap();
        assert_eq!(
            items(&doc, &q, "r.list").unwrap(),
            [
                serde_json::json!({"t": "A"}),
                serde_json::json!({"t": null})
            ]
        );
        // No script with the data, no such path, or not an array there: no data at all.
        assert_eq!(items(&doc, &Regex::new("nothing").unwrap(), "r.list"), None);
        assert_eq!(items(&doc, &q, "r.missing"), None);
        assert_eq!(items(&doc, &q, "r"), None);
        // Data that follows as it is, not in a string.
        let doc = page(&[r#"window.state = {r: {list: [{t: "B"}]}};"#.into()]);
        let state = Regex::new(r"window\.state =").unwrap();
        assert_eq!(items(&doc, &state, "r.list").unwrap().len(), 1);
    }

    #[test]
    fn an_empty_list_is_data_but_a_full_one_wins() {
        let q = Regex::new(r"app\.q\(").unwrap();
        let empty = call(r#"{"r":{"list":[]}}"#);
        assert_eq!(
            items(&page(std::slice::from_ref(&empty)), &q, "r.list"),
            Some(vec![])
        );
        // Another call, in the same script or a later one, with the list.
        let full = call(r#"{"r":{"list":[1,2]}}"#);
        for doc in [
            page(&[empty.clone(), full.clone()]),
            page(&[format!("{empty};{full}")]),
        ] {
            assert_eq!(items(&doc, &q, "r.list").unwrap().len(), 2);
        }
    }
}
