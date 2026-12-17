//! The skill `ssoxy web mcp` serves (SEP-2640, `io.modelcontextprotocol/skills`): `ssoxy-connect`,
//! which walks an agent through putting ssoxy in front of an MCP server or a CLI.
//! docs/adr/0045-skills-over-mcp.md says why one skill, and why the manifests are built here.
//!
//! The skill is the folder `skills/ssoxy-connect/` at the root of the repository, which a plugin
//! for coding agents takes as it is. `SKILL.md` is written by hand. The recipes and the install
//! guide in `references/` are the pages of the docs site, with their front matter turned into a
//! heading and their links made absolute: the binary builds them from the pages (`include_str!`),
//! so there is one source, and a test fails when the files in `skills/` differ from what is served.
//! rmcp's `SkillCatalog` reads a directory, so it can't serve the embedded bytes; the manifests are
//! built here from the same bytes, with the types it exports.
use regex::Regex;
use rmcp::ErrorData;
use rmcp::model::{
    GetSkillResult, ListSkillsResult, ReadResourceResult, Resource, ResourceContents, Skill,
    SkillFrontmatter, SkillResource, SkillResources,
};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The skill's name, and the folder of `skills/` it lives in.
pub const CONNECT: &str = "ssoxy-connect";
/// What the server's instructions point to.
pub const CONNECT_URI: &str = "skill://ssoxy-connect/SKILL.md";

const SITE: &str = "https://ssoxy.felipecrs.com";
const MARKDOWN: &str = "text/markdown";
const SKILL_MD: &str = include_str!("../../../skills/ssoxy-connect/SKILL.md");

/// A page of the docs site, and where the skill keeps its copy.
macro_rules! page {
    ($page:literal => $copy:literal) => {
        (
            $page,
            include_str!(concat!("../../../site/src/content/docs/", $page)),
            $copy,
        )
    };
}

/// The recipes (tested, or saying where they are not) and the guide to install what they run: `(page, its text, path in the skill)`.
/// A test fails when a recipe page is missing here.
const PAGES: &[(&str, &str, &str)] = &[
    page!("guides/install-tools.md" => "references/install-tools.md"),
    page!("guides/mcpproxy.md" => "references/mcpproxy.md"),
    page!("recipes/apis/gmail-calendar-tasks.md" => "references/apis/gmail-calendar-tasks.md"),
    page!("recipes/apis/google-home.md" => "references/apis/google-home.md"),
    page!("recipes/apis/youtrack.md" => "references/apis/youtrack.md"),
    page!("recipes/cli/grafanactl.md" => "references/cli/grafanactl.md"),
    page!("recipes/cli/teamcity.md" => "references/cli/teamcity.md"),
    page!("recipes/cli/vault.md" => "references/cli/vault.md"),
    page!("recipes/mcp-servers/alertmanager.md" => "references/mcp-servers/alertmanager.md"),
    page!("recipes/mcp-servers/argocd.md" => "references/mcp-servers/argocd.md"),
    page!("recipes/mcp-servers/grafana.md" => "references/mcp-servers/grafana.md"),
    page!("recipes/mcp-servers/jenkins.md" => "references/mcp-servers/jenkins.md"),
    page!("recipes/mcp-servers/notion.md" => "references/mcp-servers/notion.md"),
    page!("recipes/mcp-servers/prometheus.md" => "references/mcp-servers/prometheus.md"),
    page!("recipes/mcp-servers/sonarqube.md" => "references/mcp-servers/sonarqube.md"),
    page!("recipes/mcp-servers/teamcity.md" => "references/mcp-servers/teamcity.md"),
    page!("recipes/mcp-servers/vault.md" => "references/mcp-servers/vault.md"),
];

/// The docs page `page` as a file of the skill at `copy`: its `title` as the heading, and its
/// links to other pages of the site absolute (the install guide, which the skill has, relative).
fn from_page(page: &str, text: &str, copy: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r"\]\((/[^)\s]*)\)").unwrap());
    let (front, body) = split_front_matter(text).expect("a docs page has front matter");
    let title = value(front, "title").unwrap_or_else(|e| panic!("{page}: {e}"));
    let depth = copy.matches('/').count();
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    // The comment's own indentation goes with it, or a list item turns into a nested one.
    let comment = COMMENT.get_or_init(|| Regex::new(r"(?s)[ \t]*<!--.*?-->\n*").unwrap());
    let body = comment.replace_all(body.trim_start(), "");
    let body = link.replace_all(&body, |c: &regex::Captures| {
        let target = &c[1];
        match target.strip_prefix("/guides/install-tools/") {
            Some(rest) => format!("]({}install-tools.md{rest})", "../".repeat(depth - 1)),
            None => format!("]({SITE}{target})"),
        }
    });
    let note = match copy {
        "references/mcpproxy.md" => MCPPROXY_NOTE,
        _ => "",
    };
    format!(
        "# {title}\n\n<!-- Copied from site/src/content/docs/{page}: edit that page, then run \
         `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->\n\n{note}{body}"
    )
}

