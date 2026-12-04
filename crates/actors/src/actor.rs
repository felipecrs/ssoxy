//! Which actor to run and where its code comes from: the catalog of open-source store actors, or a
//! Git URL, cloned at a pinned commit into the cache, refused unless it carries an open-source
//! license.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A store actor whose source is public under an OSI license, pinned to a commit. These are every
/// such actor the store survey found (docs/adr/0018-open-source-actors.md): the rest of the store
/// hides its code, and its terms allow running it only on Apify.
pub struct Known {
    pub name: &'static str,
    pub repo: &'static str,
    pub commit: &'static str,
    pub dir: &'static str,
    pub license: &'static str,
    pub about: &'static str,
}

const SCRAPERS: &str = "https://github.com/apify/actor-scraper";
const SCRAPERS_AT: &str = "52dbdcf49f0c2e2c34e75ab0b8a9a5f0a1bf7e38";

pub const CATALOG: &[Known] = &[
    Known {
        name: "apify/web-scraper",
        repo: SCRAPERS,
        commit: SCRAPERS_AT,
        dir: "packages/actor-scraper/web-scraper",
        license: "Apache-2.0",
        about: "Crawls pages in headless Chrome and runs a pageFunction in each page.",
    },
    Known {
        name: "apify/cheerio-scraper",
        repo: SCRAPERS,
        commit: SCRAPERS_AT,
        dir: "packages/actor-scraper/cheerio-scraper",
        license: "Apache-2.0",
        about: "Crawls pages over plain HTTP, no browser, and runs a pageFunction on the parsed HTML.",
    },
    Known {
        name: "apify/playwright-scraper",
        repo: SCRAPERS,
        commit: SCRAPERS_AT,
        dir: "packages/actor-scraper/playwright-scraper",
        license: "Apache-2.0",
        about: "Crawls pages in headless Chromium through Playwright and runs a pageFunction in Node.",
    },
    Known {
        name: "apify/puppeteer-scraper",
        repo: SCRAPERS,
        commit: SCRAPERS_AT,
        dir: "packages/actor-scraper/puppeteer-scraper",
        license: "Apache-2.0",
        about: "Crawls pages in headless Chrome through Puppeteer and runs a pageFunction in Node.",
    },
    Known {
        name: "apify/camoufox-scraper",
        repo: SCRAPERS,
        commit: SCRAPERS_AT,
        dir: "packages/actor-scraper/camoufox-scraper",
        license: "Apache-2.0",
        about: "Crawls pages in Camoufox, a Firefox build, and runs a pageFunction in Node.",
    },
    Known {
        name: "apify/rag-web-browser",
        repo: "https://github.com/apify/rag-web-browser",
        commit: "8e3dba5d50a461c0fe0865050d8a06f751f03b2a",
        dir: "actors/apify_rag-web-browser",
        license: "Apache-2.0",
        about: "Searches Google, or opens a URL, and returns the pages' main content as Markdown.",
    },
];

/// An actor's code at one commit, on disk.
pub struct Actor {
    /// `user/name` for a catalog actor, else the name in its `actor.json`.
    pub name: String,
    pub commit: String,
    pub license: String,
    pub about: String,
    /// The actor's own directory, the one holding `.actor/`.
    pub dir: PathBuf,
    /// The checkout's root: nothing the actor names may point outside it.
    root: PathBuf,
    definition: Map<String, Value>,
}

