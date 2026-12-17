//! The recipe format: one thing an agent may do in the user's signed-in session on one site, as
//! data. See docs/adr/0019-agent-actions.md.
//!
//! A recipe can't run script or type. It reads pages and public JSON, clicks what matches a
//! selector, and checks what the page says. Everything it does happens on its own `origins`; its
//! `params` only go into URLs.
use anyhow::{Result, bail, ensure};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

/// A site's actions, by name: the `actions` member of its catalog file.
pub type Actions = BTreeMap<String, Action>;

/// The most items one site may be acted on per day, whatever a recipe asks for.
pub const PER_DAY_MAX: u32 = 50;
/// The pseudo-classes dom_query adds to CSS, which a browser's querySelector rejects.
const DOM_QUERY_ONLY: [&str; 3] = [":has-text(", ":contains(", ":only-text"];
/// Items per site per day when a recipe doesn't say.
pub const PER_DAY: u32 = 20;
/// The least time between two clicks on one site, whatever a recipe asks for.
pub const PACE_MIN_MS: u64 = 1000;
/// The time between two clicks on one site when a recipe doesn't say.
pub const PACE_MS: u64 = 3000;
/// The longest value a param may take.
pub const PARAM_MAX_LEN: usize = 200;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Action {
    /// What the action does, as a heading: "Claim the free game on GOG".
    pub title: String,
    /// What it changes in the user's account, in a sentence the user reads before saying yes.
    pub effect: String,
    /// The only origins its pages, frames and clicks may be on, such as `https://www.gog.com`.
    #[schemars(with = "Vec<String>")]
    pub origins: Vec<Url>,
    /// Values the agent supplies, by name. The user sees each one, verbatim, before saying yes.
    #[serde(default)]
    pub params: BTreeMap<String, Param>,
    /// Matches only while the user is signed in to the site.
    #[serde(default)]
    pub signed_in: Option<Target>,
    /// Matches only while the user is signed out. Either this or `signed_in` tells ssoxy to send
    /// the user to sign in, instead of going on.
    #[serde(default)]
    pub signed_out: Option<Target>,
    /// Pages only the user may deal with: linking an account, an age gate, a parental PIN.
    #[serde(default)]
    pub needs_user: Vec<Wall>,
    /// The site's own captcha or bot check, as selectors: a match counts, as the built-in
    /// captchas do, only while the browser renders it, since a site keeps one in the page,
    /// hidden, until it needs it. A page read without a browser to judge that counts none.
    #[serde(default)]
    pub challenge: Vec<String>,
    /// The site's own payment form or page, as selectors, for what the built-in signs of
    /// payment miss: a match stops the item there, with nothing more clicked, and is never
    /// waited for.
    #[serde(default)]
    pub payment: Vec<String>,
    /// The order total, which must read zero: any other amount halts. In a built-in recipe, a
    /// button that reads like a purchase ("Place order", "Comprar") is clicked only while it
    /// shows zero; a recipe the user added never clicks one.
    #[serde(default)]
    pub zero: Option<Target>,
    /// What the action could be done to now, read-only. Without one, the action runs once.
    #[serde(default)]
    pub list: Option<List>,
    /// Run once per item the user confirmed, with the item's fields and the params filled in.
    pub steps: Vec<Step>,
    #[serde(default)]
    pub limits: Limits,
}

/// A value the agent gives the action: a store's name, a search term.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Param {
    /// Said to the agent and shown to the user.
    pub title: String,
    /// At most this many characters ([`PARAM_MAX_LEN`] when left out, and never more).
    #[serde(default)]
    pub max_length: Option<usize>,
}

/// How fast and how much the action may act, within ssoxy's hard limits.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct Limits {
    #[serde(default)]
    pub per_day: Option<u32>,
    #[serde(default)]
    pub pace_ms: Option<u64>,
}

/// Something on the page that hands the action over to the user.
#[derive(Debug, Clone, Deserialize)]
pub struct Wall {
    #[serde(flatten)]
    pub target: Target,
    /// What the user has to do, said to them: "Link your Epic Games account on Luna".
    pub why: String,
}

