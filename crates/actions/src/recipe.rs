//! The recipe format: one action on one site, as data. See docs/adr/0019-agent-actions.md.
//!
//! A recipe can't run script or type: it reads pages, clicks what matches a selector, and checks
//! what the page says. Everything it may do happens on its own `origins`.
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

/// A site's actions, by name: the `actions` member of its catalog file.
pub type Actions = BTreeMap<String, Action>;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    /// What the action does, as a heading: "Claim the free games on GOG".
    pub title: String,
    /// What it changes in the user's account, in a sentence the user reads before saying yes.
    pub effect: String,
    /// The only origins its pages and clicks may be on, such as `https://www.gog.com`.
    pub origins: Vec<Url>,
    /// Matches only while the user is signed in to the site.
    #[serde(default)]
    pub signed_in: Option<Target>,
    /// Matches only while the user is signed out. Either this or `signed_in` tells ssoxy to send
    /// the user to sign in, instead of clicking on.
    #[serde(default)]
    pub signed_out: Option<Target>,
    /// Pages only the user may deal with: linking an account, an age gate, a parental PIN.
    #[serde(default)]
    pub needs_you: Vec<Wall>,
    /// Reads what the action could do now. Read-only.
    pub list: List,
    /// Run once per item the user confirmed, with `{url}`, `{id}` and the item's other fields
    /// filled in.
    pub steps: Vec<Step>,
}

/// Something on the page that hands the action over to the user.
// No `deny_unknown_fields`: serde does not support it next to `flatten`.
#[derive(Debug, Clone, Deserialize)]
pub struct Wall {
    #[serde(flatten)]
    pub target: Target,
    /// What the user has to do, said to them: "Link your Epic Games account on Luna".
    pub why: String,
}

/// Where the items come from.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum List {
    /// A rendered page, one item per element.
    Page(PageList),
    /// A public JSON endpoint, one item per array element.
    Json(JsonList),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageList {
    pub url: Url,
    /// Matches once the items are on the page.
    #[serde(default)]
    pub ready: Option<String>,
    /// Matches each item.
    pub each: String,
    /// Each item's fields: `id`, `title` and `url` at least; `until` and `terms` where the site
    /// shows them. Links are made absolute against the page's URL.
    pub fields: BTreeMap<String, Field>,
    /// Matches inside an item the user already has.
    #[serde(default)]
    pub done: Option<Target>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonList {
    pub url: Url,
    /// JSON pointer to the array of items.
    pub each: String,
    /// Each field: JSON pointers into an item, the first one that has a value wins.
    pub fields: BTreeMap<String, Vec<String>>,
    /// Fields made from other fields: `"url": "https://store.example/p/{slug}"`.
    #[serde(default)]
    pub templates: BTreeMap<String, String>,
    /// All must hold for an item to be listed.
    #[serde(default)]
    pub when: Vec<Cond>,
}

/// A condition on a JSON item.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cond {
    pub pointer: String,
    /// The value equals this.
    #[serde(default)]
    pub equals: Option<serde_json::Value>,
    /// The value is there (true) or not (false).
    #[serde(default)]
    pub exists: Option<bool>,
    /// The value is a date already past (true) or still ahead (false).
    #[serde(default)]
    pub past: Option<bool>,
}

/// A value read from an item's element: an attribute, or its text when `attr` is left out. A
/// bare string is a selector whose text is read.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Field {
    Text(String),
    Full {
        /// Under the item; the item itself when left out.
        #[serde(default)]
        css: Option<String>,
        #[serde(default)]
        attr: Option<String>,
        /// Words to cut from the end, like " giveaway" after GOG's game names.
        #[serde(default)]
        strip: Option<String>,
    },
}

