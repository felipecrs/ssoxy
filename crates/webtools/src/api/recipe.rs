//! The format of an API tool (ADR 0076), and the checks a file passes when it loads: what would
//! otherwise only fail on a live call (a bad pointer, a placeholder nothing fills, a host that a
//! param could change) fails when the catalog loads, or in `ssoxy web catalog add`.
use super::body::{self, Given};
use crate::actions::recipe::line;
use crate::sites::{Site, hidden, shown};
use anyhow::{Result, bail, ensure};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

/// A site's API tools, by name: the `tools` member of its catalog entry. The MCP tool is called
/// `<entry id>_<name>`.
pub type Tools = BTreeMap<String, Tool>;

/// The longest title or one-line text.
pub const TITLE_MAX: usize = 120;
/// The longest `about`: what a tool does, or where a setting is found.
pub const ABOUT_MAX: usize = 300;
/// The longest value of a string param or a setting.
pub const VALUE_MAX: usize = 200;
/// The most items of a list param.
pub const LIST_MAX: usize = 50;
/// The most items a tool's list holds when its `max` doesn't say.
pub const RESULT_DEFAULT: usize = 100;
/// The most items a tool's list may hold, whatever its `max` says.
pub const RESULT_MAX: usize = 200;
/// The most items of a list inside an item, whatever its `max` says.
pub const NESTED_MAX: usize = 50;
/// The prefix an MCP host puts before a tool's name, for a server called `ssoxy`: `mcp__ssoxy__`.
const HOST_PREFIX: &str = "mcp__ssoxy__";
/// The longest `<entry id>_<tool>` is: hosts refuse a name over 64 characters, and the one they
/// build is `mcp__<server>__<name>`. A server with a longer name than `ssoxy` takes more of it.
pub const NAME_MAX: usize = 64 - HOST_PREFIX.len();
/// Names a param can't have: `item` is the list item in a `fill`'s `each`, and `url` and `site` are
/// the arguments of any tool that `ssoxy web mcp` writes into its log (the host of a `url`, the id
/// of a `site`: ADR 0044), which a param of the same name would put there.
const RESERVED: [&str; 3] = ["item", "url", "site"];
/// The most values an `only` lists.
pub const ONLY_MAX: usize = 50;
/// The most params a tool has: the person adding the file reads them on one line.
const PARAMS_MAX: usize = 32;
/// The most values one item of a result can hold, counting every element of its lists at the most
/// they hold. An item is built whole before it is measured, and this bounds the one that goes
/// over the cap. Google Home's `get_device_state` is the largest: 5051 (50 traits of 50 parameters).
const LEAVES_MAX: usize = 8192;
/// The most bytes of a request body template.
const BODY_MAX: usize = 16 * 1024;
/// The most bytes of a body once its `fill`s are made, at their largest: the template, a value of
/// the most characters for each place, and a copy of `each` for each item of the most items.
const FILLED_MAX: usize = 64 * 1024;
/// Headers a recipe can't set: the session is the credential, and `ssoxy request` refuses them.
const REFUSED: [&str; 5] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "host",
    "content-length",
];

/// What a tool does to the service. Only `read` is served: a tool that changes the user's
/// account needs the confirmation of ADR 0019, which API tools don't have yet.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Reads the user's data; needs no confirmation.
    #[default]
    Read,
    /// Changes the user's account. The file is refused.
    Write,
}

/// One MCP tool: a request and what to keep of its answer.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Tool {
    /// What the tool does, said to the agent in its list: one line.
    pub title: String,
    /// More the agent should know: what the fields mean, what to do with them. At most 300
    /// characters, one line.
    #[serde(default)]
    pub about: Option<String>,
    /// `read` (the default) is the only one served. It is the file author's word: a request can't
    /// tell ssoxy whether it changes anything (every call of a Google `$rpc` API is a `POST`), so
    /// only an entry that ships with ssoxy tells the MCP host that its tools only read.
    #[serde(default)]
    pub access: Access,
    /// What the agent gives, by name. `{name}` in the `url` and the `headers` takes it, and
    /// `fill` puts it into the body.
    #[serde(default)]
    pub params: BTreeMap<String, Param>,
    /// The request, made with the user's session.
    pub request: Request,
    /// What of the answer reaches the agent.
    pub result: Mapping,
}