/// Finds `spec`, a catalog name or `https://...git[#ref][:dir]`, cloning it into the cache if it
/// isn't there yet.
pub fn fetch(spec: &str) -> Result<Actor> {
    let (repo, reference, dir, known) = match CATALOG.iter().find(|k| k.name == spec) {
        Some(k) => (
            k.repo.to_string(),
            k.commit.to_string(),
            k.dir.to_string(),
            Some(k),
        ),
        None if spec.starts_with("https://") => {
            let (repo, fragment) = spec.split_once('#').unwrap_or((spec, ""));
            let (reference, dir) = fragment.split_once(':').unwrap_or((fragment, ""));
            (
                repo.to_string(),
                reference.to_string(),
                dir.to_string(),
                None,
            )
        }
        None => bail!(
            "{spec} is not in the catalog of open-source actors (`ssoxy-actors list`). The rest of \
             Apify's store hides its source, and its terms allow running it only on Apify. For an \
             actor whose source is open, give its Git URL: https://github.com/user/repo[#ref][:dir]"
        ),
    };
    let commit = resolve(&repo, &reference)?;
    let checkout = clone(&repo, &commit)?;
    let license = match known {
        Some(k) => k.license.to_string(),
        None => license(&checkout).with_context(|| {
            format!(
                "{repo} has no open-source license ssoxy-actors recognizes, so it won't copy and \
                 run it. Add a LICENSE file at its root."
            )
        })?,
    };
    let dir = inside(&checkout, &checkout.join(&dir))?;
    let definition = read_json(&dir.join(".actor/actor.json"))
        .with_context(|| format!("reading {spec}'s .actor/actor.json"))?;
    let Value::Object(definition) = definition else {
        bail!("{spec}'s .actor/actor.json is not an object");
    };
    let name = match known {
        Some(k) => k.name.to_string(),
        None => definition["name"].as_str().unwrap_or("actor").to_string(),
    };
    let about = match known {
        Some(k) => k.about.to_string(),
        None => definition
            .get("description")
            .or(definition.get("title"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    Ok(Actor {
        name,
        commit,
        license,
        about,
        dir,
        root: checkout,
        definition,
    })
}

impl Actor {
    /// The input schema: `input` in `actor.json` (a path or the schema itself), else the files the
    /// Apify CLI looks for.
    pub fn input_schema(&self) -> Result<Value> {
        let path = match self.definition.get("input") {
            Some(Value::Object(schema)) => return Ok(Value::Object(schema.clone())),
            Some(Value::String(path)) => self.at(path)?,
            _ => [
                ".actor/INPUT_SCHEMA.json",
                ".actor/input_schema.json",
                "INPUT_SCHEMA.json",
            ]
            .iter()
            .map(|p| self.dir.join(p))
            .find(|p| p.is_file())
            .context("the actor has no input schema")?,
        };
        read_json(&path)
    }

    /// The Dockerfile and the build context `actor.json` names, relative to `.actor/`.
    pub fn build(&self) -> Result<(PathBuf, PathBuf)> {
        let dockerfile = match self.definition.get("dockerfile").and_then(Value::as_str) {
            Some(path) => self.at(path)?,
            None => [".actor/Dockerfile", "Dockerfile"]
                .iter()
                .map(|p| self.dir.join(p))
                .find(|p| p.is_file())
                .context("the actor has no Dockerfile")?,
        };
        let context = match self
            .definition
            .get("dockerContextDir")
            .and_then(Value::as_str)
        {
            Some(path) => self.at(path)?,
            None => self.dir.clone(),
        };
        Ok((dockerfile, context))
    }

    /// The image's tag: the actor's name and commit, which pins what the image was built from.
    pub fn image(&self) -> String {
        let name: String = self
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        format!("ssoxy-actor-{name}:{}", &self.commit[..12])
    }

    /// The MCP tool's name, as Apify's MCP server names it: `user--name`.
    pub fn tool_name(&self) -> String {
        self.name.replace('/', "--").replace('.', "-dot-")
    }

    fn at(&self, relative: &str) -> Result<PathBuf> {
        inside(&self.root, &self.dir.join(".actor").join(relative))
    }
}

/// `path`, once it's sure to be inside `root`: an actor's `../..` may not reach the rest of the
/// disk.
fn inside(root: &Path, path: &Path) -> Result<PathBuf> {
    let path = dunce(
        path.canonicalize()
            .with_context(|| format!("{} is missing", path.display()))?,
    );
    ensure!(
        path.starts_with(dunce(root.canonicalize()?)),
        "{} is outside the actor's repository",
        path.display()
    );
    Ok(path)
}

/// Windows' `canonicalize` gives `\\?\C:\...`, which docker's CLI can't use as a build context.
fn dunce(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => path,
    }
}

/// The commit `reference` names in `repo`: itself when it is one, else what `git ls-remote` says
/// (`HEAD` when empty).
fn resolve(repo: &str, reference: &str) -> Result<String> {
    if reference.len() == 40 && reference.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(reference.to_ascii_lowercase());
    }
    let reference = if reference.is_empty() {
        "HEAD"
    } else {
        reference
    };
    let out = git(&[
        "ls-remote",
        repo,
        reference,
        &format!("refs/tags/{reference}^{{}}"),
    ])?;
    // A tag's peeled line, `^{}`, names the commit; an annotated tag's own line names the tag.
    let lines: Vec<&str> = out.lines().collect();
    let line = lines
        .iter()
        .find(|l| l.ends_with("^{}"))
        .or(lines.first())
        .with_context(|| format!("{repo} has no {reference}"))?;
    Ok(line
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string())
}

/// The repository at `commit`, cloned into the cache once.
fn clone(repo: &str, commit: &str) -> Result<PathBuf> {
    let slug: String = repo
        .trim_start_matches("https://")
        .trim_end_matches(".git")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = cache()?.join(slug).join(commit);
    if dir.join(".git").is_dir() {
        return Ok(dir);
    }
    let partial = dir.with_extension("partial");
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial)?;
    let at = partial.to_str().context("cache path is not UTF-8")?;
    eprintln!("ssoxy-actors: fetching {repo} at {commit}");
    git(&[
        "clone",
        "--quiet",
        "--filter=blob:none",
        "--no-checkout",
        repo,
        at,
    ])?;
    git(&[
        "-C",
        at,
        "-c",
        "advice.detachedHead=false",
        "checkout",
        "--quiet",
        commit,
    ])?;
    std::fs::rename(&partial, &dir)?;
    Ok(dir)
}

