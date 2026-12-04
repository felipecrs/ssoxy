//! ssoxy web tools for agents: web search, pages as Markdown, product and cashback search, all
//! loaded by a real browser. See docs/adr/0017-web-tools.md.
pub mod act;
pub mod actions;
pub mod browser;
mod dom;
pub mod items;
pub mod markdown;
pub mod mcp;
pub mod memory;
pub mod page;
mod schema;
pub mod sites;
pub mod tools;