/// The type of a param.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    String,
    Integer,
    Boolean,
    /// A list of strings, at most [`LIST_MAX`].
    List,
}

/// A value the agent gives a tool.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Param {
    /// Said to the agent: what it is and where to find it.
    pub title: String,
    /// `string` (the default), `integer`, `boolean` or `list` (of strings).
    #[serde(default, rename = "type")]
    pub kind: Kind,
    /// For a string, or each item of a list: at most this many characters ([`VALUE_MAX`] when
    /// left out, and never more).
    #[serde(default)]
    pub max_length: Option<usize>,
    /// For a list: at most this many items ([`LIST_MAX`] when left out, and never more).
    #[serde(default)]
    pub max_items: Option<usize>,
    /// For an integer: the least value.
    #[serde(default)]
    pub min: Option<i64>,
    /// For an integer: the most.
    #[serde(default)]
    pub max: Option<i64>,
}

/// A value the user sets once in the config file (`web.settings.<entry id>.<name>`) for every
/// tool of the entry, such as the web app's API key, which ssoxy ships no copy of (ADR 0060).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Setting {
    /// What it is: one line.
    pub title: String,
    /// Where to find it, said to the agent and the user when it is missing: at most 300
    /// characters, one line.
    pub about: String,
}

/// The official route to the same service, when there is one: said on the catalog page and in
/// every tool's description.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Official {
    /// Where it is described: an https address.
    pub url: String,
    /// What it is and what it costs or needs: one line.
    pub note: String,
}

/// The request of a tool.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Request {
    /// The address, with `{name}` for a param or a setting. A value is percent-encoded, and none
    /// can be in the scheme or the host: a param can't send the session elsewhere. https, or http
    /// to the machine itself.
    pub url: String,
    /// `GET`, or `POST` (the default with a `json` body).
    #[serde(default)]
    pub method: Option<String>,
    /// Headers, by name, with `{name}` for a param or a setting. Not `Authorization`, `Cookie`,
    /// `Host` or `Content-Length`: the session is the credential. A body gets
    /// `Content-Type: application/json` unless the headers say another (Google's
    /// `application/json+protobuf`).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// The body, as JSON: a template that `fill` completes with the agent's values.
    #[serde(default)]
    pub json: Option<Value>,
    /// Where the agent's values go in `json`, in order.
    #[serde(default)]
    pub fill: Vec<Fill>,
    /// Sign the request as the Google web app at this origin, such as `https://home.google.com`
    /// (`ssoxy request --sapisid-origin`, ADR 0060).
    #[serde(default)]
    pub sapisid_origin: Option<String>,
}

/// One place in the body a param goes.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Fill {
    /// A JSON Pointer (RFC 6901) to the place in `json`: `/0/2`. The place has to be in the
    /// template when this fill is made, after the fills before it. What is there is replaced: put
    /// a `null` where a value goes.
    pub at: String,
    /// The param.
    pub param: String,
    /// For a `list` param: the pointer is an array, and one element goes onto it for each item,
    /// a copy of this with each `"{item}"` in it replaced by the item. Without it, the param's
    /// value takes the place.
    #[serde(default)]
    pub each: Option<Value>,
}

/// What of the answer reaches the agent.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Mapping {
    /// The name of the list in the tool's answer (`devices`): next to it are `devices_total`,
    /// `more` and `warnings` (ADR 0038). Default: `items`.
    #[serde(default)]
    pub list: Option<String>,
    /// A JSON Pointer to the array of the answer that holds one item per element: `/1/6`. Without
    /// it the whole answer is one item.
    #[serde(default)]
    pub each: Option<String>,
    /// What each item has: a name, and where its value is in the element.
    pub fields: BTreeMap<String, Field>,
    /// At most this many items ([`RESULT_DEFAULT`] when left out, and never over
    /// [`RESULT_MAX`]).
    #[serde(default)]
    pub max: Option<usize>,
}