/// Where the items come from. URLs may hold the params, as `{name}`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum List {
    /// A rendered page, one item per element.
    Page(PageList),
    /// A public JSON endpoint, one item per array element.
    Json(JsonList),
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PageList {
    pub url: String,
    /// Matches once the items are on the page.
    #[serde(default)]
    pub ready: Option<String>,
    /// Matches each item.
    pub each: String,
    /// Each item's fields: `id` and `title` at least, `url` for steps that go to it. `until` and
    /// `notes` (the site's own words about what acting implies) are shown to the user. Links are
    /// made absolute against the page's URL.
    pub fields: BTreeMap<String, Field>,
    /// States other than `open`, by name, each matched inside the item: the first that matches
    /// wins. Only `open` items can be acted on.
    #[serde(default)]
    pub states: BTreeMap<String, Target>,
    /// Rows whose `id` reads the same are different things, such as two coupons worded alike:
    /// each after the first gets ` #2`, ` #3` on its id and title, in page order, skipping a
    /// number whose id another row already has; on the title it goes after the title's cut.
    /// Without it they are one thing shown twice (Luna's "top" and "all" rows), listed once.
    #[serde(default)]
    pub distinct: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct JsonList {
    pub url: String,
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
    /// States other than `open`, by name: the first whose conditions all hold wins.
    #[serde(default)]
    pub states: BTreeMap<String, Vec<Cond>>,
}

/// A condition on a JSON item.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Cond {
    pub pointer: String,
    /// The value equals this.
    #[serde(default)]
    pub equals: Option<serde_json::Value>,
    /// The value is a date already past (true) or still ahead (false).
    #[serde(default)]
    pub past: Option<bool>,
}

/// A value read from an item's element: an attribute, or its text when `attr` is left out. A
/// bare string is a selector whose text is read.
#[derive(Debug, Clone)]
pub enum Field {
    Text(String),
    Full {
        /// Under the item; the item itself when left out.
        css: Option<String>,
        attr: Option<String>,
        /// Words to cut from the end, like " giveaway" after GOG's game names.
        strip: Option<String>,
        /// Read every element `css` matches, in page order, and join their values with this:
        /// for an id no one element holds, like a coupon's title and what it applies to. Each
        /// element's text has a space between its text nodes ("Compra mínima" "R$" "200").
        join: Option<String>,
    },
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Full {
            css: Option<String>,
            attr: Option<String>,
            strip: Option<String>,
            join: Option<String>,
        }
        use serde::de::Error;
        Ok(match serde_json::Value::deserialize(d)? {
            serde_json::Value::String(s) => Field::Text(s),
            v => {
                let f: Full = crate::sites::lenient(v, "a field").map_err(D::Error::custom)?;
                Field::Full {
                    css: f.css,
                    attr: f.attr,
                    strip: f.strip,
                    join: f.join,
                }
            }
        })
    }
}

/// Elements that match `css` and, when given, whose text contains `text` (case ignored). A
/// bare string is a selector.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(from = "TargetDef")]
pub struct Target {
    pub css: String,
    pub text: Option<String>,
    /// Only inside the item's own row of the list page, for items that have no page of their
    /// own (a coupon's card): see [`crate::actions::list::row`]. Steps only.
    pub in_item: bool,
}

enum TargetDef {
    Css(String),
    Full {
        css: String,
        text: Option<String>,
        in_item: bool,
    },
}

impl<'de> Deserialize<'de> for TargetDef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Full {
            css: String,
            #[serde(default)]
            text: Option<String>,
            #[serde(default)]
            in_item: bool,
        }
        use serde::de::Error;
        Ok(match serde_json::Value::deserialize(d)? {
            serde_json::Value::String(css) => TargetDef::Css(css),
            v => {
                let f: Full = crate::sites::lenient(v, "a target").map_err(D::Error::custom)?;
                TargetDef::Full {
                    css: f.css,
                    text: f.text,
                    in_item: f.in_item,
                }
            }
        })
    }
}

impl From<TargetDef> for Target {
    fn from(d: TargetDef) -> Target {
        match d {
            TargetDef::Css(css) => Target {
                css,
                text: None,
                in_item: false,
            },
            TargetDef::Full { css, text, in_item } => Target { css, text, in_item },
        }
    }
}

/// A target, or a list of them, as a `wait` takes it.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "AnyOfDef")]
pub struct AnyOf(pub Vec<Target>);

#[derive(Deserialize)]
#[serde(untagged)]
enum AnyOfDef {
    One(Target),
    Many(Vec<Target>),
}

