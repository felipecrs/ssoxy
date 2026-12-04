//! The MCP server: one tool per actor, its input schema taken from the actor's.
use crate::actor::Actor;
use crate::sandbox::Sandbox;
use crate::schema;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt};
use serde_json::{Value, json};
use std::sync::Arc;

struct Entry {
    actor: Actor,
    schema: Value,
    tool: Tool,
}

#[derive(Clone)]
struct Server {
    entries: Arc<Vec<Entry>>,
    sandbox: Arc<Sandbox>,
}

pub async fn serve(actors: Vec<Actor>, sandbox: Sandbox) -> anyhow::Result<()> {
    let mut entries = Vec::new();
    for actor in actors {
        let schema = actor.input_schema()?;
        let about = format!(
            "{} Runs the open-source actor {} ({}, commit {}) in a local container and returns \
             its dataset's items. Runs take minutes: keep the crawl small.",
            actor.about,
            actor.name,
            actor.license,
            &actor.commit[..12]
        );
        let tool = Tool::new(actor.tool_name(), about, Arc::new(schema::tool(&schema)));
        entries.push(Entry {
            actor,
            schema,
            tool,
        });
    }
    let server = Server {
        entries: Arc::new(entries),
        sandbox: Arc::new(sandbox),
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("ssoxy-actors", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.entries.iter().map(|e| e.tool.clone()).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(index) = self
            .entries
            .iter()
            .position(|e| e.tool.name == request.name)
        else {
            return Err(ErrorData::invalid_params(
                format!("no tool {}", request.name),
                None,
            ));
        };
        let input = Value::Object(request.arguments.unwrap_or_default());
        let me = self.clone();
        let run = tokio::task::spawn_blocking(move || {
            let entry = &me.entries[index];
            let input = schema::prepare(&entry.schema, input)?;
            me.sandbox.run(&entry.actor, input)
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match run {
            Ok(items) => {
                let text = serde_json::to_string(&items).unwrap_or_default();
                let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
                result.structured_content = Some(json!({ "items": items }));
                result
            }
            Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))]),
        }
        .into())
    }
}
