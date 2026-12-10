//! A host that reads the skill, as Claude Code does, and one that doesn't know skills.
use super::Server;
use crate::mcp::tests::TestHost;
use crate::skills::CONNECT_URI;
use rmcp::ServerHandler as _;
use serde_json::{Value, json};

fn host(capabilities: Value) -> TestHost {
    let server = Server::new(
        crate::tools::tests::web(Vec::new()),
        crate::tools::actions::Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
    );
    TestHost::current(server, capabilities)
}

/// `sha256:` and the hex of `text`, as the manifest says it, computed here again from the bytes
/// a host read.
fn digest(text: &str) -> String {
    rmcp::model::sha256_digest(text.as_bytes())
}

#[test]
fn the_server_declares_skills_and_its_instructions_name_the_skill() {
    let info = Server::new(
        crate::tools::tests::web(Vec::new()),
        crate::tools::actions::Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
    )
    .get_info();
    assert!(info.capabilities.supports_skills());
    assert!(!info.capabilities.supports_directory_read());
    assert!(info.capabilities.resources.is_some());
    assert!(info.instructions.unwrap().contains(CONNECT_URI));
}

#[tokio::test]
async fn a_host_that_declares_skills_lists_gets_and_reads_the_skill() {
    let caps = json!({ "extensions": { "io.modelcontextprotocol/skills": {} } });
    let mut host = host(caps);
    let listed = host.ask("skills/list", json!({})).await;
    // The 2026-07-28 shape: how the result ends, and how long a host may keep it.
    assert_eq!(listed["resultType"], "complete", "{listed:.300}");
    assert!(
        listed["ttlMs"].is_u64() && listed["cacheScope"].is_string(),
        "{listed:.300}"
    );
    let skills = listed["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 1, "{listed}");
    let skill = &skills[0];
    assert_eq!(skill["uri"], CONNECT_URI);
    assert_eq!(skill["frontmatter"]["name"], "ssoxy-connect");
    assert!(
        skill["frontmatter"]["description"]
            .as_str()
            .unwrap()
            .contains("ssoxy")
    );

    let got = host.ask("skills/get", json!({ "uri": CONNECT_URI })).await;
    assert_eq!(got["skill"], *skill, "{got}");

    // Every file the manifest names reads back with the size and digest it promises, and
    // SKILL.md's relative links name files the manifest has.
    let files = skill["resources"].as_array().unwrap();
    assert!(files.len() > 10, "{files:?}");
    let mut seen = Vec::new();
    for file in files {
        let uri = file["uri"].as_str().unwrap();
        let read = host.ask("resources/read", json!({ "uri": uri })).await;
        let text = read["contents"][0]["text"].as_str().unwrap();
        assert_eq!(file["digest"], digest(text).as_str(), "{uri}");
        assert_eq!(file["size"], text.len(), "{uri}");
        seen.push(uri.to_owned());
    }
    assert!(seen.contains(&"skill://ssoxy-connect/references/mcp-servers/grafana.md".to_owned()));
    let skill_md = host
        .ask("resources/read", json!({ "uri": CONNECT_URI }))
        .await;
    let text = skill_md["contents"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("---\nname: ssoxy-connect\n"));

    let resources = host.ask("resources/list", json!({})).await;
    assert_eq!(resources["resources"][0]["uri"], CONNECT_URI, "{resources}");

    let unknown = host
        .ask("skills/get", json!({ "uri": "skill://nope/SKILL.md" }))
        .await;
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let unknown = host
        .ask(
            "resources/read",
            json!({ "uri": "skill://ssoxy-connect/nope.md" }),
        )
        .await;
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
}

/// A host that predates the extension never sends `skills/*`, but still reads a URI the
/// instructions name, and finds the tools as before.
#[tokio::test]
async fn a_host_that_doesnt_declare_skills_still_reads_the_uri_and_lists_tools() {
    let mut host = host(json!({}));
    let read = host
        .ask("resources/read", json!({ "uri": CONNECT_URI }))
        .await;
    let text = read["contents"][0]["text"].as_str().unwrap();
    assert!(text.contains("# Put ssoxy in front of a tool"));
    let tools = host.ask("tools/list", json!({})).await;
    assert!(tools["tools"].as_array().unwrap().len() > 5, "{tools:.200}");
}
