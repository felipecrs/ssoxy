//! API tools (ADR 0076): a catalog entry that declares MCP tools for a service whose web app has an
//! API but whose MCP server (if any) an agent can't use. Each tool is one request, made with the
//! user's session through `ssoxy request`, and a mapping from the answer to named fields: only
//! mapped fields reach the agent. All of it is data in the entry's file, so a new service is one
//! `.jsonc` file and no Rust.
//!
//! - [`recipe`]: the format, and the checks that stop a bad file when it loads.
//! - [`body`]: the agent's values into the request (URL, headers, body).
//! - [`map`]: the answer into the tool's result.
//! - [`send`]: the request itself, which `ssoxy request` makes.
//! - `mcp/api.rs` serves the tools beside `search` and `fetch`.
pub mod body;
pub mod map;
pub mod recipe;
pub mod send;

pub use recipe::{Official, Setting, Tool, Tools};