fn cache() -> Result<PathBuf> {
    Ok(dirs::cache_dir()
        .context("no cache directory")?
        .join("ssoxy")
        .join("actors"))
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .context("running git: install it")?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The OSI license the repository's LICENSE file holds, by the words each one's text starts with.
fn license(root: &Path) -> Result<String> {
    const KNOWN: &[(&str, &str)] = &[
        ("Apache License", "Apache-2.0"),
        ("Permission is hereby granted, free of charge", "MIT"),
        ("Mozilla Public License", "MPL-2.0"),
        ("GNU AFFERO GENERAL PUBLIC LICENSE", "AGPL"),
        ("GNU LESSER GENERAL PUBLIC LICENSE", "LGPL"),
        ("GNU GENERAL PUBLIC LICENSE", "GPL"),
        ("Redistribution and use in source and binary forms", "BSD"),
        ("Permission to use, copy, modify, and/or distribute", "ISC"),
        ("This is free and unencumbered software", "Unlicense"),
    ];
    let text = std::fs::read_dir(root)?
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            name.starts_with("LICENSE")
                || name.starts_with("LICENCE")
                || name.starts_with("COPYING")
        })
        .find_map(|e| std::fs::read_to_string(e.path()).ok())
        .context("no LICENSE file")?;
    KNOWN
        .iter()
        .find(|(words, _)| text.contains(words))
        .map(|(_, id)| id.to_string())
        .context("its LICENSE file holds no license ssoxy-actors knows")
}

fn read_json(path: &Path) -> Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_license_is_known_by_its_text() {
        let dir = tempfile::tempdir().unwrap();
        assert!(license(dir.path()).is_err());
        std::fs::write(dir.path().join("LICENSE.md"), "All rights reserved.").unwrap();
        assert!(license(dir.path()).is_err());
        std::fs::write(
            dir.path().join("LICENSE.md"),
            "\n  Apache License\n  Version 2.0",
        )
        .unwrap();
        assert_eq!(license(dir.path()).unwrap(), "Apache-2.0");
    }

    #[test]
    fn an_actor_cannot_point_outside_its_repository() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join("a/.actor")).unwrap();
        assert!(inside(repo.path(), &repo.path().join("a/.actor/..")).is_ok());
        assert!(inside(repo.path(), &repo.path().join("a/.actor/../../..")).is_err());
    }

    #[test]
    fn a_closed_store_actor_is_refused_with_the_way_out() {
        let err = fetch("harvestapi/linkedin-profile-scraper")
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("not in the catalog") && err.contains("Git URL"),
            "{err}"
        );
    }

    #[test]
    fn catalog_names_are_unique_and_pinned() {
        for (i, k) in CATALOG.iter().enumerate() {
            assert_eq!(k.commit.len(), 40, "{}", k.name);
            assert!(CATALOG[..i].iter().all(|o| o.name != k.name), "{}", k.name);
        }
    }
}