/// Said above the MCPProxy guide, whose approval step is the user's and which offers shortcuts.
const MCPPROXY_NOTE: &str = "> **For the agent:** the guide's approval step (`mcpproxy review \
approve`, `--all` and `\"quarantined\": false`) is for the user. Don't run it, don't set it, and \
don't turn a quarantine off: tell the user the server waits for their approval.\n\n";

/// The text between the leading `---` lines, and what follows.
fn split_front_matter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    Some((&rest[..end], &rest[end + 5..]))
}

/// The value of `key: value` in a front matter. No YAML parser is in the tree, so only the forms
/// whose meaning is plain are read: a double-quoted string without a backslash or a quote inside,
/// or a plain one that YAML takes as the same text (no `: `, ` #`, or first character that starts
/// something else). Anything else is an error, so a front matter that this reads wrongly fails the
/// tests and not a host.
fn value<'a>(front: &'a str, key: &str) -> Result<&'a str, String> {
    let line = front
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .ok_or(format!("no `{key}` in the front matter"))?
        .trim();
    let bad = |why: &str| {
        Err(format!(
            "`{key}: {line}` {why}: use a plain or double-quoted string"
        ))
    };
    match line.strip_prefix('"') {
        Some(rest) => match rest.strip_suffix('"') {
            Some(text) if !text.contains(['"', '\\']) => Ok(text),
            _ => bad("has a quote or a backslash inside, or no closing quote"),
        },
        None if line.is_empty() || line.starts_with(|c| "'|>[]{}&*!%@`#,?-".contains(c)) => {
            bad("starts a YAML form this doesn't read")
        }
        None if line.contains(": ") || line.contains(" #") => bad("has `: ` or ` #` in it"),
        None => Ok(line),
    }
}

/// Every file of the skill, by its path below the skill's folder.
pub fn files() -> BTreeMap<String, String> {
    let mut files = BTreeMap::from([("SKILL.md".to_owned(), SKILL_MD.to_owned())]);
    for (page, text, copy) in PAGES {
        files.insert((*copy).to_owned(), from_page(page, text, copy));
    }
    files
}

/// What the server serves of the skill: its entry, and the text of each file by URI.
pub struct Catalog {
    skill: Skill,
    files: BTreeMap<String, String>,
}

impl Catalog {
    fn build() -> Catalog {
        let files = files();
        let front = split_front_matter(&files["SKILL.md"])
            .expect("SKILL.md has front matter")
            .0;
        // A field other than these two would have to reach `skills/get` too.
        for line in front.lines() {
            let key = line.split(':').next().unwrap();
            assert!(
                ["name", "description"].contains(&key),
                "SKILL.md: `{line}` isn't read"
            );
        }
        let frontmatter = SkillFrontmatter::new(
            value(front, "name").unwrap_or_else(|e| panic!("SKILL.md: {e}")),
            value(front, "description").unwrap_or_else(|e| panic!("SKILL.md: {e}")),
        );
        let uri = |path: &str| format!("skill://{CONNECT}/{path}");
        let resources = (files.iter())
            .map(|(path, text)| SkillResource::from_bytes(uri(path), text.as_bytes()))
            .collect();
        let skill = Skill::new(
            uri("SKILL.md"),
            frontmatter,
            SkillResources::Files(resources),
        );
        let files = files.into_iter().map(|(p, text)| (uri(&p), text)).collect();
        Catalog { skill, files }
    }