/// Elements that match `css` and, when given, whose text contains `text` (case ignored). A
/// bare string is a selector.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(from = "TargetDef")]
pub struct Target {
    pub css: String,
    pub text: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TargetDef {
    Css(String),
    Full {
        css: String,
        #[serde(default)]
        text: Option<String>,
    },
}

impl From<TargetDef> for Target {
    fn from(d: TargetDef) -> Target {
        match d {
            TargetDef::Css(css) => Target { css, text: None },
            TargetDef::Full { css, text } => Target { css, text },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Load a page, a template over the item's fields.
    Goto(String),
    /// Read and click inside the iframe that matches, until the next `goto`. Checkout forms
    /// often sit in one, on another origin (Epic's is `payment-website-pci.ol.epicgames.com`);
    /// that origin must be one of the action's too.
    Frame(String),
    /// Wait until the target is on the page.
    Wait(Target),
    Click(Click),
    /// What success looks like: wait until it holds, or the item failed.
    Expect(Expect),
    /// A known end: when the target is on the page, the item ends here with `outcome`.
    StopIf(StopIf),
}

// No `deny_unknown_fields`: serde does not support it next to `flatten`.
#[derive(Debug, Clone, Deserialize)]
pub struct Click {
    #[serde(flatten)]
    pub target: Target,
    /// Before clicking, this element must be on the page and show a price of zero: "Free",
    /// "R$ 0,00". Anything else stops the action and hands it to the user.
    #[serde(default)]
    pub free: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Expect {
    /// The target appears.
    Shown(Target),
    /// The target goes away, like the button that was clicked.
    Gone(Target),
}

// No `deny_unknown_fields`: serde does not support it next to `flatten`.
#[derive(Debug, Clone, Deserialize)]
pub struct StopIf {
    #[serde(flatten)]
    pub target: Target,
    /// `done` (nothing left to do, such as a game already in the library) or `needs_you`.
    pub outcome: Stop,
    /// Said to the user.
    pub why: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    Done,
    NeedsYou,
}

impl Action {
    /// Checks what serde can't: origins, templates, and that every step stays on the origins.
    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::{bail, ensure};
        ensure!(
            !self.origins.is_empty(),
            "an action needs at least one origin"
        );
        for o in &self.origins {
            ensure!(
                o.scheme() == "https" && o.path() == "/" && o.query().is_none(),
                "origin {o} must be https://host with no path"
            );
        }
        let list_url = match &self.list {
            List::Page(p) => {
                for f in ["id", "title", "url"] {
                    ensure!(p.fields.contains_key(f), "the list has no `{f}` field");
                }
                &p.url
            }
            List::Json(j) => {
                for f in ["id", "title", "url"] {
                    ensure!(
                        j.fields.contains_key(f) || j.templates.contains_key(f),
                        "the list has no `{f}` field"
                    );
                }
                &j.url
            }
        };
        ensure!(
            list_url.scheme() == "https",
            "the list must be read over https"
        );
        if let List::Page(_) = self.list {
            ensure!(
                self.allows(list_url),
                "the list page {list_url} is outside the origins"
            );
        }
        ensure!(!self.steps.is_empty(), "an action needs steps");
        for s in &self.steps {
            if let Step::Goto(t) = s {
                // A template may only fill in the path: the origin is fixed in the recipe, or
                // the whole URL is the item's own (checked against the origins when it runs).
                if t != "{url}" {
                    let probe = t.replace(['{', '}'], "");
                    let Ok(u) = Url::parse(&probe) else {
                        bail!("goto `{t}` is not a URL or {{url}}");
                    };
                    ensure!(self.allows(&u), "goto `{t}` is outside the origins");
                    ensure!(
                        t.find('{')
                            .is_none_or(|i| i > u.origin().ascii_serialization().len()),
                        "goto `{t}` fills in its origin"
                    );
                }
            }
        }
        ensure!(
            self.steps.iter().any(|s| matches!(s, Step::Expect(_))),
            "an action must say what success looks like (an `expect` step)"
        );
        Ok(())
    }

    /// Whether `url` is on one of the action's origins.
    pub fn allows(&self, url: &Url) -> bool {
        self.origins.iter().any(|o| o.origin() == url.origin())
    }
}

/// Fills `{name}` in `template` from `fields`. Unknown names stay as they are.
pub fn fill(template: &str, fields: &BTreeMap<String, String>) -> String {
    let mut out = template.to_owned();
    for (k, v) in fields {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}
