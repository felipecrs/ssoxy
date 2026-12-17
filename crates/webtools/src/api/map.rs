//! The answer of the service into the result of an API tool. Only what the recipe's `fields` name
//! gets through: a token, an address or an e-mail the answer holds is never read, so it can't be
//! sent (ADR 0076). What does get through is text read from a service, so each string is made one
//! plain line and cut, as a page's text is (ADR 0019).
use super::recipe::{Field, NESTED_MAX, RESULT_DEFAULT, RESULT_MAX, Tool};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// The longest string of a result.
const TEXT_MAX: usize = 200;
/// The most the items of a result may come to, written as the JSON array of them: an item that
/// would take it past this and every one after it is left out, `more` says so, and so does a
/// warning. A home of 200 devices
/// listed (the most `list_devices` keeps) comes to about 35 KiB, and the state of the 20 devices
/// that `get_device_state` takes, about 15 KiB: this is nearly twice the first. An agent's context
/// is what it protects: more than this would not fit in it with room left.
pub const RESULT_BYTES: usize = 64 * 1024;

/// `answer` as the tool's result: `{"<list>": [...], "<list>_total": n, "more": bool,
/// "warnings": [...]}`, in the names of ADR 0038. A failure when the answer isn't what the
/// mapping reads at all.
pub fn result(tool: &Tool, answer: &Value) -> anyhow::Result<Value> {
    let m = &tool.result;
    let mut warnings = BTreeSet::new();
    let elements: &[Value] = match &m.each {
        None => std::slice::from_ref(answer),
        Some(at) => match answer.pointer(at) {
            Some(Value::Array(all)) => all,
            // The service leaves out an empty list as often as it sends one.
            Some(Value::Null) | None => {
                warnings.insert(format!(
                    "the answer has no list at {at}: the account has none, or the service changed \
                     its answer"
                ));
                &[]
            }
            Some(_) => anyhow::bail!(
                "the answer at {at} is not a list: the service changed its answer, and the tool's \
                 recipe needs an update"
            ),
        },
    };
    let max = m.max.unwrap_or(RESULT_DEFAULT).min(RESULT_MAX);
    let mut items = Vec::new();
    let mut empty = 0usize;
    // The array as it is written: its brackets, each item, a comma between two.
    let mut size = 2usize;
    let mut cut = false;
    for element in elements.iter().take(max) {
        let item = object(&m.fields, element, &mut warnings);
        if item.is_empty() {
            empty += 1;
            continue;
        }
        let item = Value::Object(item);
        let written = item.to_string().len() + usize::from(!items.is_empty());
        if size + written > RESULT_BYTES {
            // Not even the first fits: nothing of the answer can be passed on, which is a change of
            // the service's answer or of the recipe, not a short list.
            anyhow::ensure!(
                !items.is_empty(),
                "an item of the answer comes to over the {} KiB a result may hold: the service \
                 changed its answer, or the tool's recipe maps too much of it",
                RESULT_BYTES / 1024
            );
            cut = true;
            break;
        }
        size += written;
        items.push(item);
    }
    if empty > 0 {
        warnings.insert(format!(
            "{empty} of {} items had none of the mapped fields: the service may have changed its \
             answer",
            elements.len().min(max)
        ));
    }
    if cut {
        warnings.insert(format!(
            "the result was cut at {} KiB: {} of {} items fit",
            RESULT_BYTES / 1024,
            items.len(),
            elements.len().min(max)
        ));
    }
    let list = m.list_name();
    let mut out = Map::new();
    out.insert(list.to_owned(), Value::Array(items));
    out.insert(format!("{list}_total"), json!(elements.len()));
    out.insert("more".into(), json!(elements.len() > max || cut));
    if !warnings.is_empty() {
        out.insert("warnings".into(), json!(warnings));
    }
    Ok(Value::Object(out))
}

