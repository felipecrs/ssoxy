//! The config file's fields, read from its JSON Schema (`schema/config.schema.json`, which a test
//! of `ssoxy-core` keeps equal to the structs), so a key added to the config shows in the Settings
//! tab without a line here (ADR 0052). Only what the dashboard must never show is named: a site's
//! `env` and `command`, and the `settings` of API tools (ADR 0076).
use serde_json::{Map, Value};
use std::sync::OnceLock;

const SCHEMA: &str = include_str!(concat!(env!("OUT_DIR"), "/config.schema.json"));

/// Keys the dashboard never draws or edits: their values are secrets or commands (AGENTS.md). An
/// API tool's setting may be a token.
const HIDDEN: &[&str] = &["env", "command", "settings"];

/// The keys the dashboard shows and does not change with a key press, and where the person does: a
/// list or a map of the file, or something that must never be drawn. Every field of the schema is a
/// row that a press changes or one of these, and a test fails on a field that is neither, so that a
/// key added to the config names itself as a gap here, never silently missing from the tab.
pub const READ_ONLY: &[(&str, &str)] = &[
    ("allow", "the Sites tab (`a`, `x`)"),
    ("limits", "the file: no command widens them"),
    ("points-value", "the file"),
    ("login-cookie", "the file"),
    (
        "env",
        "the file: it holds a command's variables, which can be secrets",
    ),
    ("command", "the file: it is what the shim runs"),
    (
        "web.settings",
        "the file: it holds what API tools need, such as a key",
    ),
    (
        "web.extensions",
        "the file: each folder runs in ssoxy's own browser, where it reads what the browser holds",
    ),
];

/// What a field holds, and so how it is edited.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Bool,
    /// One of these names.
    Choice(Vec<String>),
    Text,
    Int {
        min: u64,
        max: u64,
    },
    /// A list or a map: shown as a summary, edited in its own tab or in the file.
    Summary,
    /// Never shown: a site's `env` and `command`.
    Hidden,
}

#[derive(Clone, Debug)]
pub struct Field {
    /// The keys that lead to it: `["web", "method"]`.
    pub path: Vec<String>,
    pub doc: String,
    pub kind: Kind,
    /// The key is needed: it cannot be taken out.
    pub required: bool,
}

impl Field {
    /// `web.method`.
    pub fn name(&self) -> String {
        self.path.join(".")
    }

    /// Where a key the dashboard does not change is changed, if this is one ([`READ_ONLY`]).
    pub fn edited_in(&self) -> Option<&'static str> {
        let name = self.name();
        READ_ONLY.iter().find(|(n, _)| *n == name).map(|(_, w)| *w)
    }

    /// The value the schema's description gives as the default (`Default: `true``), if it does.
    pub fn default_in_doc(&self) -> Option<String> {
        let at = self.doc.find("Default: `")? + "Default: `".len();
        let rest = &self.doc[at..];
        Some(rest[..rest.find('`')?].to_owned())
    }
}

/// The fields of the top level of the file: the file's own keys and those of its objects (`web`,
/// `hook`). `sites` and `$schema` are not among them.
pub fn global() -> &'static [Field] {
    static F: OnceLock<(Vec<Field>, Vec<Field>)> = OnceLock::new();
    &F.get_or_init(parse).0
}

/// The fields of a site.
pub fn site() -> &'static [Field] {
    static F: OnceLock<(Vec<Field>, Vec<Field>)> = OnceLock::new();
    &F.get_or_init(parse).1
}