impl From<AnyOfDef> for AnyOf {
    fn from(d: AnyOfDef) -> AnyOf {
        match d {
            AnyOfDef::One(t) => AnyOf(vec![t]),
            AnyOfDef::Many(ts) => AnyOf(ts),
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Load a page: a URL template over the item's fields and the params.
    Goto(String),
    /// Read and click inside the iframe that matches, until the next `goto`. Checkout forms
    /// often sit in one, on another origin, which must be one of the action's too.
    Frame(String),
    /// Wait until the target is on the page; given a list, until any of them is.
    Wait(AnyOf),
    Click(Target),
    /// What success looks like: wait until it holds, or the item failed.
    Expect(Expect),
    /// A known end: when the target is on the page, the item ends here with `outcome`.
    StopIf(StopIf),
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    /// The target appears.
    Shown(Target),
    /// The target goes away, like the button that was clicked.
    Gone(Target),
    /// The tab leaves the action's origins, as a hand-off to another site does (a cashback
    /// site sending you to the store). Nothing is read or clicked there: it must be the last
    /// step.
    Away,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StopIf {
    #[serde(flatten)]
    pub target: Target,
    /// `done` (nothing left to do, such as a game already in the library) or `needs_user`.
    pub outcome: Stop,
    /// Said to the user.
    pub why: String,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    Done,
    NeedsUser,
}

/// The members of a target written as an object.
fn target_members() -> serde_json::Value {
    serde_json::json!({
        "css": { "type": "string" },
        "text": { "type": "string", "description": "Only elements whose text contains this, case ignored." },
        "in_item": { "type": "boolean", "description": "Only inside the item's own row of the list page. Steps only." }
    })
}

impl JsonSchema for Target {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Target".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "Elements that match `css` and, when given, whose text contains `text` (case ignored). A bare string is a selector.",
            "anyOf": [
                { "type": "string" },
                { "type": "object", "properties": target_members(), "required": ["css"] }
            ]
        })
    }
}

impl JsonSchema for AnyOf {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "AnyOf".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let one = generator.subschema_for::<Target>();
        json_schema!({
            "description": "A target, or a list of them, as a `wait` takes it.",
            "anyOf": [one, { "type": "array", "items": one }]
        })
    }
}

impl JsonSchema for Field {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Field".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A value read from an item's element: an attribute, or its text when `attr` is left out. A bare string is a selector whose text is read.",
            "anyOf": [
                { "type": "string" },
                {
                    "type": "object",
                    "properties": {
                        "css": { "type": "string" },
                        "attr": { "type": "string" },
                        "strip": { "type": "string" },
                        "join": { "type": "string" }
                    }
                }
            ]
        })
    }
}

/// A target's members next to `members`, for the two types that flatten one.
fn with_target(description: &str, members: serde_json::Value, required: &[&str]) -> Schema {
    let mut properties = target_members();
    properties
        .as_object_mut()
        .expect("an object")
        .extend(members.as_object().expect("an object").clone());
    let mut required = required.to_vec();
    required.push("css");
    json_schema!({
        "description": description,
        "type": "object",
        "properties": properties,
        "required": required
    })
}

impl JsonSchema for Wall {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Wall".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        with_target(
            "Something on the page that hands the action over to the user.",
            serde_json::json!({ "why": { "type": "string", "description": "What the user has to do, said to them." } }),
            &["why"],
        )
    }
}

impl JsonSchema for StopIf {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "StopIf".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let outcome = generator.subschema_for::<Stop>();
        with_target(
            "Stops the action when the target is on the page.",
            serde_json::json!({
                "outcome": outcome,
                "why": { "type": "string", "description": "Said to the user." }
            }),
            &["outcome", "why"],
        )
    }
}