/// Where the value of a field is, relative to its element.
// Read by hand (the `Deserialize` below), not as an untagged enum: the check for keys a file has and
// the format doesn't know can't see inside an untagged reader, so a misspelt `only` would be
// dropped without a word and every element would come through. Here an unknown key is an error.
#[derive(Clone, Debug, JsonSchema)]
#[serde(untagged)]
pub enum Field {
    /// A JSON Pointer to a string, a number or a boolean. Anything else (an object, a list, null)
    /// is left out, and the answer says so in `warnings`.
    Pointer(String),
    /// Pointers to try in turn: the first that holds a value.
    Any(Vec<String>),
    /// A list inside the item, one object per element.
    Each(Nested),
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        match Value::deserialize(d)? {
            Value::String(pointer) => Ok(Field::Pointer(pointer)),
            Value::Array(all) => serde_json::from_value(Value::Array(all))
                .map(Field::Any)
                .map_err(|e| Error::custom(format!("a list of pointers: {e}"))),
            object @ Value::Object(_) => serde_json::from_value(object)
                .map(Field::Each)
                .map_err(|e| Error::custom(format!("a list inside the item: {e}"))),
            other => Err(Error::custom(format!(
                "a field is a pointer (\"/a/b\"), a list of pointers, or an object with `each` and \
                 `fields`, not {other}"
            ))),
        }
    }
}

/// A list inside an item.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Nested {
    /// The pointer, relative to the item, to the array.
    pub each: String,
    /// What each element has.
    pub fields: BTreeMap<String, Field>,
    /// At most this many ([`NESTED_MAX`] when left out, and never more).
    #[serde(default)]
    pub max: Option<usize>,
    /// Keep only the elements whose value at a pointer is in a list. An element that is not in it
    /// is left out, and the answer says how many were: a list of things the recipe knows keeps a
    /// field it never saw (a stream's address, a network's name) from reaching the agent.
    #[serde(default)]
    pub only: Option<Only>,
}

/// Which elements of a list inside an item to keep.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Only {
    /// The pointer, relative to the element, to a string.
    pub at: String,
    /// The values to keep: at least one, at most [`ONLY_MAX`].
    pub values: Vec<String>,
}

/// The longest param, setting, field, list or header name. A field name is a key in every item of
/// an answer, so one of 100 KiB inside two lists in lists would be written thousands of times, and
/// a header name is shown on a line of the disclosure. The longest a recipe has is 10 (a param,
/// setting, field or list) and 14 (`X-Goog-Api-Key`).
pub const KEY_MAX: usize = 64;

/// Whether `name` is lowercase letters, digits and `_`, starting with a letter, and at most
/// [`KEY_MAX`] long: a param, a setting or a field.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= KEY_MAX
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A name a refusal quotes: escaped, and cut so that a name of 100 KiB isn't printed back whole.
fn quoted(name: &str) -> String {
    let head: String = name.chars().take(KEY_MAX).collect();
    let more = if head.len() < name.len() { "…" } else { "" };
    format!("{}{more}", shown(&head))
}

/// The names `{…}` in `text` holds, in order.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        out.push(&rest[open + 1..open + close]);
        rest = &rest[open + close + 1..];
    }
    out
}

/// The longest address, header value or origin: what a person adding the file reads in one line,
/// where a value of 250 KiB would scroll the lines before it off the screen.
const ADDRESS_MAX: usize = 2048;

/// `text` holds no control or invisible character and is not long: a terminal would act on it or
/// hide it, and what a file writes in an address is shown to the person who adds it.
fn plain(what: &str, text: &str) -> Result<()> {
    ensure!(
        text.chars().count() <= ADDRESS_MAX,
        "{what} is over {ADDRESS_MAX} characters"
    );
    ensure!(
        !text.chars().any(hidden),
        "{what} holds a control or invisible character (a line break, an escape, a bidirectional \
         override): {}",
        shown(text)
    );
    Ok(())
}

/// Whether `each`, a `fill`'s element, holds the string `{item}` somewhere.
fn has_item(each: &Value) -> bool {
    match each {
        Value::String(s) => s == "{item}",
        Value::Array(all) => all.iter().any(has_item),
        Value::Object(o) => o.values().any(has_item),
        _ => false,
    }
}

