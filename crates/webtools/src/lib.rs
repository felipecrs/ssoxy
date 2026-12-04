//! ssoxy web tools for agents: web search, pages as Markdown, product and cashback search, all
//! loaded by a real browser. See docs/adr/0017-web-tools.md.
pub mod browser;
pub mod cashback;
mod dom;
pub mod markdown;
pub mod mcp;
pub mod page;
pub mod search;
pub mod shop;
pub mod tools;
