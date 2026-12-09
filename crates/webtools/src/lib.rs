//! ssoxy web tools for agents: web search, pages as Markdown, product and cashback search, all
//! loaded by a real browser. See docs/adr/0017-web-tools.md.
pub mod act;
pub mod actions;
pub mod browser;
pub mod case;
pub mod check;
pub mod cli;
mod dom;
mod embedded;
pub mod failure;
pub mod items;
pub mod markdown;
pub mod mcp;
pub mod page;
pub mod proto;
mod schema;
pub mod sites;
pub mod tools;

/// `text` with its control characters but line breaks and tabs escaped, for the terminal: page
/// text must not drive it. Format characters stay, as emoji and Persian or Indic text need ZWJ
/// and ZWNJ, and they don't drive a terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c.is_control() && c != '\n' && c != '\t' {
            true => c.escape_unicode().to_string(),
            false => c.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_text_cannot_drive_the_terminal() {
        let page = "a \u{1b}]52;c;aGk=\u{7} b\u{9b}2J\n\tc\u{200d}d";
        assert_eq!(
            super::printable(page),
            r"a \u{1b}]52;c;aGk=\u{7} b\u{9b}2J".to_owned() + "\n\tc\u{200d}d"
        );
    }
}
