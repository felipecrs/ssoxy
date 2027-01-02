//! Items a page carries as data in one of its own scripts, which its scripts then draw as
//! results: read straight from the HTML, with no rendering, so a page the browser holds back
//! in a background tab reads as well as one in front.
use dom_query::Document;
use regex_automata::{Input, meta::Regex};
use serde_json::Value;

/// The data that starts where `pattern` matches in the page's inline scripts and holds an array
/// at the JSON Pointer `path`, the page's entries: right after the match, a quoted string holds the data as text (from
/// its first `{` or `[`), or the data follows as it is (a `{` or `[`), read as [`lenient`] reads
/// it. Each match reads one value, never the rest of the script. Every match is tried, and a list
/// with entries wins over an empty one. [`Unread::Missing`] when no match leads to such an array:
/// the page lacks the data (or holds it where it can't be read), which is not an empty list.
/// Reading stops after [`BUDGET`] bytes over every match, with [`Unread::TooLong`].
pub fn data(doc: &Document, pattern: &Regex, path: &str) -> Result<Value, Unread> {
    let mut cache = pattern.create_cache();
    let mut empty = Err(Unread::Missing);
    let mut left = BUDGET;
    for script in doc.select("script:not([src])").nodes() {
        let text = script.text();
        let mut at = 0;
        while let Some(m) = pattern.search_with(&mut cache, &Input::new(&*text).range(at..)) {
            let rest = &text[m.end()..];
            let mut read = 0;
            // Up, not down: cut short of a character, the budget would never run out.
            let got = value(&rest[..rest.ceil_char_boundary(left)], &mut read);
            left = left.saturating_sub(read);
            if let Some(Value::Array(all)) =
                got.as_ref().and_then(|v| crate::sites::lookup(v, path))
            {
                match all.is_empty() {
                    true => empty = got.ok_or(Unread::Missing),
                    false => return got.ok_or(Unread::Missing),
                }
            }
            // A list with entries may lie past what was read: an empty one is no answer.
            if left == 0 {
                return Err(Unread::TooLong);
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

/// The data an attribute `attr` of an element `css` matches holds as JSON (as Astro's
/// `astro-island` keeps its props), with an array at the JSON Pointer `path`: as [`data`] does
/// for scripts, a list with entries wins over an empty one.
pub fn attribute(doc: &Document, css: &str, attr: &str, path: &str) -> Result<Value, Unread> {
    let mut empty = Err(Unread::Missing);
    let nodes = doc
        .try_select(css)
        .map_or_else(Vec::new, |s| s.nodes().to_vec());
    for node in nodes {
        let Some(got) = node
            .attr(attr)
            .and_then(|v| serde_json::from_str::<Value>(&v).ok())
        else {
            continue;
        };
        match crate::sites::lookup(&got, path).and_then(Value::as_array) {
            Some(all) if !all.is_empty() => return Ok(got),
            Some(_) => empty = Ok(got),
            None => {}
        }
    }
    empty
}

/// The object at the JSON Pointer `path` in the JSON that an element `css` matches holds, in its
/// attribute `attr`, or else as its text.
pub fn object(doc: &Document, css: &str, attr: Option<&str>, path: &str) -> Option<Value> {
    let selected = doc.try_select(css)?;
    selected.nodes().iter().find_map(|node| {
        let raw = match attr {
            Some(attr) => node.attr(attr)?,
            None => node.text(),
        };
        let got: Value = serde_json::from_str(&raw).ok()?;
        crate::sites::lookup(&got, path)
            .filter(|v| v.is_object())
            .cloned()
    })
}

/// Why a page's scripts gave no list.
#[derive(Debug, PartialEq, Eq)]
pub enum Unread {
    /// No match led to the list.
    Missing,
    /// Reading stopped after [`BUDGET`] bytes.
    TooLong,
}

/// How many bytes of script reading a page's data may go through, over every match of its
/// pattern: with a pattern that matches often before data that overlaps or never closes, each
/// match could otherwise read to the end of the script. Mercado Livre's whole page is under 1 MB.
pub const BUDGET: usize = 8 << 20;

/// The value `rest` starts with, adding to `read` the bytes reading it went through.
fn value(rest: &str, read: &mut usize) -> Option<Value> {
    let data = rest.trim_start();
    *read += rest.len() - data.len();
    let decoded;
    let text = match data.starts_with('"') {
        true => {
            // The string alone, to its closing quote: what follows it is the script's, and a
            // string JSON can't read (`"\x3C"`) costs no more than its length.
            let mut escaped = false;
            let end = data.bytes().skip(1).position(|b| {
                let close = b == b'"' && !escaped;
                escaped = b == b'\\' && !escaped;
                close
            });
            *read += end.map_or(data.len(), |e| e + 2);
            decoded = serde_json::from_str::<String>(&data[..end? + 2]).ok()?;
            &decoded[decoded.find(['{', '['])?..]
        }
        // Right after the match: looking further would read the rest of the script, once for
        // each match.
        false if data.starts_with(['{', '[']) => data,
        false => return None,
    };
    let (json, scanned) = lenient(text);
    *read += scanned;
    serde_json::from_str(&json).ok()
}

/// The value `js` starts with, as JSON, as a JavaScript literal may write it, and how many
/// bytes of `js` it took. An unquoted key, a name or a number, reads as that key; any other bare
/// name (a minified variable, `NaN`, `Infinity`, `-Infinity`, `undefined`) and an `@` reference
/// to a value given elsewhere read as `null`; `.5`, `5.` and `+1` read as numbers. It ends where
/// the value's brackets close. Not read: strings in single quotes, escapes JSON lacks (`\x41`,
/// `\'`), hex numbers (`0x1F`), BigInts (`1n`), `5.e3`, `1_000`, `- Infinity` with a space,
/// sums (`1+2`), calls such as `new Date()`, comments and trailing commas; one of them anywhere
/// makes the whole value unreadable. A number key keeps its spelling: `{1e3: 1}` reads as key `"1e3"`, not `"1000"`.
fn lenient(js: &str) -> (String, usize) {
    let mut out = String::new();
    let mut chars = js.char_indices().peekable();
    let word = |c: &char| c.is_alphanumeric() || "$_.".contains(*c);
    let key = |end: usize| js[end..].trim_start().starts_with(':');
    let mut depth = 0usize;
    while let Some((at, c)) = chars.next() {
        match c {
            '{' | '[' => {
                depth += 1;
                out.push(c);
            }
            '}' | ']' => {
                out.push(c);
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (out, at + 1);
                }
            }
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
            // A number's own `+` (`+1`, `1e+5`); a sum's stays, and doesn't read.
            '+' if out.ends_with(['e', 'E']) || out.trim_end().ends_with(['[', ',', ':']) => {}
            c if word(&c) => {
                let mut end = at + c.len_utf8();
                while let Some((i, c)) = chars.next_if(|(_, c)| word(c)) {
                    end = i + c.len_utf8();
                }
                match &js[at..end] {
                    // A name or a number, as minifiers write keys.
                    token if key(end) => {
                        out.extend(['"'].into_iter().chain(token.chars()).chain(['"']))
                    }
                    w @ ("true" | "false" | "null") => out.push_str(w),
                    number if c.is_ascii_digit() || c == '.' => {
                        if c == '.' {
                            out.push('0');
                        }
                        out.push_str(number);
                        if number.ends_with('.') {
                            out.push('0');
                        }
                    }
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
    (out, js.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_js_literal_as_json() {
        let js = r#"{"a":u,"b":NaN,"c":@12,"d":"u \"q\" @1 NaN","e":1e5,"f":[true,false,null],"g":-2.5,
            h:-Infinity,$i:{_j:undefined},200:"ok",7:[1,2],k:[.5,5.,+1,1e+2,-1e-2,a.b,1E+2]}); more(script);"#;
        let (json, read) = lenient(js);
        assert_eq!(&js[read..], "); more(script);");
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"a": null, "b": null, "c": null, "d": "u \"q\" @1 NaN", "e": 1e5,
                "f": [true, false, null], "g": -2.5, "h": null, "$i": {"_j": null}, "200": "ok",
                "7": [1, 2], "k": [0.5, 5.0, 1, 1e2, -1e-2, null, 1e2]})
        );
    }

    fn page(scripts: &[String]) -> Document {
        let html: String = scripts
            .iter()
            .map(|s| format!("<script>{s}</script>"))
            .collect();
        Document::from(format!("<script src=\"x.js\"></script>{html}").as_str())
    }

    /// The entries [`data`] finds.
    fn items(doc: &Document, pattern: &Regex, path: &str) -> Result<Vec<Value>, Unread> {
        let data = data(doc, pattern, path)?;
        let list = crate::sites::lookup(&data, path).and_then(Value::as_array);
        Ok(list.cloned().unwrap_or_default())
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
            items(&doc, &q, "/r/list").unwrap(),
            [
                serde_json::json!({"t": "A"}),
                serde_json::json!({"t": null})
            ]
        );
        // No script with the data, no such path, or not an array there: no data at all.
        let missing = Err(Unread::Missing);
        assert_eq!(
            items(&doc, &Regex::new("nothing").unwrap(), "/r/list"),
            missing
        );
        assert_eq!(items(&doc, &q, "/r/missing"), missing);
        assert_eq!(items(&doc, &q, "/r"), missing);
        // Data that follows as it is, not in a string; not data that comes later.
        let doc = page(&[r#"window.state = {r: {list: [{t: "B"}]}};"#.into()]);
        let state = Regex::new(r"window\.state =").unwrap();
        assert_eq!(items(&doc, &state, "/r/list").unwrap().len(), 1);
        let later = page(&[r#"window.state = make({r: {list: [{t: "B"}]}});"#.into()]);
        assert_eq!(items(&later, &state, "/r/list"), missing);
        // A sum isn't a number.
        for sum in ["[1+2]", "[1+.5]"] {
            let doc = page(&[format!("window.state = {{r: {{list: {sum}}}}};")]);
            assert_eq!(items(&doc, &state, "/r/list"), missing, "{sum}");
        }
    }

    #[test]
    fn many_matches_in_a_large_script_read_quickly() {
        // A match every few bytes: each match reads one value, never the rest of the script,
        // and values that overlap or never close stop at the page's budget.
        let nested = format!("{}1{}", r#"{"items":"#.repeat(20_000), "}".repeat(20_000));
        // Each case takes under 2 s in a debug build on a desktop, and up to 6 s on a busy CI
        // runner; reading the rest of the script at every match would take minutes.
        let limit = match std::env::var_os("CI") {
            Some(_) => std::time::Duration::from_secs(20),
            None => std::time::Duration::from_secs(5),
        };
        for (script, pattern) in [
            ("a=1;".repeat(250_000), "a="),
            (r#""items":{"x":[1]},"#.repeat(60_000), r#""items":"#),
            (nested, r#""items":"#),
            ("x[".repeat(100_000), "x"),
            (" ".repeat(200_000), r"\s"),
            (r#"\""#.repeat(100_000), r"\\"),
        ] {
            let doc = page(&[script]);
            let start = std::time::Instant::now();
            assert!(items(&doc, &Regex::new(pattern).unwrap(), "/list").is_err());
            let took = start.elapsed();
            assert!(took < limit, "{pattern}: {took:?}");
        }
    }

    #[test]
    fn a_string_json_cant_read_costs_only_its_length() {
        // Each `"\x3C…"` before the data is unreadable, and short: the data after it still reads.
        let calls = format!(
            "{}var s = \"{}\";app.q({{\"r\":{{\"list\":[1,2]}}}})",
            r#"app.q("\x3Cb>");"#.repeat(30),
            "s".repeat(400_000)
        );
        let q = Regex::new(r"app\.q\(").unwrap();
        assert_eq!(items(&page(&[calls]), &q, "/r/list").unwrap().len(), 2);
    }

    #[test]
    fn reading_past_the_budget_is_not_an_empty_list() {
        // An empty list first, then data that never closes, read until the budget runs out.
        let script = format!(
            "{};{}",
            call(r#"{"r":{"list":[]}}"#),
            "app.q([".repeat(BUDGET / 8)
        );
        let q = Regex::new(r"app\.q\(").unwrap();
        assert_eq!(items(&page(&[script]), &q, "/r/list"), Err(Unread::TooLong));
        // The budget running out inside a character, whichever byte it falls on.
        for pad in ["", " "] {
            let script = format!(
                "app.q({pad}{{\"r\":{{\"list\":[]}}}});app.q([{}",
                "é".repeat(BUDGET / 2)
            );
            let got = items(&page(&[script]), &q, "/r/list");
            assert_eq!(got, Err(Unread::TooLong), "{pad:?}");
        }
    }

    #[test]
    fn an_empty_list_is_data_but_a_full_one_wins() {
        let q = Regex::new(r"app\.q\(").unwrap();
        let empty = call(r#"{"r":{"list":[]}}"#);
        assert_eq!(
            items(&page(std::slice::from_ref(&empty)), &q, "/r/list"),
            Ok(vec![])
        );
        // Another call, in the same script or a later one, with the list.
        let full = call(r#"{"r":{"list":[1,2]}}"#);
        for doc in [
            page(&[empty.clone(), full.clone()]),
            page(&[format!("{empty};{full}")]),
        ] {
            assert_eq!(items(&doc, &q, "/r/list").unwrap().len(), 2);
        }
    }
}
