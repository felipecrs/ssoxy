//! The keys of the dashboard in one place: what the help overlay shows and what the docs page lists
//! (`site/src/content/docs/guides/dashboard.md`), so they cannot drift. The footer shows a shorter
//! form from each tab's own `KEYS`; a test checks that every key there is described here, and
//! another that the docs hold exactly these tables (`SSOXY_WRITE_DASHBOARD_DOC=1 cargo test -p
//! ssoxy-tui keys` writes them).
use crate::tabs::Tab;

/// A key (or keys) as the docs write it, and what it does.
pub type Row = (String, &'static str);

fn row(keys: &str, what: &'static str) -> Row {
    (keys.to_owned(), what)
}

/// The keys every tab has.
pub fn every() -> Vec<Row> {
    vec![
        row(
            &format!("`1`-`{}`, `Tab`, `Shift-Tab`", Tab::ALL.len()),
            "Switch tab.",
        ),
        row(
            "`↑` `↓`, `j` `k`, `PgUp` `PgDn`, `g` `G`",
            "Move the cursor.",
        ),
        row(
            "`/`",
            "Filter the list of the tab by words, which all must be in the line (the footer says how many lines match); `Enter` keeps the filter, `Esc` drops it, and `Esc` again outside the prompt does too.",
        ),
        row("`r`", "Read the files again."),
        row(
            "`?`",
            "Help for the tab that is open: `↑` `↓`, `PgUp` `PgDn` scroll it, any other key closes it.",
        ),
        row(
            "`M`",
            "Give the mouse to the terminal to select text, and take it back. Shift with a drag selects in most terminals without that.",
        ),
        row("`q`, `Ctrl-C`", "Quit."),
    ]
}

/// What the mouse does, which is what the keys do.
pub fn mouse() -> Vec<Row> {
    vec![
        row("click a tab", "Open it."),
        row(
            "click a row",
            "Move the cursor to it; a click on the row the cursor is on is `Enter`.",
        ),
        row("click a key in the footer", "Press it."),
        row(
            "wheel",
            "Move the cursor three rows, or scroll the help or a list of values.",
        ),
        row(
            "click in a list of values",
            "Choose the line; click the chosen line again to write it. A click outside the list, or in the help or a question, closes it.",
        ),
    ]
}

/// The keys of one tab, after the ones every tab has.
pub fn of(tab: Tab) -> Vec<Row> {
    match tab {
        Tab::Services => vec![
            row("`w`", "Window: 5 minutes, hour, 24 hours."),
            row("`Enter`", "Open the site's lines in the Log tab."),
        ],
        Tab::Sites => vec![
            row(
                "`a`",
                "Allow a host. A prompt takes a host, a `*.domain`, a URL or a site's name, as `ssoxy allow add` does; `Enter` allows it. On a host turned away, the prompt has it typed in. `*` is never added: write it in the file yourself.",
            ),
            row(
                "`x`",
                "Take the host under the cursor out of `allow`, after a `y` (`Enter` also confirms; any other key cancels).",
            ),
            row(
                "`m`",
                "List the values of the site's `method` (`cookies`, `extension`, `capture`, and not set, where the site follows the defaults): `↑` `↓` choose, `Enter` writes the one under the cursor, `Esc` cancels. A value the config refuses says why and writes nothing.",
            ),
            row(
                "`b`",
                "List the values of the site's `browser` the same way.",
            ),
        ],
        Tab::Log => vec![
            row("`Enter`", "Show or hide the line."),
            row(
                "`e`",
                "Only lines that ended in something that wants a look: `failed`, `needs_user`, `declined`, `exited`.",
            ),
            row(
                "`t`",
                "Only one kind of line (`run`, `mcp`, `web`, `tool`, `action`, `allow`, `tui`, …); press again for the next.",
            ),
            row(
                "`/`",
                "Words that must all be in the line's kind, name, host, client, result or error.",
            ),
            row("`f`", "Follow the newest line. Moving the cursor stops it."),
        ],
        Tab::Health => vec![
            row(
                "`r`",
                "Read the files again and run the check of `ssoxy setup` again.",
            ),
            row("`↑` `↓`", "Scroll the report."),
        ],
        Tab::Settings => vec![
            row(
                "`Enter`, `→`, `Space`",
                "Change the key under the cursor: a list of its values (a choice, or true, false and not set; `↑` `↓` choose, `Enter` writes the one under the cursor, `Esc` cancels), or a prompt for text and numbers, which says why a value is refused. Nothing typed changes nothing.",
            ),
            row(
                "`d`, `Delete`, `Backspace`",
                "Take the key out of the file, so the default or the top-level value applies again.",
            ),
            row(
                "`s`, `S`",
                "Switch between the top of the file and each site.",
            ),
        ],
        Tab::Extension => vec![
            row(
                "`i`",
                "Register ssoxy's native messaging host for the browser under the cursor, after a `y`: it runs `ssoxy setup --browser`, which writes a manifest outside ssoxy's folders (the question names the browsers that read the same file), and the Health report runs again.",
            ),
            row(
                "`u`",
                "Remove that registration, after a `y`: it runs `ssoxy uninstall --browser`, and the Health report runs again.",
            ),
        ],
        Tab::Catalog => vec![row(
            "`a`",
            "Allow the host of the entry under the cursor, after a `y` (a catalog file may be one you did not write), as `ssoxy allow add` does.",
        )],
        Tab::Actions => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table of `rows` as the docs page holds it.
    fn table(rows: &[Row]) -> String {
        let mut out = String::from("| Key | What it does |\n|-----|--------------|\n");
        for (keys, what) in rows {
            out.push_str(&format!("| {keys} | {what} |\n"));
        }
        out
    }

    /// The name of the block of the docs page that holds a tab's table.
    fn block(tab: Option<Tab>) -> &'static str {
        tab.map_or("Every tab", Tab::title)
    }

    const DOC: &str = "../../site/src/content/docs/guides/dashboard.md";

    /// `text` with the block called `name` (between `<!-- keys: name -->` and `<!-- /keys -->`)
    /// replaced by `table`.
    fn replaced(text: &str, name: &str, table: &str) -> Option<String> {
        let open = format!("<!-- keys: {name} -->\n");
        let at = text.find(&open)? + open.len();
        let end = at + text[at..].find("<!-- /keys -->")?;
        Some(format!("{}{table}{}", &text[..at], &text[end..]))
    }

    #[test]
    fn the_docs_hold_exactly_the_tables_the_help_shows() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(DOC);
        let mut text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        let original = text.clone();
        let blocks =
            std::iter::once((None, every())).chain(Tab::ALL.iter().map(|t| (Some(*t), of(*t))));
        for (tab, rows) in blocks {
            let name = block(tab);
            if rows.is_empty() {
                continue;
            }
            text = replaced(&text, name, &table(&rows))
                .unwrap_or_else(|| panic!("the docs page has no `<!-- keys: {name} -->` block"));
        }
        if std::env::var_os("SSOXY_WRITE_DASHBOARD_DOC").is_some() {
            std::fs::write(&path, &text).unwrap();
            return;
        }
        assert!(
            original == text,
            "the keys tables of dashboard.md differ from the help: run `SSOXY_WRITE_DASHBOARD_DOC=1 cargo test -p ssoxy-tui keys`"
        );
    }

    #[test]
    fn every_key_of_a_footer_is_described() {
        for tab in Tab::ALL {
            let described: String = every()
                .into_iter()
                .chain(of(tab))
                .map(|(k, _)| k)
                .collect::<Vec<_>>()
                .join(" ");
            for (key, _) in tab.keys() {
                let token = format!("`{key}`");
                assert!(
                    *key == "↑↓" || described.contains(&token),
                    "{}: the footer shows `{key}` but no table describes it",
                    tab.title()
                );
            }
        }
    }
}