impl Action {
    /// Checks what serde can't: origins, templates, params and limits.
    pub fn validate(&self) -> Result<()> {
        line("`title`", &self.title, 120)?;
        line("`effect`", &self.effect, 300)?;
        ensure!(
            !self.origins.is_empty(),
            "an action needs at least one origin"
        );
        for o in &self.origins {
            // A user name or fragment can make an origin read as another host.
            ensure!(
                o.scheme() == "https"
                    && o.path() == "/"
                    && o.query().is_none()
                    && o.fragment().is_none()
                    && o.username().is_empty()
                    && o.password().is_none(),
                "origin {o} must be https://host, with no path, user name or fragment"
            );
        }
        for (name, p) in &self.params {
            ensure!(
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "param `{name}` must be letters, digits and _"
            );
            line(&format!("param `{name}`'s `title`"), &p.title, 120)?;
            ensure!(
                p.max_length.is_none_or(|m| m <= PARAM_MAX_LEN),
                "param `{name}` may be at most {PARAM_MAX_LEN} characters"
            );
        }
        if let Some(l) = self.limits.per_day {
            ensure!(
                l <= PER_DAY_MAX,
                "limits.per_day may be at most {PER_DAY_MAX}"
            );
        }
        if let Some(p) = self.limits.pace_ms {
            ensure!(
                p >= PACE_MIN_MS,
                "limits.pace_ms must be at least {PACE_MIN_MS}"
            );
        }
        match &self.list {
            Some(List::Page(p)) => {
                for f in ["id", "title"] {
                    ensure!(p.fields.contains_key(f), "the list has no `{f}` field");
                }
                self.template_on_origins(&p.url, "the list page")?;
            }
            Some(List::Json(j)) => {
                for f in ["id", "title"] {
                    ensure!(
                        j.fields.contains_key(f) || j.templates.contains_key(f),
                        "the list has no `{f}` field"
                    );
                }
                // A public endpoint, read without the user's session: any https host.
                self.template_fixed_host(&j.url, "the list")?;
            }
            None => {}
        }
        // A state's name is each item's `state` in what the agent reads.
        let states: Vec<&String> = match &self.list {
            Some(List::Page(p)) => p.states.keys().collect(),
            Some(List::Json(j)) => j.states.keys().collect(),
            None => vec![],
        };
        for n in states {
            ensure!(
                !n.is_empty()
                    && n.bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_')),
                "state {n:?} must be lowercase letters, digits and _"
            );
        }
        if let Some(List::Page(p)) = &self.list {
            for f in p.fields.values() {
                if let Field::Full { join: Some(j), .. } = f {
                    line("a field's `join`", j, 20)?;
                }
            }
        }
        ensure!(!self.steps.is_empty(), "an action needs steps");
        for w in &self.needs_user {
            line("a `needs_user` `why`", &w.why, 300)?;
        }
        for (n, s) in self.steps.iter().enumerate() {
            match s {
                Step::StopIf(s) => line("a `stop_if` `why`", &s.why, 300)?,
                Step::Goto(t) if t == "{url}" => ensure!(
                    self.list.is_some(),
                    "goto {{url}} needs a list whose items have a url"
                ),
                Step::Goto(t) => self.template_on_origins(t, "goto")?,
                Step::Expect(Expect::Away) => ensure!(
                    n + 1 == self.steps.len(),
                    "`expect: away` must be the last step"
                ),
                Step::Wait(w) => ensure!(!w.0.is_empty(), "a `wait` needs a target"),
                _ => {}
            }
        }
        ensure!(
            self.steps.iter().any(|s| matches!(s, Step::Expect(_))),
            "an action must say what success looks like (an `expect` step)"
        );
        // A row is where an item shows on its list page: only steps, which run on one item, have
        // one to look in.
        for t in self.targets().into_iter().filter(|t| t.in_item) {
            ensure!(
                self.step_targets().any(|s| std::ptr::eq(s, t)),
                "`in_item` is for steps' targets only"
            );
            ensure!(
                matches!(self.list, Some(List::Page(_))),
                "`in_item` needs a list read from a page, whose rows the items are"
            );
        }
        // Shown to the agent and the user when a step fails.
        for t in self.targets() {
            if let Some(text) = &t.text {
                line("a target's `text`", text, 120)?;
            }
        }
        for (what, css, browser) in self.selectors() {
            ensure!(
                !invisible(css),
                "{what}: a selector can't hold control or invisible formatting characters"
            );
            dom_query::Matcher::new(css)
                .map_err(|e| anyhow::anyhow!("{what}: {css:?} is not a selector ({e:?})"))?;
            // ssoxy reads pages with dom_query, but the browser's querySelector, which runs some
            // selectors too, rejects dom_query's own pseudo-classes.
            // shortcut: a substring check, which escapes get past and a quoted value trips, both
            // failing safe; dom_query keeps its parsed selector private, so walking it needs a
            // second parser.
            let lower = css.to_ascii_lowercase();
            if let Some(p) = DOM_QUERY_ONLY
                .iter()
                .find(|p| browser && lower.contains(*p))
            {
                let advice = match what {
                    "steps.click" | "zero" => "; use `text`",
                    _ => "",
                };
                bail!("{what}: {css:?} uses `{p}`, which browsers don't support{advice}");
            }
        }
        Ok(())
    }

