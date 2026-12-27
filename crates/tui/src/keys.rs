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
            "Help for the tab that is open: `↑` `↓`, `j` `k`, `PgUp` `PgDn`, `Space` scroll it, any other key closes it.",
        ),
        row(
            "`M`",
            "Give the mouse to the terminal to select text, and take it back. Shift with a drag selects in most terminals without that.",
        ),
        row(
            "`y`, `Y`",
            "Answer yes to a question in the footer (`Enter` too); any other key answers no.",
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
                "Only lines that ended in something that wants a look: `failed`, `needs_user`, `unknown`, `declined`, `exited`.",
            ),
            row(
                "`t`",
                "Only one kind of line (`run`, `mcp`, `web`, `tool`, `action`, `allow`, `tui`, …); press again for the next.",
            ),
            row(
                "`/`",
                "Words that must all be in the line's kind, name, host, client, result or error.",
            ),
            row(
                "`f`, `Space`",
                "Follow the newest line, or pause where the cursor is: the lines that arrive collect above it and the title counts them. Moving the cursor off the newest line pauses; going back to it, or pressing `f` again, follows.",
            ),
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
        let blocks = [(block(None), every()), ("The mouse", mouse())]
            .into_iter()
            .chain(Tab::ALL.iter().map(|t| (block(Some(*t)), of(*t))));
        for (name, rows) in blocks {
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

    /// The characters in backticks in `rows`: the keys the help names, in either column.
    fn named(rows: &[Row]) -> Vec<char> {
        let mut out = Vec::new();
        for (keys, what) in rows {
            for text in [keys.as_str(), what] {
                for token in text.split('`').skip(1).step_by(2) {
                    let mut chars = token.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => out.push(c),
                        _ => {
                            if token == "Space" {
                                out.push(' ');
                            }
                            // `Ctrl-C`: the letter after it.
                            if let Some(letter) = token.strip_prefix("Ctrl-") {
                                out.extend(letter.to_lowercase().chars());
                            }
                            // `1`-`8` names the digits between.
                        }
                    }
                }
            }
        }
        out.extend('1'..='9');
        out
    }

    /// The characters a source file binds to keys: `KeyCode::Char('x')` and the alternatives in
    /// `Char('x' | 'y')`, outside its tests.
    fn bound(source: &str) -> Vec<char> {
        let source = source.split("#[cfg(test)]").next().unwrap_or(source);
        let mut out = Vec::new();
        for part in source.split("KeyCode::Char(").skip(1) {
            // Up to the parenthesis that closes `Char(`.
            let mut depth = 1;
            let end = part
                .char_indices()
                .find(|(_, c)| {
                    depth += i32::from(*c == '(') - i32::from(*c == ')');
                    depth == 0
                })
                .map_or(part.len(), |(i, _)| i);
            let mut head = &part[..end];
            // `Char(c)` binds a variable, not a key; `Char(c @ ('i' | 'u'))` binds one to keys.
            if head.starts_with(|c: char| c.is_alphabetic()) {
                match head.split_once('@') {
                    Some((_, keys)) => head = keys,
                    None => continue,
                }
            }
            let head = head.trim().trim_start_matches('(').trim_end_matches(')');
            out.extend(head.split('|').filter_map(|alt| {
                let alt = alt.trim().strip_prefix('\'')?;
                alt.chars().next()
            }));
        }
        out
    }

    /// A key a tab binds that the help does not name is a key nobody can find: the help is the
    /// docs page's tables, so this is the test that the docs and the keys can't drift.
    #[test]
    fn every_key_the_dashboard_binds_is_in_the_help() {
        let sources: [(Option<Tab>, &str); 9] = [
            (None, include_str!("state.rs")),
            (Some(Tab::Services), include_str!("tabs/services.rs")),
            (Some(Tab::Sites), include_str!("tabs/sites.rs")),
            (Some(Tab::Log), include_str!("tabs/log.rs")),
            (Some(Tab::Health), include_str!("tabs/health.rs")),
            (Some(Tab::Settings), include_str!("tabs/settings.rs")),
            (Some(Tab::Extension), include_str!("tabs/extension.rs")),
            (Some(Tab::Catalog), include_str!("tabs/catalog.rs")),
            (Some(Tab::Actions), include_str!("tabs/actions.rs")),
        ];
        for (tab, source) in sources {
            let mut rows = every();
            rows.extend(mouse());
            if let Some(tab) = tab {
                rows.extend(of(tab));
            }
            let named = named(&rows);
            let bound = bound(source);
            assert!(
                !bound.is_empty() || tab == Some(Tab::Actions),
                "{tab:?}: no key found"
            );
            for c in bound {
                assert!(
                    named.contains(&c),
                    "{}: the key `{c}` is bound and the help does not name it",
                    tab.map_or("every tab", Tab::title)
                );
            }
        }
    }

    #[test]
    fn the_scan_for_bound_keys_reads_what_it_should() {
        let source = "match k.code { KeyCode::Char('q') => 1, KeyCode::Char('y' | 'Y') | KeyCode::Enter => 2, KeyCode::Char(c @ '1'..='9') => 3, KeyCode::Char(c @ ('i' | 'u')) => 5, KeyCode::Char(c) => 4 }\n#[cfg(test)]\nmod tests { KeyCode::Char('z') }";
        assert_eq!(bound(source), ['q', 'y', 'Y', '1', 'i', 'u']);
    }
}