    /// The same catalog for the whole run: the bytes never change.
    pub fn get() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(Catalog::build)
    }

    pub fn list_skills(&self) -> ListSkillsResult {
        ListSkillsResult::with_all_items(vec![self.skill.clone()])
    }

    pub fn get_skill(&self, uri: &str) -> Result<GetSkillResult, ErrorData> {
        match uri == self.skill.uri {
            true => Ok(GetSkillResult::new(self.skill.clone())),
            false => Err(ErrorData::invalid_params(
                format!("unknown skill {uri}"),
                None,
            )),
        }
    }

    /// `SKILL.md` as a resource, for `resources/list`.
    pub fn resources(&self) -> Vec<Resource> {
        let frontmatter = &self.skill.frontmatter;
        let size = self.files[&self.skill.uri].len() as u64;
        let listed = Resource::new(&self.skill.uri, &frontmatter.name)
            .with_description(&frontmatter.description)
            .with_mime_type(MARKDOWN)
            .with_size(size);
        vec![listed]
    }

    /// The file at `uri`, for `resources/read`.
    pub fn read(&self, uri: &str) -> Option<ReadResourceResult> {
        let text = self.files.get(uri)?;
        let contents = ResourceContents::text(text, uri).with_mime_type(MARKDOWN);
        Some(ReadResourceResult::new(vec![contents]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn on_disk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => on_disk(&path, base, out),
                false => out.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/"),
                ),
            }
        }
    }

    /// `skills/ssoxy-connect/` is what the server serves, file for file: a plugin that takes the
    /// folder and a host that asks the server read the same skill. `SSOXY_WRITE_SKILLS=1` writes it.
    #[test]
    fn the_skills_folder_is_what_the_server_serves() {
        let dir = root().join("skills").join(CONNECT);
        let served = files();
        if std::env::var_os("SSOXY_WRITE_SKILLS").is_some() {
            let _ = std::fs::remove_dir_all(dir.join("references"));
            for (path, text) in &served {
                std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                std::fs::write(dir.join(path), text).unwrap();
            }
        }
        let mut found = Vec::new();
        on_disk(&dir, &dir, &mut found);
        found.sort();
        let want: Vec<_> = served.keys().cloned().collect();
        assert_eq!(
            found, want,
            "skills/{CONNECT} holds other files than the server serves"
        );
        for (path, text) in &served {
            let have = std::fs::read_to_string(dir.join(path))
                .unwrap()
                .replace("\r\n", "\n");
            assert!(
                &have == text,
                "skills/{CONNECT}/{path} is out of date: run \
                 `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`"
            );
        }
    }

    /// A recipe added to the docs reaches the skill: the list above names every page.
    #[test]
    fn every_recipe_is_in_the_skill() {
        let docs = root().join("site/src/content/docs");
        let mut found = Vec::new();
        for kind in ["apis", "cli", "mcp-servers"] {
            on_disk(&docs.join("recipes").join(kind), &docs, &mut found);
        }
        found.retain(|p| !p.ends_with("/index.md"));
        found.sort();
        let mut listed: Vec<_> = PAGES
            .iter()
            .map(|p| p.0)
            .filter(|p| p.starts_with("recipes/"))
            .collect();
        listed.sort();
        assert_eq!(
            listed, found,
            "add the recipe to PAGES in crates/webtools/src/skills.rs"
        );
    }

    #[test]
    fn the_entry_matches_the_files() {
        let catalog = Catalog::get();
        catalog.skill.validate().unwrap();
        assert_eq!(catalog.skill.name(), CONNECT);
        assert_eq!(catalog.skill.uri, CONNECT_URI);
        let SkillResources::Files(listed) = &catalog.skill.resources else {
            panic!("not a list")
        };
        assert_eq!(listed.len(), files().len());
        for file in listed {
            let text = &catalog.files[&file.uri];
            file.verify(text.as_bytes()).unwrap();
        }
        let size = catalog.skill.frontmatter.description.len();
        assert!(
            (1..=1024).contains(&size),
            "the description is {size} bytes"
        );
        assert!(!catalog.skill.frontmatter.description.contains('"'));
    }

    /// What SKILL.md links to is served, and every reference is linked from it.
    #[test]
    fn skill_md_links_every_reference_and_only_files_that_exist() {
        let files = files();
        let skill = &files["SKILL.md"];
        let link = Regex::new(r"\]\((references/[^)#]*)").unwrap();
        for found in link.captures_iter(skill) {
            assert!(
                files.contains_key(&found[1]),
                "SKILL.md links {}, which isn't a file",
                &found[1]
            );
        }
        for path in files.keys().filter(|p| *p != "SKILL.md") {
            assert!(
                skill.contains(&format!("]({path})")),
                "SKILL.md doesn't link {path}"
            );
        }
    }

    /// A front matter this can't read the way YAML does is an error, not a wrong value.
    #[test]
    fn front_matter_is_read_or_refused() {
        let quoted = "name: a\ndescription: \"A: b, {c}\"";
        assert_eq!(value(quoted, "description"), Ok("A: b, {c}"));
        assert_eq!(
            value("title: Install the tools ssoxy runs", "title"),
            Ok("Install the tools ssoxy runs")
        );
        let bad = [
            r"d: 'x'",
            r#"d: "a\"b""#,
            "d: a: b",
            "d: a #b",
            "d: >\n  x",
            "d: [a]",
            "d:",
            "d: \"a",
        ];
        for bad in bad {
            assert!(value(bad, "d").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_copy_names_its_page_and_keeps_its_links() {
        let vault = &files()["references/cli/vault.md"];
        assert!(vault.starts_with(
            "# Vault CLI\n\n<!-- Copied from site/src/content/docs/recipes/cli/vault.md"
        ));
        assert!(!vault.contains("](/"), "a link stayed relative to the site");
        assert!(vault.contains("](../install-tools.md)"));
        assert!(vault.contains(&format!("]({SITE}/guides/connect-a-tool/)")));
        let guide = &files()["references/install-tools.md"];
        assert!(!guide.contains("](/"), "{guide}");
    }
}