    /// Every selector the action uses, with where, and whether the browser's querySelector runs
    /// it (what a click aims at, a frame to enter, the total beside a click, the site's captcha,
    /// a list page's `ready`) or only ssoxy's reader.
    fn selectors(&self) -> Vec<(&'static str, &str, bool)> {
        let mut all: Vec<(&str, &str, bool)> = [
            ("signed_in", &self.signed_in, false),
            ("signed_out", &self.signed_out, false),
            ("zero", &self.zero, true),
        ]
        .into_iter()
        .filter_map(|(what, t, browser)| Some((what, t.as_ref()?.css.as_str(), browser)))
        .collect();
        all.extend(
            self.needs_user
                .iter()
                .map(|w| ("needs_user", w.target.css.as_str(), false)),
        );
        all.extend(
            self.challenge
                .iter()
                .map(|c| ("challenge", c.as_str(), true)),
        );
        all.extend(self.payment.iter().map(|c| ("payment", c.as_str(), false)));
        if let Some(List::Page(p)) = &self.list {
            all.extend(p.ready.iter().map(|r| ("list.ready", r.as_str(), true)));
            all.push(("list.each", &p.each, false));
            for f in p.fields.values() {
                match f {
                    Field::Text(css) | Field::Full { css: Some(css), .. } => {
                        all.push(("list.fields", css, false));
                    }
                    Field::Full { css: None, .. } => {}
                }
            }
            all.extend(
                p.states
                    .values()
                    .map(|t| ("list.states", t.css.as_str(), false)),
            );
        }
        for s in &self.steps {
            let (what, css, browser): (_, Vec<&str>, _) = match s {
                Step::Frame(css) => ("steps.frame", vec![css], true),
                Step::Wait(w) => (
                    "steps.wait",
                    w.0.iter().map(|t| t.css.as_str()).collect(),
                    false,
                ),
                Step::Click(t) => ("steps.click", vec![&t.css], true),
                Step::StopIf(s) => ("steps.stop_if", vec![&s.target.css], false),
                Step::Expect(Expect::Shown(t) | Expect::Gone(t)) => {
                    ("steps.expect", vec![&t.css], false)
                }
                Step::Goto(_) | Step::Expect(Expect::Away) => continue,
            };
            all.extend(css.into_iter().map(|c| (what, c, browser)));
        }
        all
    }

    /// Every target the action looks for.
    fn targets(&self) -> Vec<&Target> {
        let mut all: Vec<&Target> = [&self.signed_in, &self.signed_out, &self.zero]
            .into_iter()
            .flatten()
            .collect();
        all.extend(self.needs_user.iter().map(|w| &w.target));
        if let Some(List::Page(p)) = &self.list {
            all.extend(p.states.values());
        }
        all.extend(self.step_targets());
        all
    }

    /// The targets the steps look for.
    fn step_targets(&self) -> impl Iterator<Item = &Target> {
        self.steps.iter().flat_map(|s| match s {
            Step::Wait(w) => w.0.iter().collect(),
            Step::Click(t) => vec![t],
            Step::StopIf(s) => vec![&s.target],
            Step::Expect(Expect::Shown(t) | Expect::Gone(t)) => vec![t],
            Step::Frame(_) | Step::Goto(_) | Step::Expect(Expect::Away) => vec![],
        })
    }

    /// Whether it ends by handing the user to another site (`expect: away`), where they carry on
    /// in the tab it leaves them: in their own browser only.
    pub fn hands_off(&self) -> bool {
        matches!(self.steps.last(), Some(Step::Expect(Expect::Away)))
    }

    /// Whether `url` is on one of the action's origins.
    pub fn allows(&self, url: &Url) -> bool {
        self.origins.iter().any(|o| o.origin() == url.origin())
    }

    /// A URL template whose host is fixed and on the origins.
    fn template_on_origins(&self, t: &str, what: &str) -> Result<()> {
        let u = self.template_fixed_host(t, what)?;
        ensure!(self.allows(&u), "{what} `{t}` is outside the origins");
        Ok(())
    }