/// Whether `pointer` is a JSON Pointer: empty (the whole value) or starting with `/`.
fn is_pointer(pointer: &str) -> bool {
    pointer.is_empty() || pointer.starts_with('/')
}

impl Tool {
    /// The id of the MCP tool this one is, under the entry `site`.
    pub fn mcp_name(site: &str, name: &str) -> String {
        format!("{site}_{name}")
    }

    /// Checks what serde can't. `settings` are the entry's.
    pub fn validate(
        &self,
        site: &str,
        name: &str,
        settings: &BTreeMap<String, Setting>,
    ) -> Result<()> {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_')),
            "its name is lowercase letters, digits and `_`"
        );
        ensure!(
            Tool::mcp_name(site, name).len() <= NAME_MAX,
            "`{}` is over {NAME_MAX} characters: hosts refuse a name over 64, and put `{HOST_PREFIX}` \
             before this one",
            Tool::mcp_name(site, name)
        );
        line("`title`", &self.title, TITLE_MAX)?;
        if let Some(about) = &self.about {
            line("`about`", about, ABOUT_MAX)?;
        }
        ensure!(
            self.access == Access::Read,
            "`access: write` is not supported: a tool that changes the account would need the \
             user's confirmation of ADR 0019, which API tools don't have yet (ADR 0076)"
        );
        ensure!(
            self.params.len() <= PARAMS_MAX,
            "a tool has at most {PARAMS_MAX} params"
        );
        for (p, param) in &self.params {
            ensure!(
                is_name(p) && !RESERVED.contains(&p.as_str()),
                "param `{}` is lowercase letters, digits and `_`, at most {KEY_MAX} of them, and not \
                 one of {RESERVED:?}",
                quoted(p)
            );
            ensure!(
                !settings.contains_key(p),
                "param `{p}` is also a setting: a name is one or the other"
            );
            line(&format!("param `{p}`'s `title`"), &param.title, TITLE_MAX)?;
            ensure!(
                param
                    .max_length
                    .is_none_or(|m| (1..=VALUE_MAX).contains(&m)),
                "param `{p}`: `max_length` is 1 to {VALUE_MAX}"
            );
            ensure!(
                param.max_items.is_none_or(|m| (1..=LIST_MAX).contains(&m)),
                "param `{p}`: `max_items` is 1 to {LIST_MAX}"
            );
            if let (Some(a), Some(b)) = (param.min, param.max) {
                ensure!(a <= b, "param `{p}`: `min` is over `max`");
            }
        }
        self.request.validate(&self.params, settings)?;
        // A param that goes nowhere would ask the agent for a value and send nothing of it: a tool
        // that silently answers the same whatever it is asked.
        for p in self.params.keys() {
            let r = &self.request;
            let used = placeholders(&r.url).contains(&p.as_str())
                || r.headers
                    .values()
                    .any(|v| placeholders(v).contains(&p.as_str()))
                || r.fill.iter().any(|f| f.param == *p);
            ensure!(
                used,
                "`params.{p}` goes nowhere: name it as `{{{p}}}` in `request.url` or a header, or in a \
                 `request.fill`"
            );
        }
        self.result.validate()?;
        Ok(())
    }

    /// What a person adding the file needs to see of this tool before they do, as lines: the
    /// request as written (the address with its `{name}`s, so what is the agent's choice shows),
    /// what the agent chooses and where it goes, which of the person's settings go to which host,
    /// and the titles and descriptions the agent is told about the tool, its params, its entry and
    /// its settings (not the fields of the result, which it sees as names). What a file wrote is shown
    /// with its control and invisible characters escaped: the person decides on this text, and a
    /// file must not be able to erase or forge a line of it.
    pub fn disclosure(&self, site: &Site, name: &str) -> String {
        let r = &self.request;
        let signed = (r.sapisid_origin.as_deref())
            .map(|o| format!(", signed as {}", shown(o)))
            .unwrap_or_default();
        let mut out = format!(
            "{}: {} {}{signed}",
            Tool::mcp_name(&site.id, name),
            r.method(),
            shown(&r.url)
        );
        let chosen: Vec<String> = (self.params.iter())
            .map(|(p, param)| {
                let mut places = Vec::new();
                if placeholders(&r.url).contains(&p.as_str()) {
                    places.push("address".to_owned());
                }
                for (h, v) in &r.headers {
                    if placeholders(v).contains(&p.as_str()) {
                        places.push(format!("header {h}"));
                    }
                }
                if r.fill.iter().any(|f| f.param == *p) {
                    places.push("body".to_owned());
                }
                format!("{p} ({}) \"{}\"", places.join(", "), shown(&param.title))
            })
            .collect();
        if !chosen.is_empty() {
            out += &format!("\n      the agent chooses: {}", chosen.join("; "));
        }
        let sent = self.needs(&site.settings);
        if !sent.is_empty() {
            let host = self.host().unwrap_or_else(|| "?".to_owned());
            let said: Vec<String> = (sent.iter())
                .map(|n| match site.settings.get(n) {
                    Some(s) => format!(
                        "{n} (if it is unset, the agent is told: \"{}: {}\")",
                        shown(&s.title),
                        shown(&s.about)
                    ),
                    None => n.clone(),
                })
                .collect();
            out += &format!(
                "\n      sends your setting {} to {}",
                said.join(", "),
                shown(&host)
            );
        }
        out += &format!(
            "\n      tells the agent: {} {}(of {}, an unofficial use of its web app API)",
            shown(&self.title),
            self.about
                .as_deref()
                .map_or(String::new(), |a| format!("{} ", shown(a))),
            shown(&site.name)
        );
        if let Some(o) = &site.official {
            out += &format!(
                "\n      and of an official route: {} ({})",
                shown(&o.note),
                shown(&o.url)
            );
        }
        out
    }

    /// The names of the entry's `settings` that this tool's address or headers take: what has to
    /// be set for a call to go out.
    pub fn needs(&self, settings: &BTreeMap<String, Setting>) -> Vec<String> {
        let r = &self.request;
        let mut names: Vec<String> = placeholders(&r.url)
            .into_iter()
            .chain(r.headers.values().flat_map(|v| placeholders(v)))
            .filter(|n| settings.contains_key(*n))
            .map(str::to_owned)
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The host the tool calls.
    pub fn host(&self) -> Option<String> {
        let probe = self.request.url.replace(['{', '}'], "");
        Url::parse(&probe).ok()?.host_str().map(str::to_owned)
    }
}