fn parse() -> (Vec<Field>, Vec<Field>) {
    let root: Value = serde_json::from_str(SCHEMA).expect("schema/config.schema.json parses");
    let defs = root["definitions"].as_object().cloned().unwrap_or_default();
    let top = root["properties"].as_object().cloned().unwrap_or_default();
    let mut global = Vec::new();
    walk(&top, &[], &[], &defs, &mut global, &["$schema", "sites"]);
    let site_def = defs
        .get("Site")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let props = site_def["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let required: Vec<&str> = site_def["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut site = Vec::new();
    walk(&props, &[], &required, &defs, &mut site, &[]);
    (global, site)
}

fn walk(
    props: &Map<String, Value>,
    prefix: &[String],
    required: &[&str],
    defs: &Map<String, Value>,
    out: &mut Vec<Field>,
    skip: &[&str],
) {
    // Sorted by name by the schema; the file's own order is what a person reads, but the
    // schema's is stable: scalars first, then the objects' keys under them.
    for (name, schema) in props {
        if skip.contains(&name.as_str()) {
            continue;
        }
        let mut path = prefix.to_vec();
        path.push(name.clone());
        if let Some(def) = object_def(schema, defs) {
            let inner = def["properties"].as_object().cloned().unwrap_or_default();
            walk(&inner, &path, &[], defs, out, &[]);
            continue;
        }
        out.push(Field {
            doc: schema["description"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            kind: kind(name, schema),
            required: required.contains(&name.as_str()),
            path,
        });
    }
}

/// The definition `schema` points to, when it is an object with properties of its own.
fn object_def<'a>(schema: &'a Value, defs: &'a Map<String, Value>) -> Option<&'a Value> {
    let r = schema
        .get("$ref")
        .or_else(|| {
            schema["anyOf"]
                .as_array()?
                .iter()
                .find_map(|s| s.get("$ref"))
        })?
        .as_str()?;
    defs.get(r.strip_prefix("#/definitions/")?)
}

fn kind(name: &str, schema: &Value) -> Kind {
    if HIDDEN.contains(&name) {
        return Kind::Hidden;
    }
    if let Some(values) = schema["enum"].as_array() {
        return Kind::Choice(
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        );
    }
    let types: Vec<&str> = match &schema["type"] {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if types.contains(&"boolean") {
        Kind::Bool
    } else if types.contains(&"integer") {
        Kind::Int {
            min: schema["minimum"].as_u64().unwrap_or(0),
            max: schema["maximum"].as_u64().unwrap_or(u64::MAX),
        }
    } else if types.contains(&"string") {
        Kind::Text
    } else {
        Kind::Summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(fields: &'a [Field], name: &str) -> &'a Field {
        fields
            .iter()
            .find(|f| f.name() == name)
            .unwrap_or_else(|| panic!("no field {name}"))
    }

    #[test]
    fn the_fields_are_those_of_the_schema() {
        let g = global();
        assert!(
            matches!(&find(g, "method").kind, Kind::Choice(v) if v == &["cookies", "extension", "capture"])
        );
        assert!(matches!(&find(g, "ask").kind, Kind::Choice(v) if v[0] == "auto"));
        assert_eq!(find(g, "quiet").kind, Kind::Bool);
        assert_eq!(find(g, "lang").kind, Kind::Text);
        assert_eq!(find(g, "web.browser").path, ["web", "browser"]);
        assert_eq!(find(g, "hook.fetch").kind, Kind::Bool);
        assert_eq!(find(g, "allow").kind, Kind::Summary);
        assert_eq!(find(g, "points-value").kind, Kind::Summary);
        assert!(
            g.iter()
                .all(|f| f.name() != "sites" && f.name() != "$schema")
        );
        let s = site();
        assert_eq!(find(s, "port").kind, Kind::Int { min: 0, max: 65535 });
        assert!(find(s, "url").required);
        assert_eq!(find(s, "capture.attach").kind, Kind::Bool);
        assert_eq!(find(s, "env").kind, Kind::Hidden);
        assert_eq!(find(s, "command").kind, Kind::Hidden);
    }

    /// The property paths of the schema, written another way from [`parse`]: any schema that has
    /// properties is a container and each of its properties a path, whatever keyword leads to it.
    fn leaves(schema: &Value, root: &Value, prefix: &str, out: &mut Vec<String>) {
        let resolve = |s: &Value| -> Vec<Value> {
            let mut found = vec![s.clone()];
            for key in ["anyOf", "oneOf", "allOf"] {
                found.extend(s[key].as_array().cloned().unwrap_or_default());
            }
            found
                .into_iter()
                .map(|f| match f["$ref"].as_str() {
                    Some(r) => root["definitions"][r.trim_start_matches("#/definitions/")].clone(),
                    None => f,
                })
                .collect()
        };
        for part in resolve(schema) {
            let Some(props) = part["properties"].as_object() else {
                continue;
            };
            for (name, inner) in props {
                let path = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                if resolve(inner).iter().any(|p| p["properties"].is_object()) {
                    leaves(inner, root, &path, out);
                } else {
                    out.push(path);
                }
            }
        }
    }

    #[test]
    fn every_key_of_the_config_is_a_row_or_says_why_it_is_not_changed_here() {
        let root: Value = serde_json::from_str(SCHEMA).unwrap();
        let (mut top, mut inside) = (Vec::new(), Vec::new());
        leaves(&root, &root, "", &mut top);
        leaves(&root["definitions"]["Site"], &root, "", &mut inside);
        // What the tab has no row for, by design: the schema's own pointer, and the sites, each of
        // which is a scope of the tab with the rows of `site()`.
        let outside: Vec<&str> = top
            .iter()
            .map(String::as_str)
            .filter(|k| !global().iter().any(|f| f.name() == *k))
            .collect();
        assert_eq!(outside, ["$schema", "sites"], "a key with no row");
        for (scope, keys, rows) in [("top", &top, global()), ("site", &inside, site())] {
            for key in keys.iter().filter(|k| *k != "$schema" && *k != "sites") {
                assert!(
                    rows.iter().any(|f| f.name() == *key),
                    "{key} is in the {scope} of the schema and has no row in the tab"
                );
            }
            for row in rows {
                assert!(
                    keys.contains(&row.name()),
                    "{} is a row the schema does not have",
                    row.name()
                );
            }
        }
        // A key a press cannot change names where it is changed, and only those do.
        for f in global().iter().chain(site()) {
            let read_only = matches!(f.kind, Kind::Summary | Kind::Hidden);
            assert_eq!(
                f.edited_in().is_some(),
                read_only,
                "{} ({:?}) must be in READ_ONLY exactly when a press cannot change it",
                f.name(),
                f.kind
            );
        }
        for (name, _) in READ_ONLY {
            assert!(
                global().iter().chain(site()).any(|f| f.name() == *name),
                "{name} is in READ_ONLY and in no field of the schema"
            );
        }
    }

    #[test]
    fn a_default_is_read_from_the_description() {
        assert_eq!(
            find(global(), "hook.fetch").default_in_doc().as_deref(),
            Some("true")
        );
        assert_eq!(
            find(global(), "hook.search").default_in_doc().as_deref(),
            Some("false")
        );
        assert_eq!(find(global(), "method").default_in_doc(), None);
    }
}