    /// A URL template that may fill in a path or query, but never its scheme or host.
    fn template_fixed_host(&self, t: &str, what: &str) -> Result<Url> {
        let Ok(u) = Url::parse(&t.replace(['{', '}'], "")) else {
            bail!("{what} `{t}` is not a URL");
        };
        ensure!(u.scheme() == "https", "{what} `{t}` must be https");
        let origin_len = u.origin().ascii_serialization().len();
        ensure!(
            t.find('{').is_none_or(|i| i > origin_len),
            "{what} `{t}` fills in its host"
        );
        Ok(u)
    }

    /// Checks the agent's values against the declared params: each one given, no others, no
    /// control characters, line separators or invisible characters, no `.` or `..` that a URL would
    /// resolve away, within its length.
    pub fn check_params(&self, given: &BTreeMap<String, String>) -> Result<()> {
        for k in given.keys() {
            ensure!(
                self.params.contains_key(k),
                "this action takes no param `{k}`"
            );
        }
        for (name, p) in &self.params {
            let Some(v) = given.get(name) else {
                bail!("missing param `{name}`: {}", p.title);
            };
            ensure!(!v.trim().is_empty(), "param `{name}` is empty");
            ensure!(
                !v.chars().any(char::is_control),
                "param `{name}` holds a control character"
            );
            // Bidi overrides and zero-width characters show the user one value and send another.
            ensure!(
                !invisible(v),
                "param `{name}` holds a line separator or an invisible character"
            );
            ensure!(!dot_segment(v), "param `{name}` can't be `.` or `..`");
            let max = p.max_length.unwrap_or(PARAM_MAX_LEN).min(PARAM_MAX_LEN);
            ensure!(
                v.chars().count() <= max,
                "param `{name}` is over {max} characters"
            );
        }
        Ok(())
    }

    pub fn per_day(&self) -> u32 {
        self.limits.per_day.unwrap_or(PER_DAY).min(PER_DAY_MAX)
    }

    pub fn pace(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.limits.pace_ms.unwrap_or(PACE_MS).max(PACE_MIN_MS))
    }
}

/// Fills `{name}` in `template` from `fields`, in one pass: a value is never read again, so one
/// that holds another field's `{name}` stays as it is. Unknown names stay as they are.
pub fn fill(template: &str, fields: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let known = tail
            .find('}')
            .and_then(|close| fields.get(&tail[1..close]).map(|v| (close, v)));
        match known {
            Some((close, v)) => {
                out.push_str(v);
                rest = &tail[close + 1..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Unicode's format characters (bidi controls, zero-width joiners) and line and paragraph
/// separators: invisible, or shown other than they read.
static INVISIBLE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{Cf}\p{Zl}\p{Zp}]").expect("a valid regex"));

/// Whether `text` holds a character that breaks the line, hides text or reorders it: those above,
/// plus what a site's `name` may not hold either (controls, Hangul fillers, variation selectors).
fn invisible(text: &str) -> bool {
    text.chars().any(crate::sites::hidden) || INVISIBLE.is_match(text)
}

/// Checks that `text`, which the user reads as the catalog wrote it, is one plain line of at most
/// `max` characters: nothing that breaks the line, hides text or reorders it.
pub fn line(what: &str, text: &str, max: usize) -> Result<()> {
    ensure!(!text.trim().is_empty(), "{what} is empty");
    ensure!(
        !invisible(text),
        "{what} must be one line, with no control characters or invisible formatting ones"
    );
    ensure!(
        text.chars().count() <= max,
        "{what} may be at most {max} characters"
    );
    Ok(())
}

/// A path segment `.` or `..`, which a URL resolves away. Percent-encoding leaves dots as they
/// are, and encodes the `%` of a `%2e`.
fn dot_segment(v: &str) -> bool {
    v == "." || v == ".."
}

/// Fills a URL template: params are percent-encoded, so a value can't add a path, a query or
/// another host, nor be `.` or `..`; the item's own fields (read from the site) go in as they
/// are.
pub fn fill_url(
    template: &str,
    fields: &BTreeMap<String, String>,
    params: &BTreeMap<String, String>,
) -> Result<Url> {
    if let Some(k) = params.iter().find_map(|(k, v)| dot_segment(v).then_some(k)) {
        bail!("param `{k}` can't be `.` or `..`");
    }
    let encoded: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| {
            let e: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            (k.clone(), e.replace('+', "%20"))
        })
        .collect();
    let filled = fill(&fill(template, &encoded), fields);
    Ok(Url::parse(&filled)?)
}