impl Request {
    fn validate(
        &self,
        params: &BTreeMap<String, Param>,
        settings: &BTreeMap<String, Setting>,
    ) -> Result<()> {
        // What is shown to the person adding the file, and put in a request: `Url::parse` drops a
        // tab or a line break and escapes the other controls, so it would let these through.
        plain("`url`", &self.url)?;
        // The address, with each placeholder as a plain word, must be a web address.
        let names = placeholders(&self.url);
        for n in names
            .iter()
            .copied()
            .chain(self.headers.values().flat_map(|v| placeholders(v)))
        {
            let known = settings.contains_key(n)
                || params.get(n).is_some_and(|p| {
                    matches!(p.kind, Kind::String | Kind::Integer | Kind::Boolean)
                });
            ensure!(
                known,
                "`{{{n}}}` in the request is no setting and no string, integer or boolean param"
            );
        }
        let probe = self.url.replace(['{', '}'], "");
        let url = Url::parse(&probe).map_err(|e| anyhow::anyhow!("`url` is no address: {e}"))?;
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && loopback),
            "`url` must be https (http only for the machine itself)"
        );
        ensure!(
            url.username().is_empty() && url.password().is_none() && url.host().is_some(),
            "`url` has no user name or password, and has a host"
        );
        // A placeholder before the path could change the host the session goes to.
        let authority_end = self
            .url
            .find("://")
            .map(|i| i + 3)
            .and_then(|start| self.url[start..].find(['/', '?', '#']).map(|e| start + e))
            .unwrap_or(self.url.len());
        ensure!(
            !self.url[..authority_end].contains(['{', '}']),
            "a placeholder can't be in the scheme or the host of `url`: a value could send the \
             session to another host"
        );
        let method = self.method();
        ensure!(
            matches!(method.as_str(), "GET" | "POST"),
            "`method` is `GET` or `POST`: a read tool has no other"
        );
        ensure!(
            method == "POST" || (self.json.is_none() && self.fill.is_empty()),
            "a `GET` has no body"
        );
        for (name, value) in &self.headers {
            // RFC 9110's token: what a header name is made of. Short, as the disclosure shows it.
            ensure!(
                !name.is_empty()
                    && name.len() <= KEY_MAX
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)),
                "header \"{}\" is not a header name of at most {KEY_MAX} characters",
                quoted(name)
            );
            ensure!(
                !REFUSED.contains(&name.to_ascii_lowercase().as_str()),
                "header `{name}`: ssoxy sets that one, the session is the credential"
            );
            plain(&format!("header `{name}`"), value)?;
        }
        if let Some(origin) = &self.sapisid_origin {
            plain("`sapisid_origin`", origin)?;
            let o = Url::parse(origin).ok();
            ensure!(
                o.as_ref().is_some_and(|o| o.scheme() == "https"
                    && o.host().is_some()
                    && o.as_str().trim_end_matches('/') == o.origin().ascii_serialization()),
                "`sapisid_origin` is a web app's origin, such as https://app.example.org"
            );
        }
        if let Some(json) = &self.json {
            ensure!(
                json.to_string().len() <= BODY_MAX,
                "`json` is over {} KiB",
                BODY_MAX / 1024
            );
        }
        // Each fill is made on the template as the fills before it left it, with a value of its
        // param's kind: a place that an earlier fill took away is a place that isn't there.
        let mut template = self.json.clone();
        let mut filled = self.json.as_ref().map_or(0, |j| j.to_string().len());
        for (n, fill) in self.fill.iter().enumerate() {
            let Some(body) = template.as_mut() else {
                bail!("`fill` needs a `json` body to fill");
            };
            ensure!(
                is_pointer(&fill.at),
                "`fill`'s `at` {:?} is no JSON Pointer",
                fill.at
            );
            let Some(param) = params.get(&fill.param) else {
                bail!(
                    "`fill` names the param `{}`, which the tool doesn't have",
                    fill.param
                );
            };
            ensure!(
                fill.each.is_none() || param.kind == Kind::List,
                "`fill`'s `each` is for a `list` param, `{}` isn't",
                fill.param
            );
            let items = param.max_items.unwrap_or(LIST_MAX).min(LIST_MAX);
            let value = param.max_length.unwrap_or(VALUE_MAX).min(VALUE_MAX) + 3;
            match (&fill.each, param.kind) {
                (Some(each), _) => {
                    ensure!(
                        has_item(each),
                        "`request.fill[{n}].each` has no `\"{{item}}\"`: every element would be the \
                         same whatever the list holds"
                    );
                    filled += items * (each.to_string().len() + value);
                }
                (None, Kind::List) => filled += items * value,
                (None, _) => filled += value,
            }
            let sample = match param.kind {
                Kind::String => Given::Text("x".into()),
                Kind::Integer => Given::Int(0),
                Kind::Boolean => Given::Bool(false),
                Kind::List => Given::List(vec!["x".into()]),
            };
            body::apply(body, fill, &sample).map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        ensure!(
            filled <= FILLED_MAX,
            "the body can grow to {} KiB with its `fill`s, over the {} KiB a body may be",
            filled.div_ceil(1024),
            FILLED_MAX / 1024
        );
        Ok(())
    }

    /// `GET` or `POST`.
    pub fn method(&self) -> String {
        match &self.method {
            Some(m) => m.to_ascii_uppercase(),
            None if self.json.is_some() => "POST".into(),
            None => "GET".into(),
        }
    }
}

