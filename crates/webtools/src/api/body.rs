//! The agent's values into the request of an API tool: the URL, the headers and the body. A value is
//! checked as an action's param is (ADR 0019), goes into a URL percent-encoded, and never reaches
//! the scheme or the host, so it can't send the session elsewhere.
use super::recipe::{Fill, Kind, LIST_MAX, Tool, VALUE_MAX};
use crate::failure::{Code, Failure};
use anyhow::{Result, ensure};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use url::Url;

/// A value the agent gave, checked.
#[derive(Clone, Debug, PartialEq)]
pub enum Given {
    Text(String),
    Int(i64),
    Bool(bool),
    List(Vec<String>),
}

/// A request ready to go out: what `ssoxy request` is told. It has no `Debug`: it holds the
/// user's settings and the agent's values, and nothing should print them by accident.
pub struct Prepared {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// `--sapisid-origin`.
    pub sapisid_origin: Option<String>,
    /// Setting values this request holds: scrubbed from anything said of a failure.
    pub secrets: Vec<String>,
}

fn invalid(message: impl Into<String>) -> anyhow::Error {
    Failure::new(Code::InvalidInput, message)
        .agent("Fix the call and try again.")
        .into()
}

/// A value that the user reads as the agent gave it: one plain line, nothing that hides text.
fn plain(what: &str, v: &str, max: usize) -> Result<()> {
    ensure!(!v.trim().is_empty(), "{what} is empty");
    ensure!(
        !v.chars().any(char::is_control),
        "{what} holds a control character"
    );
    ensure!(
        !v.chars().any(crate::sites::hidden),
        "{what} holds a line separator or an invisible character"
    );
    ensure!(v != "." && v != "..", "{what} can't be `.` or `..`");
    ensure!(v.chars().count() <= max, "{what} is over {max} characters");
    Ok(())
}

/// The agent's `args` against the tool's params: each given, no others, each within its type.
pub fn given(tool: &Tool, args: Option<&Map<String, Value>>) -> Result<BTreeMap<String, Given>> {
    let none = Map::new();
    let args = args.unwrap_or(&none);
    for k in args.keys() {
        if !tool.params.contains_key(k) {
            return Err(invalid(format!("this tool takes no param `{k}`")));
        }
    }
    let mut out = BTreeMap::new();
    for (name, p) in &tool.params {
        let Some(v) = args.get(name) else {
            return Err(invalid(format!("missing param `{name}`: {}", p.title)));
        };
        let what = format!("param `{name}`");
        let max = p.max_length.unwrap_or(VALUE_MAX).min(VALUE_MAX);
        let got = match (p.kind, v) {
            (Kind::String, Value::String(s)) => {
                plain(&what, s, max).map(|()| Given::Text(s.clone()))
            }
            (Kind::Integer, Value::Number(n)) => match n.as_i64() {
                Some(i) if p.min.is_none_or(|m| i >= m) && p.max.is_none_or(|m| i <= m) => {
                    Ok(Given::Int(i))
                }
                Some(_) => Err(anyhow::anyhow!(
                    "{what} is outside {:?} to {:?}",
                    p.min,
                    p.max
                )),
                None => Err(anyhow::anyhow!("{what} is no integer")),
            },
            (Kind::Boolean, Value::Bool(b)) => Ok(Given::Bool(*b)),
            (Kind::List, Value::Array(all)) => {
                let most = p.max_items.unwrap_or(LIST_MAX).min(LIST_MAX);
                (|| {
                    ensure!(!all.is_empty(), "{what} is empty");
                    ensure!(all.len() <= most, "{what} has over {most} items");
                    let mut items = Vec::new();
                    for item in all {
                        let Value::String(s) = item else {
                            anyhow::bail!("{what} holds something that is no string");
                        };
                        plain(&format!("an item of {what}"), s, max)?;
                        items.push(s.clone());
                    }
                    Ok(Given::List(items))
                })()
            }
            (kind, _) => Err(anyhow::anyhow!(
                "{what} is {}",
                match kind {
                    Kind::String => "a string",
                    Kind::Integer => "an integer",
                    Kind::Boolean => "a boolean",
                    Kind::List => "a list of strings",
                }
            )),
        };
        out.insert(name.clone(), got.map_err(|e| invalid(format!("{e}")))?);
    }
    Ok(out)
}

/// Where the user sets `name` of `site`, and what it is, as the failure of a call without it says.
fn unset(
    site: &str,
    name: &str,
    settings: &BTreeMap<String, super::Setting>,
    config: &str,
) -> anyhow::Error {
    let about = settings
        .get(name)
        .map_or(String::new(), |s| format!(" {}: {}", s.title, s.about));
    Failure::new(
        Code::InvalidInput,
        format!("the setting `{name}` of `{site}` is not set.{about}"),
    )
    .agent(
        "This is for the user to set: don't look for another value. Tell them what the message \
         says, then call again once they have.",
    )
    .user(format!(
        "put `{name}` under `web` > `settings` > `{site}` in {config}, as \
         {{\"web\": {{\"settings\": {{\"{site}\": {{\"{name}\": \"…\"}}}}}}}}. \
         ssoxy reads it at the next call: nothing restarts."
    ))
    .into()
}