/// The object `fields` make of `element`.
fn object(
    fields: &std::collections::BTreeMap<String, Field>,
    element: &Value,
    warnings: &mut BTreeSet<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (name, field) in fields {
        let got = match field {
            Field::Pointer(p) => match probe(element, p) {
                Probe::Got(v) => Some(v),
                Probe::Skipped => {
                    warnings.insert(skipped(name, p));
                    None
                }
                Probe::Missing => None,
            },
            Field::Any(all) => {
                let mut left_out = None;
                let got = all.iter().find_map(|p| match probe(element, p) {
                    Probe::Got(v) => Some(v),
                    Probe::Skipped => {
                        left_out.get_or_insert(p);
                        None
                    }
                    Probe::Missing => None,
                });
                // Only when no pointer of the list gave a value: one that is a message may be
                // the very shape another pointer of the list reads.
                if let (None, Some(p)) = (&got, left_out) {
                    warnings.insert(skipped(name, p));
                }
                got
            }
            Field::Each(n) => {
                let all = match element.pointer(&n.each) {
                    Some(Value::Array(all)) => all.as_slice(),
                    Some(Value::Null) | None => &[],
                    Some(_) => {
                        warnings.insert(format!("field `{name}` at {} is not a list", n.each));
                        &[]
                    }
                };
                // Only what the recipe knows: the rest is counted, never read.
                let kept: Vec<&Value> = all
                    .iter()
                    .filter(|e| match &n.only {
                        Some(only) => (e.pointer(&only.at).and_then(Value::as_str))
                            .is_some_and(|v| only.values.iter().any(|o| o == v)),
                        None => true,
                    })
                    .collect();
                if kept.len() < all.len() {
                    warnings.insert(format!(
                        "some elements of `{name}` were left out: the recipe keeps only the ones \
                         it knows"
                    ));
                }
                let max = n.max.unwrap_or(NESTED_MAX).min(NESTED_MAX);
                if kept.len() > max {
                    warnings.insert(format!("field `{name}` was cut at {max} of {}", kept.len()));
                }
                let nested: Vec<Value> = (kept.into_iter().take(max))
                    .map(|e| object(&n.fields, e, warnings))
                    .filter(|o| !o.is_empty())
                    .map(Value::Object)
                    .collect();
                (!nested.is_empty()).then(|| Value::Array(nested))
            }
        };
        if let Some(v) = got {
            out.insert(name.clone(), v);
        }
    }
    out
}

/// What a pointer finds in an element.
enum Probe {
    /// A string, a number or a boolean.
    Got(Value),
    /// An object or a list, which is never taken: a pointer a place too high would carry the
    /// rest of it, tokens and addresses with it.
    Skipped,
    /// Nothing, or null.
    Missing,
}

fn probe(element: &Value, pointer: &str) -> Probe {
    match element.pointer(pointer) {
        Some(Value::String(s)) => match clean(s) {
            s if s.is_empty() => Probe::Missing,
            s => Probe::Got(Value::String(s)),
        },
        Some(n @ Value::Number(x)) if x.as_f64().is_some_and(f64::is_finite) => {
            Probe::Got(n.clone())
        }
        Some(b @ Value::Bool(_)) => Probe::Got(b.clone()),
        Some(Value::Null) | None => Probe::Missing,
        Some(_) => Probe::Skipped,
    }
}

fn skipped(name: &str, pointer: &str) -> String {
    format!("field `{name}` at {pointer} holds an object or a list, which is left out")
}

/// `text` as one plain line: a control character or a line or paragraph separator is a space, an
/// invisible formatting one goes, and a long one is cut.
fn clean(text: &str) -> String {
    let spaced: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => Some(' '),
            c if crate::sites::hidden(c) => None,
            c => Some(c),
        })
        .collect();
    crate::page::line(&spaced, TEXT_MAX)
}

/// Whether `result` is empty of items, for a check that wants at least one.
pub fn items<'a>(tool: &Tool, result: &'a Value) -> &'a [Value] {
    result[tool.result.list_name()]
        .as_array()
        .map_or(&[], Vec::as_slice)
}