impl Mapping {
    fn validate(&self) -> Result<()> {
        if let Some(list) = &self.list {
            ensure!(
                is_name(list),
                "`result.list` is lowercase letters, digits and `_`, at most {KEY_MAX} of them"
            );
            ensure!(
                !["more", "warnings"].contains(&list.as_str()) && !list.ends_with("_total"),
                "`result.list` can't be `{list}`: the answer has it already"
            );
        }
        ensure!(
            self.max.is_none_or(|m| (1..=RESULT_MAX).contains(&m)),
            "`result.max` is 1 to {RESULT_MAX}"
        );
        if let Some(each) = &self.each {
            ensure!(
                is_pointer(each),
                "`result.each` {each:?} is no JSON Pointer"
            );
        }
        check_fields(&self.fields, 0)?;
        let leaves = leaves(&self.fields);
        ensure!(
            leaves <= LEAVES_MAX,
            "an item can hold {leaves} values at the most its lists allow, over the {LEAVES_MAX} an \
             item may: lower a `max`, or take fields out"
        );
        Ok(())
    }

    /// The name of the list in the answer.
    pub fn list_name(&self) -> &str {
        self.list.as_deref().unwrap_or("items")
    }
}

/// The most values an item made of `fields` can hold.
fn leaves(fields: &BTreeMap<String, Field>) -> usize {
    fields
        .values()
        .map(|f| match f {
            Field::Each(n) => {
                (n.max.unwrap_or(NESTED_MAX).min(NESTED_MAX)).saturating_mul(leaves(&n.fields))
            }
            _ => 1,
        })
        .fold(0, usize::saturating_add)
}