/// The request of `tool`, which belongs to the entry `site`, with `given` and the user's
/// `values` for the entry's settings. `config` names the file in a failure that asks the user for
/// a setting.
pub fn prepare(
    site: &str,
    tool: &Tool,
    settings: &BTreeMap<String, super::Setting>,
    given: &BTreeMap<String, Given>,
    values: &BTreeMap<String, String>,
    config: &str,
) -> Result<Prepared> {
    let req = &tool.request;
    // A value by name: a param or a setting. Settings the request names must be set.
    let mut secrets = Vec::new();
    let mut value = |name: &str, encode: bool| -> Result<String> {
        if let Some(g) = given.get(name) {
            let text = match g {
                Given::Text(s) => s.clone(),
                Given::Int(i) => i.to_string(),
                Given::Bool(b) => b.to_string(),
                Given::List(_) => {
                    return Err(invalid(format!("`{name}` is a list: it goes in the body")));
                }
            };
            return Ok(match encode {
                true => encoded(&text),
                false => text,
            });
        }
        let Some(v) = values.get(name).map(|v| v.trim()).filter(|v| !v.is_empty()) else {
            return Err(unset(site, name, settings, config));
        };
        if v.chars().any(char::is_control) || v.chars().count() > 1000 {
            return Err(Failure::new(
                Code::InvalidInput,
                format!("the setting `{name}` of `{site}` is not one plain line"),
            )
            .user(format!(
                "fix `{name}` under `web` > `settings` > `{site}` in {config}"
            ))
            .into());
        }
        // As it is written and as a URL carries it: an error that quotes the address has the second.
        for form in [v.to_owned(), encoded(v)] {
            if !secrets.contains(&form) {
                secrets.push(form);
            }
        }
        Ok(match encode {
            true => encoded(v),
            false => v.to_owned(),
        })
    };
    let url = fill(&req.url, |n| value(n, true))?;
    let url = Url::parse(&url).map_err(|e| invalid(format!("the address came out wrong: {e}")))?;
    let mut headers = Vec::new();
    for (name, v) in &req.headers {
        let v = fill(v, |n| value(n, false))?;
        ensure!(
            !v.chars().any(char::is_control),
            "header `{name}` holds a control character"
        );
        headers.push((name.clone(), v));
    }
    let body = match &req.json {
        None => None,
        Some(template) => {
            let mut body = template.clone();
            for f in &req.fill {
                let Some(g) = given.get(&f.param) else {
                    return Err(invalid(format!("`fill` names the param `{}`", f.param)));
                };
                apply(&mut body, f, g).map_err(invalid)?;
            }
            if !headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("Content-Type".into(), "application/json".into()));
            }
            Some(body.to_string())
        }
    };
    Ok(Prepared {
        url,
        method: req.method(),
        headers,
        body,
        sapisid_origin: req.sapisid_origin.clone(),
        secrets,
    })
}

/// `text`, percent-encoded as a URL's path or query value: a space is `%20`, never `+`.
fn encoded(text: &str) -> String {
    let e: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    e.replace('+', "%20")
}

/// What `fill` of a tool's `request` puts into `body`: one value at its place, or for a list one
/// element per item onto the array there. The same code runs when the file loads (with a sample
/// value, fill after fill) and at a call, so a place that is there for one is there for the other;
/// a failure says which place is missing and never panics.
pub fn apply(body: &mut Value, fill: &Fill, given: &Given) -> std::result::Result<(), String> {
    match (&fill.each, given) {
        (None, g) => {
            let Some(at) = body.pointer_mut(&fill.at) else {
                return Err(format!(
                    "`fill` at {:?} finds nothing in `json` (after the fills before it): put a \
                     `null` where the value goes",
                    fill.at
                ));
            };
            *at = match g {
                Given::Text(s) => Value::String(s.clone()),
                Given::Int(i) => Value::from(*i),
                Given::Bool(b) => Value::Bool(*b),
                Given::List(all) => Value::Array(all.iter().cloned().map(Value::String).collect()),
            };
        }
        (Some(each), Given::List(items)) => {
            let Some(at) = body.pointer_mut(&fill.at).and_then(Value::as_array_mut) else {
                return Err(format!(
                    "`fill` at {:?} with `each` needs an array there in `json` (after the fills \
                     before it)",
                    fill.at
                ));
            };
            at.extend(items.iter().map(|item| with_item(each, item)));
        }
        (Some(_), _) => return Err("`fill`'s `each` is for a `list` param".to_owned()),
    }
    Ok(())
}

/// `template` with each `{name}` replaced by what `get` says, in one pass: what `get` gives is
/// never read again for a `{name}` of its own, so a value can't name another one.
fn fill(template: &str, mut get: impl FnMut(&str) -> Result<String>) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&get(&rest[open + 1..open + close])?);
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// `each` with every string that is `{item}` replaced by `item`.
fn with_item(each: &Value, item: &str) -> Value {
    match each {
        Value::String(s) if s == "{item}" => Value::String(item.to_owned()),
        Value::Array(all) => Value::Array(all.iter().map(|v| with_item(v, item)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), with_item(v, item)))
                .collect(),
        ),
        other => other.clone(),
    }
}
