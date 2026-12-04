//! An actor's input schema, as Apify's platform applies it before a run and as Apify's MCP server
//! shows it to an agent.
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};

/// ssoxy-actors sets this itself: it is how the actor reaches the site with the session.
const OURS: &str = "proxyConfiguration";

/// `input` with the schema's defaults filled in where it says nothing, as Apify does before a run;
/// an error names the required fields it lacks.
pub fn prepare(schema: &Value, input: Value) -> Result<Value> {
    let Value::Object(mut input) = input else {
        anyhow::bail!("the input must be a JSON object");
    };
    if let Some(properties) = schema["properties"].as_object() {
        for (key, property) in properties {
            if let Some(default) = property.get("default") {
                input.entry(key).or_insert_with(|| default.clone());
            }
        }
    }
    let missing: Vec<&str> = required(schema)
        .filter(|key| *key != OURS && !input.contains_key(*key))
        .collect();
    ensure!(missing.is_empty(), "the input lacks {}", missing.join(", "));
    Ok(Value::Object(input))
}

/// The tool's input schema: the actor's, without the field ssoxy-actors fills, and with Apify's
/// UI-only hints turned into JSON Schema an agent reads, as Apify's MCP server does: `prefill` as
/// an example, and the item shape its `requestListSources` editor implies.
pub fn tool(schema: &Value) -> Map<String, Value> {
    let mut properties = Map::new();
    for (key, property) in schema["properties"].as_object().into_iter().flatten() {
        if key == OURS {
            continue;
        }
        let mut p = Map::new();
        for (k, v) in property.as_object().into_iter().flatten() {
            match k.as_str() {
                "prefill" | "example" => {
                    p.insert("examples".into(), json!([v]));
                }
                // UI layout and Apify-only keywords.
                "editor" | "sectionCaption" | "sectionDescription" | "isSecret" | "nullable"
                | "resourceType" | "placeholderKey" | "placeholderValue" | "patternKey"
                | "patternValue" | "enumTitles" | "unit" => {}
                _ => {
                    p.insert(k.clone(), v.clone());
                }
            }
        }
        if property["editor"] == "requestListSources" && !p.contains_key("items") {
            p.insert(
                "items".into(),
                json!({ "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] }),
            );
        }
        properties.insert(key.clone(), Value::Object(p));
    }
    let mut out = Map::new();
    out.insert("type".into(), "object".into());
    out.insert("properties".into(), Value::Object(properties));
    out.insert(
        "required".into(),
        required(schema)
            .filter(|k| *k != OURS)
            .collect::<Vec<_>>()
            .into(),
    );
    out
}

fn required(schema: &Value) -> impl Iterator<Item = &str> {
    schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({
            "title": "Web Scraper", "type": "object", "schemaVersion": 1,
            "properties": {
                "startUrls": { "type": "array", "editor": "requestListSources", "prefill": [{"url": "https://crawlee.dev"}] },
                "pageFunction": { "type": "string", "editor": "javascript" },
                "maxPagesPerCrawl": { "type": "integer", "default": 0 },
                "proxyConfiguration": { "type": "object", "editor": "proxy" }
            },
            "required": ["startUrls", "pageFunction", "proxyConfiguration"]
        })
    }

    #[test]
    fn defaults_fill_what_the_input_leaves_out() {
        let input = json!({"startUrls": [], "pageFunction": "f", "maxPagesPerCrawl": 3});
        assert_eq!(prepare(&schema(), input).unwrap()["maxPagesPerCrawl"], 3);
        let input = json!({"startUrls": [], "pageFunction": "f"});
        assert_eq!(prepare(&schema(), input).unwrap()["maxPagesPerCrawl"], 0);
    }

    #[test]
    fn a_missing_required_field_is_named() {
        let err = prepare(&schema(), json!({"startUrls": []}))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("pageFunction") && !err.contains("proxyConfiguration"),
            "{err}"
        );
    }

    #[test]
    fn the_tool_schema_leaves_the_proxy_to_ssoxy_and_speaks_json_schema() {
        let tool = Value::Object(tool(&schema()));
        assert_eq!(tool["required"], json!(["startUrls", "pageFunction"]));
        assert!(tool["properties"].get("proxyConfiguration").is_none());
        let urls = &tool["properties"]["startUrls"];
        assert_eq!(urls["items"]["required"], json!(["url"]));
        assert_eq!(urls["examples"], json!([[{"url": "https://crawlee.dev"}]]));
        assert!(urls.get("editor").is_none());
    }
}