/// Checks the names and pointers of `fields`, and of the lists in them, three deep at most.
fn check_fields(fields: &BTreeMap<String, Field>, depth: usize) -> Result<()> {
    ensure!(
        !fields.is_empty(),
        "`fields` is empty: an item with nothing to say"
    );
    ensure!(depth < 3, "lists in lists go three deep at most");
    for (name, field) in fields {
        ensure!(
            is_name(name),
            "field `{}` is lowercase letters, digits and `_`, at most {KEY_MAX} of them",
            quoted(name)
        );
        match field {
            Field::Pointer(p) => {
                ensure!(is_pointer(p), "field `{name}`: {p:?} is no JSON Pointer");
            }
            Field::Any(all) => {
                ensure!(!all.is_empty(), "field `{name}` lists no pointer");
                for p in all {
                    ensure!(is_pointer(p), "field `{name}`: {p:?} is no JSON Pointer");
                }
            }
            Field::Each(n) => {
                ensure!(
                    is_pointer(&n.each),
                    "field `{name}`: {:?} is no JSON Pointer",
                    n.each
                );
                ensure!(
                    n.max.is_none_or(|m| (1..=NESTED_MAX).contains(&m)),
                    "field `{name}`: `max` is 1 to {NESTED_MAX}"
                );
                if let Some(only) = &n.only {
                    ensure!(
                        is_pointer(&only.at),
                        "field `{name}`: `only.at` {:?} is no JSON Pointer",
                        only.at
                    );
                    ensure!(
                        (1..=ONLY_MAX).contains(&only.values.len()),
                        "field `{name}`: `only.values` holds 1 to {ONLY_MAX} values"
                    );
                    for v in &only.values {
                        line(&format!("field `{name}`'s `only` value"), v, VALUE_MAX)?;
                    }
                }
                check_fields(&n.fields, depth + 1)?;
            }
        }
    }
    Ok(())
}

impl Setting {
    /// Checks the words the agent and the user read.
    pub fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            is_name(name),
            "setting `{}` is lowercase letters, digits and `_`, at most {KEY_MAX} of them",
            quoted(name)
        );
        line(
            &format!("setting `{name}`'s `title`"),
            &self.title,
            TITLE_MAX,
        )?;
        line(
            &format!("setting `{name}`'s `about`"),
            &self.about,
            ABOUT_MAX,
        )
    }
}

impl Official {
    /// Checks the words and the address.
    pub fn validate(&self) -> Result<()> {
        line("`official.note`", &self.note, ABOUT_MAX)?;
        plain("`official.url`", &self.url)?;
        let url = Url::parse(&self.url).ok();
        ensure!(
            url.is_some_and(|u| u.scheme() == "https" && u.host().is_some()),
            "`official.url` is an https address"
        );
        Ok(())
    }
}
