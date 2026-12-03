//! The config file, `config.jsonc`: sites under names that `run`, `mcp`, `serve`, `cookies` and shims
//! take in place of a URL, and defaults for every run. It is the user's file, often a link into a
//! dotfiles repository, so ssoxy never writes it on a read, writes only the members a command
//! changes (comments, order and layout stay), and writes through a link to the file it points to.
//! See docs/adr/0015-config-file.md.
use crate::config::{Browser, DevtoolsMode};
use crate::{ask::Ask, notify::Notify};
use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use clap::parser::ValueSource;
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstLeafNode, CstNode, CstObject, CstRootNode};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The schema editors check the file against. The default branch's copy, as MCPProxy does: a
/// release's URL in the file would go stale at the next upgrade.
pub const SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/felipecrs/ssoxy/master/schema/config.schema.json";

const FILE: &str = "config.jsonc";

/// JSON with comments and trailing commas, as VS Code's `settings.json`: what an editor that
/// treats the file as JSONC accepts, and nothing looser.
const JSONC: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

/// ssoxy's config file. `sites` holds what a `run`, `mcp` or shim needs under a name to use in
/// place of the URL. The other keys are defaults for every site and every run; a site's own value,
/// an environment variable and a command-line flag override them, in that order.
///
/// A key this version doesn't know is skipped with a warning, not refused: machines that share the
/// file may run different versions. The schema still refuses it, so editors flag a typo.
#[derive(Deserialize, Serialize, Default, Debug)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(deny_unknown_fields, title = "ssoxy config file", extend("$id" = SCHEMA_URL))
)]
pub struct Config {
    /// The JSON Schema that editors check this file against.
    #[serde(rename = "$schema", default, skip_serializing)]
    pub schema: Option<String>,
    /// The method binary that runs the sites without a `method` of their own: `extension` for
    /// `ssoxy-extension`, and so on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Choice<Method>>,
    /// The browser for the methods that take `--browser`, unless a site names its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Choice<Browser>>,
    /// Native dialogs: ask before ssoxy takes the keyboard and mouse, and guide you through
    /// signing in. `auto` turns them off when `CI` is set or no dialog can show. `SSOXY_ASK`
    /// overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Choice<Ask>>,
    /// Desktop notifications. `auto` turns them off when `CI` is set. `SSOXY_NOTIFY` overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Choice<Notify>>,
    /// Print only errors and what needs you. Shims are quiet unless this or `SSOXY_QUIET` says
    /// otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// Sites by name. The name stands in for the URL: `ssoxy-extension mcp atlassian`,
    /// `ssoxy-cookies run grafana -- grafanactl ...`. A site with `"shim": true` is also a command of
    /// that name.
    #[serde(default, skip_serializing)]
    #[cfg_attr(
        feature = "schema",
        schemars(extend("propertyNames" = {"pattern": "^(?!ssoxy)[A-Za-z0-9_-][A-Za-z0-9._-]*$"}))
    )]
    pub sites: BTreeMap<String, Site>,
    /// The file this was read from, for messages.
    #[serde(skip)]
    pub path: PathBuf,
}

/// A site: what `run`, `mcp`, `serve`, `cookies` and a shim need for it. Each key is the flag of
/// the same name (`login-url` is `--login-url`); a method binary uses the keys it has flags for and
/// ignores the rest, so one site serves `run` and `mcp` alike.
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct Site {
    /// The site's URL: the web app for `run`, such as https://app.example.org, or the remote MCP
    /// server's endpoint for `mcp`, such as https://mcp.example.org/mcp.
    #[serde(deserialize_with = "http_url")]
    pub url: String,
    /// The method binary that runs this site: `extension` for `ssoxy-extension`, and so on. Another
    /// binary refuses the site. A shim needs one, here or at the top of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Choice<Method>>,
    /// The browser to read or drive, for the methods that take `--browser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Choice<Browser>>,
    /// `ssoxy-cookies`: the browser profile to read, by directory name ("Default", "Profile 2"),
    /// profile name or full path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// `ssoxy-devtools`: `running` (your running browser, through its approval dialog) or
    /// `dedicated` (a separate profile ssoxy starts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devtools: Option<Choice<DevtoolsMode>>,
    /// Variables for the command, as `--env KEY=VALUE` sets them, with its placeholders: `{token}`
    /// the per-run secret, `{url}` the local proxy's origin, and `{proxy}` ssoxy as the command's
    /// HTTP proxy, for a command that reaches the site at `http://ssoxy.invalid`. Keep the
    /// command's own token out of this file: the command reads it from its config or environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The page to open when you need to log in (default: the URL, or for `mcp` its origin).
    #[serde(
        default,
        deserialize_with = "url",
        skip_serializing_if = "Option::is_none"
    )]
    pub login_url: Option<String>,
    /// Pass on requests that carry no `Authorization`, without your session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_anonymous: bool,
    /// Do not add `X-Requested-With: XMLHttpRequest` to upstream requests.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_xhr_header: bool,
    /// The local port: of the proxy `run` starts (default: a free one), or of `serve`'s MCP endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Native dialogs for this site; see the top-level `ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Choice<Ask>>,
    /// Desktop notifications for this site; see the top-level `notify`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Choice<Notify>>,
    /// Print only errors and what needs you; see the top-level `quiet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// `ssoxy-ui` and `ssoxy-capture`: drive or open the browser window. See their `--help`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attach: bool,
    /// `ssoxy-ui` and `ssoxy-capture`: start the browser instead.
    #[serde(default, skip_serializing_if = "is_false")]
    pub launch: bool,
    /// `ssoxy-ui` and `ssoxy-capture`: the browser's profile directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data_dir: Option<PathBuf>,
    /// `ssoxy-capture`: the page whose request is copied (default: the URL).
    #[serde(
        default,
        deserialize_with = "url",
        skip_serializing_if = "Option::is_none"
    )]
    pub capture_url: Option<String>,
    /// `ssoxy-ui` and `ssoxy-capture`: seconds to wait for each step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// The command `run` and the shim run, with its leading arguments (default: the site's
    /// name). `run <site>` runs it when no `--` follows. The program is a name to find on `PATH`, a
    /// full path, or one under `~/`; another relative path would name another program in each
    /// directory the shim runs from.
    #[serde(
        default,
        deserialize_with = "command",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub command: Vec<String>,
    /// Put a command named after the site in ssoxy's shim directory, which runs the real command
    /// through ssoxy. `<method> shim sync` makes it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub shim: bool,
    /// Test hook: put `name=value` in the jar instead of reading a browser.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seed_cookie: Vec<String>,
    /// Test hook: never open a browser on expiry.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_open: bool,
}

impl Site {
    /// The command and its leading arguments: `command`, its program's `~/` as the home
    /// directory, or the site's name.
    pub fn command(&self, name: &str) -> Vec<String> {
        let Some((program, args)) = self.command.split_first() else {
            return vec![name.to_owned()];
        };
        let program = home_relative(program)
            .and_then(|rest| {
                let rest = rest.replace('/', std::path::MAIN_SEPARATOR_STR);
                dirs::home_dir()?
                    .join(rest)
                    .into_os_string()
                    .into_string()
                    .ok()
            })
            .unwrap_or_else(|| program.clone());
        [program].into_iter().chain(args.iter().cloned()).collect()
    }
}

/// What follows the `~/` that starts `p` (or `~\` on Windows).
fn home_relative(p: &str) -> Option<&str> {
    p.strip_prefix("~/")
        .or_else(|| p.strip_prefix("~\\").filter(|_| cfg!(windows)))
}

fn is_false(b: &bool) -> bool {
    !b
}

fn http_url<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    d.deserialize_str(Checked(|url: &str| {
        crate::config::parse_target(url).map_err(|e| e.to_string())?;
        Ok(url.to_owned())
    }))
}

/// A URL, as the flag of the same name parses it.
fn url<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    d.deserialize_str(Checked(|url: &str| match url::Url::parse(url) {
        Ok(_) => Ok(Some(url.to_owned())),
        Err(e) => Err(format!("{url} is not a URL: {e}")),
    }))
}

/// A site's `command`, its program checked by [`program`].
fn command<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    struct Seq;
    impl<'de> serde::de::Visitor<'de> for Seq {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of strings")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Vec<String>, A::Error> {
            let mut out = Vec::new();
            if let Some(program) = seq.next_element_seed(Program)? {
                out.push(program);
            }
            while let Some(arg) = seq.next_element()? {
                out.push(arg);
            }
            Ok(out)
        }
    }
    struct Program;
    impl<'de> serde::de::DeserializeSeed<'de> for Program {
        type Value = String;

        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
            d.deserialize_str(Checked(program))
        }
    }
    d.deserialize_seq(Seq)
}

/// The program `p` names, checked: a bare name, which `PATH` finds, a full path, or one under `~/`,
/// which [`Site::command`] finds in the home directory, so the same file serves every machine. Any
/// other relative path is refused: it would name another program in each directory the shim runs
/// from, such as a checkout's own `bin/tool`, which would get the token.
fn program(p: &str) -> Result<String, String> {
    let path = Path::new(p);
    if home_relative(p).is_some() || path.is_absolute() || path.components().count() < 2 {
        return Ok(p.to_owned());
    }
    Err(format!(
        "the program {p} is a relative path, which would name another program in each directory \
         it runs from: give its full path, one under `~/`, or a name to find on PATH"
    ))
}

/// A string checked by `0` while the parser reads it, so that an error names the value's line and
/// column rather than those of the object around it.
struct Checked<F>(F);

impl<T, F: FnOnce(&str) -> Result<T, String>> serde::de::Visitor<'_> for Checked<F> {
    type Value = T;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<T, E> {
        (self.0)(s).map_err(E::custom)
    }
}

/// A method binary, `ssoxy-<method>`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum Method {
    Cookies,
    Extension,
    Devtools,
    Browser,
    Ui,
    Capture,
}

impl Method {
    /// The binary's name: `ssoxy-cookies`, ...
    pub fn binary(self) -> String {
        let value = self.to_possible_value().expect("no hidden variants");
        format!("ssoxy-{}", value.get_name())
    }
}

/// One of a flag's values, by the name the flag takes: `"brave"` for `--browser brave`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Choice<T>(pub T);

fn names<T: ValueEnum>() -> Vec<String> {
    T::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .filter(|v| !v.is_hide_set())
        .map(|v| v.get_name().to_owned())
        .collect()
}

impl<'de, T: ValueEnum> Deserialize<'de> for Choice<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(Checked(|s: &str| {
            T::from_str(s, false).map(Choice).map_err(|_| {
                format!(
                    "unknown value `{s}`, expected one of {}",
                    names::<T>().join(", ")
                )
            })
        }))
    }
}

impl<T: ValueEnum> Serialize for Choice<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let value = self.0.to_possible_value().expect("no hidden variants");
        s.serialize_str(value.get_name())
    }
}

#[cfg(feature = "schema")]
impl<T: ValueEnum> schemars::JsonSchema for Choice<T> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        let full = std::any::type_name::<T>();
        full.rsplit("::").next().unwrap_or(full).to_owned().into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "enum": names::<T>() })
    }
}

/// Where the config file and the machine's own files are.
pub struct Paths {
    /// `SSOXY_CONFIG`; else `config.jsonc` in `SSOXY_HOME`; else in `ssoxy` under
    /// `XDG_CONFIG_HOME` or `~/.config`, on every OS, so a dotfiles repository has one path for it.
    pub config: PathBuf,
    /// What belongs to this machine: the shims, the binaries they run, the lock. `SSOXY_HOME`, or
    /// `ssoxy` in the OS's local data directory.
    pub data: PathBuf,
}

impl Paths {
    pub fn get() -> Result<Self> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = var("SSOXY_HOME").map(PathBuf::from);
        let config = match (var("SSOXY_CONFIG"), &home) {
            (Some(file), _) => PathBuf::from(file),
            (None, Some(home)) => home.join(FILE),
            (None, None) => config_dir()?.join("ssoxy").join(FILE),
        };
        let data = match home {
            Some(home) => home,
            None => data_dir()?.join("ssoxy"),
        };
        Ok(Self { config, data })
    }

    /// Hold this while changing the config file or the shims, so that two ssoxy commands at once
    /// keep both changes. Released when dropped. It sits with the machine's files, not beside a
    /// config file that may be in a dotfiles repository.
    pub fn lock(&self) -> Result<std::fs::File> {
        std::fs::create_dir_all(&self.data)
            .with_context(|| format!("creating {}", self.data.display()))?;
        let path = self.data.join("config.lock");
        std::fs::File::create(&path)
            .and_then(|f| f.lock().map(|()| f))
            .with_context(|| format!("locking {}", path.display()))
    }
}

/// `XDG_CONFIG_HOME` when it is absolute, as the XDG spec says, else `~/.config`: on Windows and
/// macOS too, as mise and starship do.
fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir);
    }
    let home = dirs::home_dir().context("no home directory for this user")?;
    Ok(home.join(".config"))
}

/// The OS's local data dir, except on macOS, whose `Application Support` has a space that every
/// `PATH` line in a shell profile would have to quote. There it is `~/.local/share`, as mise's.
fn data_dir() -> Result<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = dirs::home_dir().context("no home directory for this user")?;
        return Ok(home.join(".local").join("share"));
    }
    dirs::data_local_dir().context("no local data directory for this user")
}

impl Config {
    /// The config at `path`, or the defaults when there is no file. Warns about the keys it skips.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::read(path, &text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path: path.to_owned(),
                ..Self::default()
            }),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// The config in `text`, read from `path`. Warns about the keys it skips.
    fn read(path: &Path, text: &str) -> Result<Self> {
        let (mut config, unknown) =
            Self::parse(text).with_context(|| path.display().to_string())?;
        for key in unknown {
            crate::eprintln!("ssoxy: {}: {key}", path.display());
        }
        config.path = path.to_owned();
        Ok(config)
    }

    /// The config in `text`, and what to say about each key it skipped.
    fn parse(text: &str) -> Result<(Self, Vec<String>)> {
        // Windows editors may start the file with a byte order mark; `update` keeps it.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let read: Option<Tracked> =
            jsonc_parser::parse_to_serde_value(text, &JSONC).map_err(|e| anyhow!("{e}"))?;
        let Tracked(config, unknown) = read.unwrap_or_default();
        for name in config.sites.keys() {
            check_name(name).with_context(|| format!("site {name:?}"))?;
        }
        let unknown = unknown.iter().map(|keys| {
            let at = position(text, keys)
                .map_or(String::new(), |(l, c)| format!(" on line {l} column {c}"));
            format!(
                "unknown key `{}`{at}, skipped: a typo, or a key from a newer ssoxy",
                keys.join(".")
            )
        });
        Ok((config, unknown.collect()))
    }

    /// The site called `name`: on Windows and macOS, whose filesystems ignore case, in any case.
    pub fn site(&self, name: &str) -> Option<(&str, &Site)> {
        let found = self.sites.get_key_value(name).or_else(|| {
            let mut all = self.sites.iter();
            all.find(|(n, _)| crate::shim::same_name(n, name))
        });
        found.map(|(n, s)| (n.as_str(), s))
    }

    /// The settings a run of `site` gets, the site's over the defaults, as JSON members.
    pub fn settings(&self, site: Option<&Site>) -> Map<String, Value> {
        let mut out = members(self);
        if let Some(site) = site {
            out.extend(members(site));
        }
        // By name in every binary: rookie, in ssoxy-cookies alone, turns on serde_json's
        // `preserve_order`, which would keep the types' field order.
        out.sort_keys();
        out
    }

    /// The method binary for `site`, if the site or the defaults name one.
    pub fn binary(&self, site: &Site) -> Option<String> {
        let method = site.method.or(self.method);
        method.map(|m| m.0.binary())
    }
}

/// A config and the keys serde skipped reading it, each as the names that lead to it.
#[derive(Default)]
struct Tracked(Config, Vec<Vec<String>>);

impl<'de> Deserialize<'de> for Tracked {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut unknown = Vec::new();
        let config = serde_ignored::deserialize(d, |path| {
            let mut keys = Vec::new();
            path_keys(&path, &mut keys);
            unknown.push(keys);
        })?;
        Ok(Self(config, unknown))
    }
}

fn path_keys(path: &serde_ignored::Path, out: &mut Vec<String>) {
    use serde_ignored::Path;
    match path {
        Path::Root => {}
        Path::Seq { parent, index } => {
            path_keys(parent, out);
            out.push(index.to_string());
        }
        Path::Map { parent, key } => {
            path_keys(parent, out);
            out.push(key.clone());
        }
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => path_keys(parent, out),
    }
}

/// The line and column, from 1, of the key that `keys` lead to in `text`. jsonc-parser's serde
/// errors give a key no place of its own, so its syntax tree is read for it.
fn position(text: &str, keys: &[String]) -> Option<(usize, usize)> {
    use jsonc_parser::ast::Value as V;
    let options = jsonc_parser::CollectOptions::default();
    let mut value = jsonc_parser::parse_to_ast(text, &options, &JSONC)
        .ok()?
        .value?;
    let mut start = None;
    for key in keys {
        value = match value {
            V::Object(o) => {
                let prop = o.properties.into_iter().find(|p| p.name.as_str() == key)?;
                start = Some(prop.range.start);
                prop.value
            }
            V::Array(a) => a.elements.into_iter().nth(key.parse().ok()?)?,
            _ => return None,
        };
    }
    let start = start?;
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..start].matches('\n').count() + 1;
    Some((line, text[line_start..start].chars().count() + 1))
}

fn members(v: &impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(v) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Whether `name` can name a site, and so a shim: a command's name, which doesn't start with
/// `ssoxy` (a binary started under its own name is no shim).
pub fn check_name(name: &str) -> Result<()> {
    let command_name = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !command_name || name.starts_with("ssoxy") {
        bail!(
            "a site's name is a command's, such as teamcity: letters, digits, `-`, `_` and `.`, \
             not starting with ssoxy"
        );
    }
    Ok(())
}

/// The subcommands that take a site's name where they take the URL.
const BY_SITE: [&str; 4] = ["run", "mcp", "serve", "cookies"];

/// Flags that exclude each other: the one typed wins over the other in the file.
const EITHER: [[&str; 2]; 1] = [["attach", "launch"]];

/// The arguments for the binary `own` to parse: the process's own, the `run` a shim stands for when
/// started under a shim's name, and in either, a site's settings where a site's name stands in for
/// the URL. `cli` is the binary's parser, for which flags each subcommand takes. Exits with an
/// error when the config file or a shim is broken. Call it first in `main`, before any thread
/// starts.
pub fn argv(own: &str, cli: fn() -> clap::Command) -> Vec<OsString> {
    let args = (|| {
        let paths = Paths::get()?;
        let (args, config) = crate::shim::argv(own, &paths)?;
        // Only these and shims read the file: a broken one leaves `--help` and `shim` working.
        let sub = args.get(1).and_then(|a| a.to_str());
        if !sub.is_some_and(|s| BY_SITE.contains(&s)) {
            return Ok(args);
        }
        let config = match config {
            Some(config) => config,
            None => Config::load(&paths.config)?,
        };
        expand(own, &cli(), args, &config)
    })();
    args.unwrap_or_else(|e: anyhow::Error| {
        crate::eprintln!("ssoxy: {e:#}");
        std::process::exit(70);
    })
}

/// `args` with the settings of `config` that the subcommand has flags for: a site's when its name
/// stands where the URL goes, else the defaults. A setting goes before the user's arguments and only
/// when they don't give the flag, or set its environment variable. A site's `command` follows when
/// no `--` does.
pub fn expand(
    own: &str,
    cli: &clap::Command,
    args: Vec<OsString>,
    config: &Config,
) -> Result<Vec<OsString>> {
    let Some(sub) = args.get(1).and_then(|a| a.to_str()) else {
        return Ok(args);
    };
    let Some(cmd) = cli.find_subcommand(sub).filter(|_| BY_SITE.contains(&sub)) else {
        return Ok(args);
    };
    let mut user = args[2..].to_vec();
    let end = user.iter().position(|a| a == "--").unwrap_or(user.len());
    let Some(at) = positional(cmd, &user[..end]) else {
        return Ok(args);
    };
    let first = user[at].to_string_lossy().into_owned();
    let site = if first.contains("://") {
        None
    } else {
        let Some(site) = config.site(&first) else {
            bail!(
                "no site named {first} in {}: add it under \"sites\", or give the URL, such as \
                 https://{first}",
                config.path.display()
            );
        };
        Some(site)
    };
    let settings = config.settings(site.map(|(_, s)| s));
    if let Some(method) = settings.get("method").and_then(Value::as_str)
        && let Some((name, _)) = site
        && format!("ssoxy-{method}") != own
    {
        bail!("{name} is a site for ssoxy-{method}: run `ssoxy-{method} {sub} {name}`");
    }
    let typed: Vec<&str> = user[..end].iter().filter_map(|a| a.to_str()).collect();
    let given: Vec<&str> = typed
        .iter()
        .filter_map(|a| a.strip_prefix("--"))
        .map(|a| a.split('=').next().unwrap_or(a))
        .collect();
    // The variables a typed `--env` sets, which the site's must not shadow: `run` checks every
    // `--env` for `{token}` and `{proxy}`, so a site's value that a typed one replaces would count.
    let typed_env: Vec<&str> = typed
        .iter()
        .zip(typed.iter().skip(1).map(Some).chain([None]))
        .filter_map(|(a, next)| match a.strip_prefix("--env") {
            Some("") => next.copied(),
            Some(rest) => rest.strip_prefix('='),
            None => None,
        })
        .filter_map(|kv| kv.split_once('=').map(|(k, _)| k))
        .collect();
    // Windows' variables ignore case.
    let shadowed = |key: &str| match cfg!(windows) {
        true => typed_env.iter().any(|k| k.eq_ignore_ascii_case(key)),
        false => typed_env.contains(&key),
    };
    let own_keys = site.map(|(_, s)| members(s)).unwrap_or_default();
    let mut out = args[..2].to_vec();
    for (flag, value) in &settings {
        let Some(arg) = cmd.get_arguments().find(|a| a.get_long() == Some(flag)) else {
            continue; // `url`, `command`, `shim`, `method`, and flags this subcommand lacks
        };
        let env = arg.get_env().is_some_and(|v| std::env::var_os(v).is_some());
        let excluded = EITHER.iter().any(|pair| {
            pair.contains(&flag.as_str()) && pair.iter().any(|f| f != flag && given.contains(f))
        });
        if env || excluded || (flag != "env" && given.contains(&flag.as_str())) {
            continue;
        }
        // Checked here, or clap would name a flag the user never typed and not the file.
        let choices = arg.get_possible_values();
        if let Value::String(s) = value
            && !choices.is_empty()
            && !choices.iter().any(|c| c.matches(s, false))
        {
            let names: Vec<&str> = choices
                .iter()
                .filter(|c| !c.is_hide_set())
                .map(|c| c.get_name())
                .collect();
            let (file, names) = (config.path.display(), names.join(", "));
            let takes = format!("`{own} {sub} --{flag}` takes {names}");
            bail!(match site {
                Some((name, _)) if own_keys.contains_key(flag) => {
                    format!("{file}: the site {name} has \"{flag}\": \"{s}\", but {takes}")
                }
                Some((name, _)) => format!(
                    "{file}: the site {name} gets \"{flag}\": \"{s}\" from the top of the file, but \
                     {takes}: give the site its own \"{flag}\""
                ),
                None => format!(
                    "{file}: \"{flag}\": \"{s}\" at the top of the file doesn't suit {own} {sub}: \
                     {takes}"
                ),
            });
        }
        let flag = format!("--{flag}");
        match value {
            Value::Bool(true) => out.push(flag.into()),
            Value::String(s) => out.extend([flag.into(), s.into()]),
            Value::Number(n) => out.extend([flag.into(), n.to_string().into()]),
            Value::Array(all) => {
                for v in all.iter().filter_map(Value::as_str) {
                    out.extend([flag.clone().into(), v.into()]);
                }
            }
            Value::Object(env) => {
                for (k, v) in env.iter().filter(|(k, _)| !shadowed(k)) {
                    let v = v.as_str().unwrap_or_default();
                    out.extend([flag.clone().into(), format!("{k}={v}").into()]);
                }
            }
            Value::Bool(false) | Value::Null => {}
        }
    }
    let command = site.filter(|_| end == user.len() && takes_command(cmd));
    if let Some((_, site)) = site {
        user[at] = site.url.clone().into();
    }
    out.extend(user);
    if let Some((name, site)) = command {
        out.push("--".into());
        out.extend(site.command(name).into_iter().map(Into::into));
    }
    Ok(out)
}

/// Where the first positional argument of `cmd` is in `args`, which end before any `--`.
fn positional(cmd: &clap::Command, args: &[OsString]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].to_str()?;
        if let Some(long) = a.strip_prefix("--") {
            let takes_value =
                |x: &clap::Arg| x.get_long() == Some(long) && x.get_action().takes_values();
            if !long.contains('=') && cmd.get_arguments().any(takes_value) {
                i += 1;
            }
        } else if !a.starts_with('-') || a == "-" {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether `cmd` takes a command after `--`, as `run` does.
fn takes_command(cmd: &clap::Command) -> bool {
    cmd.get_arguments().any(|a| a.is_last_set())
}

/// The site the `run` arguments in `m` stand for, as `run`'s parser `cmd` read them: each flag
/// given on the command line is the key of the same name.
pub fn site_from(cmd: &clap::Command, m: &clap::ArgMatches) -> Result<Site> {
    let mut site = Map::new();
    for arg in cmd.get_arguments() {
        let id = arg.get_id().as_str();
        if m.value_source(id) != Some(ValueSource::CommandLine) {
            continue;
        }
        let raw = m.get_raw(id).into_iter().flatten();
        let raw: Vec<String> = raw
            .map(|v| v.to_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| anyhow!("--{id} is not UTF-8"))?;
        let one = || Value::String(raw.first().cloned().unwrap_or_default());
        let (key, value) = match id {
            "target" => ("url", one()),
            "command" => {
                let mut command = raw.clone();
                if let Some(program) = command.first_mut() {
                    *program = saved_program(program)?;
                }
                ("command", command.into_iter().collect())
            }
            "env" => {
                let pairs = raw.iter().filter_map(|kv| kv.split_once('='));
                let env = pairs.map(|(k, v)| (k.to_owned(), Value::String(v.to_owned())));
                ("env", Value::Object(env.collect()))
            }
            _ => (
                id,
                match arg.get_action() {
                    clap::ArgAction::SetTrue => Value::Bool(true),
                    clap::ArgAction::Append => raw.iter().cloned().collect(),
                    _ => match (m.try_get_one::<u16>(id), m.try_get_one::<u64>(id)) {
                        (Ok(Some(n)), _) => (*n).into(),
                        (_, Ok(Some(n))) => (*n).into(),
                        _ => one(),
                    },
                },
            ),
        };
        // The flag's name: clap's id is the field's, `login_url` for `--login-url`.
        site.insert(key.replace('_', "-"), value);
    }
    serde_json::from_value(Value::Object(site)).map_err(|e| anyhow!("{e}"))
}

/// The program `p`, typed in a `run`, as a site saves it. A path like `bin/tool` would name another
/// program in each directory the shim runs from: it is saved in full, or under `~/` when in the
/// home directory, so that the file serves every machine.
fn saved_program(p: &str) -> Result<String> {
    if home_relative(p).is_some() || Path::new(p).components().count() < 2 {
        return Ok(p.to_owned());
    }
    let full = std::path::absolute(p).context("finding the command's full path")?;
    let rest = dirs::home_dir().and_then(|h| Some(full.strip_prefix(h).ok()?.to_owned()));
    // Plain names only: `~/../x` is not in the home directory, so such a path stays in full.
    let parts = rest.as_ref().and_then(|rest| {
        let parts = rest.components().map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        });
        parts.collect::<Option<Vec<_>>>()
    });
    match parts {
        Some(parts) => Ok(format!("~/{}", parts.join("/"))),
        None => full
            .into_os_string()
            .into_string()
            .map_err(|p| anyhow!("{} is not UTF-8", Path::new(&p).display())),
    }
}

/// Change the config file at `path` with `change`, which edits its syntax tree, and write it when
/// `check` accepts what it now holds. Only what `change` touches differs: comments, order, layout
/// and line endings stay, and a change that changes nothing writes nothing. A new file, or one with
/// only comments, starts with `$schema`. Returns what the file now holds. Hold [`Paths::lock`]
/// around it.
pub fn update(
    path: &Path,
    change: impl FnOnce(&CstObject) -> Result<()>,
    check: impl FnOnce(&Config) -> Result<()>,
) -> Result<Config> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let (bom, text) = match &old {
        Some(old) => match old.strip_prefix('\u{feff}') {
            Some(text) => ("\u{feff}", text),
            None => ("", old.as_str()),
        },
        None => ("", ""),
    };
    let root = CstRootNode::parse(text, &JSONC)
        .map_err(|e| anyhow!("{}: {e}; fix it first", path.display()))?;
    let start = root.to_string();
    if root.value().is_none() {
        let schema = CstInputValue::String(SCHEMA_URL.to_owned());
        root.set_value(CstInputValue::Object(vec![("$schema".to_owned(), schema)]));
    }
    let Some(top) = root.object_value() else {
        bail!("{} holds no JSON object; fix it first", path.display());
    };
    let schema_only = root.to_string();
    change(&top)?;
    let mut new = root.to_string();
    if new == schema_only {
        new = start; // nothing changed: no `$schema` alone in a file that had nothing
    }
    if old.is_none() && !new.is_empty() && !new.ends_with('\n') {
        new.push('\n');
    }
    let new = format!("{bom}{new}");
    let config = Config::read(path, &new).context("the change")?;
    check(&config)?;
    if old.as_deref().unwrap_or_default() != new {
        write(path, &new)?;
    }
    Ok(config)
}

/// Make the member `key` of `obj` hold `value`, touching only what differs: within an object,
/// members are matched by name, so each keeps its comments when others change.
pub fn set(obj: &CstObject, key: &str, value: &Value) {
    let Some(prop) = obj.get(key) else {
        obj.append(key, input(value));
        return;
    };
    if prop.to_serde_value().as_ref() == Some(value) {
        return;
    }
    match (prop.object_value(), value) {
        (Some(child), Value::Object(want)) => {
            let names = child
                .properties()
                .into_iter()
                .filter_map(|p| p.decoded_name());
            let gone: Vec<String> = names.filter(|n| !want.contains_key(n)).collect();
            for name in gone {
                unset(&child, &name);
            }
            for (k, v) in want {
                set(&child, k, v);
            }
        }
        _ => prop.set_value(input(value)),
    }
}

/// Remove the member `key` of `obj`, with the lines right above it that hold only a comment. A
/// blank line stays, and so does a comment that ends the line of what comes before.
pub fn unset(obj: &CstObject, key: &str) {
    let Some(prop) = obj.get(key) else {
        return;
    };
    let mut before = prop.previous_siblings().collect::<Vec<_>>().into_iter();
    // The member's own line: its indentation, which goes with it.
    for node in before.by_ref() {
        match node {
            CstNode::Leaf(CstLeafNode::Whitespace(_)) => {}
            CstNode::Leaf(CstLeafNode::Newline(_)) => break,
            _ => return prop.remove(),
        }
    }
    // Then each line above, read backwards, with the newline before it: one goes only when that
    // newline shows it held nothing but a comment.
    let (mut doomed, mut line, mut comment) = (Vec::new(), Vec::new(), false);
    for node in before {
        match &node {
            CstNode::Leaf(CstLeafNode::Newline(_)) if comment => {
                line.push(node);
                doomed.append(&mut line);
                comment = false;
                continue;
            }
            CstNode::Leaf(CstLeafNode::Comment(_)) => comment = true,
            CstNode::Leaf(CstLeafNode::Whitespace(_)) => {}
            _ => break,
        }
        line.push(node);
    }
    for node in doomed {
        node.remove();
    }
    prop.remove();
}

fn input(v: &Value) -> CstInputValue {
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(input).collect()),
        Value::Object(o) => {
            // `url` first, as a person writes a site, then by name (see `Config::settings`).
            let (url, mut rest): (Vec<_>, Vec<_>) = o.iter().partition(|(k, _)| *k == "url");
            rest.sort_by_key(|(k, _)| *k);
            let members = url.into_iter().chain(rest);
            CstInputValue::Object(members.map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

/// Write `text` to `path`, or to the file it links to: a config file is often a link into a
/// dotfiles repository, which must stay a link. Written to a new file beside that one, with its
/// mode from the start, flushed to disk, and renamed over it, so a shim reading it at the same time
/// finds the old file or the new, never half of one, and a crash leaves one or the other.
fn write(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let file = linked_file(path)?;
    let dir = file.parent().context("no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = file.file_name().context("no file name")?.to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    // A new file only: never one planted at that name, or a link there.
    open.write(true).create_new(true);
    #[cfg(unix)]
    let mode = std::fs::metadata(&file).ok().map(|m| m.permissions());
    #[cfg(unix)]
    if let Some(mode) = &mode {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        open.mode(mode.mode() & 0o7777);
    }
    let mut tmp_file = open
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    let written = (|| {
        // The mode `open` gave passed through the umask; the old file's is the one to keep.
        #[cfg(unix)]
        if let Some(mode) = mode {
            tmp_file.set_permissions(mode)?;
        }
        tmp_file.write_all(text.as_bytes())?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        std::fs::rename(&tmp, &file)
    })();
    written
        .inspect_err(|_| _ = std::fs::remove_file(&tmp))
        .with_context(|| format!("writing {}", file.display()))
}

/// The file `path` names once links are followed. On Unix a link must belong to the user ssoxy
/// runs as: one someone else planted must not steer a write, say under sudo, to another file.
fn linked_file(path: &Path) -> Result<PathBuf> {
    let mut file = path.to_owned();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_symlink() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    // SAFETY: geteuid has no preconditions and cannot fail.
                    if meta.uid() != unsafe { libc::geteuid() } {
                        bail!(
                            "{} is a link that another user owns: ssoxy doesn't write through it",
                            file.display()
                        );
                    }
                }
                // shortcut: no owner check on Windows, where making a link takes Developer Mode or
                // an administrator; add one (GetSecurityInfo) if a config path outside the user's
                // profile is ever supported.
                let to = std::fs::read_link(&file)
                    .with_context(|| format!("reading the link {}", file.display()))?;
                file = file.parent().context("no directory")?.join(to);
            }
            _ => return Ok(file),
        }
    }
    bail!("{} is a loop of links", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDITED: &str = "// My ssoxy config, linked from dotfiles.\n{\n    \"$schema\": \"x\",\n    // Brave at home.\n    \"browser\": \"brave\",\n    \"sites\": {\n        // TeamCity at work.\n        \"teamcity\": {\n            \"url\": \"https://tc.example.org\", // the cloud one\n            \"env\": {\"TEAMCITY_URL\": \"{url}\"},\n        },\n    },\n}\n";

    fn edit(text: &str, change: impl FnOnce(&CstObject)) -> String {
        let root = CstRootNode::parse(text, &JSONC).unwrap();
        change(&root.object_value().unwrap());
        root.to_string()
    }

    #[test]
    fn an_edit_changes_only_its_member_and_keeps_comments_and_layout() {
        let out = edit(EDITED, |top| {
            let site = top.object_value("sites").unwrap();
            set(
                &site,
                "teamcity",
                &serde_json::json!({
                    "url": "https://tc.example.org",
                    "env": {"TEAMCITY_URL": "{url}", "TEAMCITY_TOKEN": "{token}"},
                    "shim": true,
                }),
            );
        });
        let want = "// My ssoxy config, linked from dotfiles.\n{\n    \"$schema\": \"x\",\n    // Brave at home.\n    \"browser\": \"brave\",\n    \"sites\": {\n        // TeamCity at work.\n        \"teamcity\": {\n            \"url\": \"https://tc.example.org\", // the cloud one\n            \"env\": {\n                \"TEAMCITY_URL\": \"{url}\",\n                \"TEAMCITY_TOKEN\": \"{token}\"\n            },\n            \"shim\": true,\n        },\n    },\n}\n";
        assert_eq!(out, want);
        // Setting what is there already changes nothing.
        let (site, _) = Config::parse(&out).unwrap();
        assert!(site.sites["teamcity"].shim);
        let again = edit(&out, |top| {
            let sites = top.object_value("sites").unwrap();
            set(
                &sites,
                "teamcity",
                &serde_json::to_value(&site.sites["teamcity"]).unwrap(),
            );
        });
        assert_eq!(again, out);
        // Removing a member takes the comment lines above it along, and nothing else.
        let out = edit(EDITED, |top| unset(top, "browser"));
        let want = EDITED.replace("    // Brave at home.\n    \"browser\": \"brave\",\n", "");
        assert_eq!(out, want);
        let text = "{\n  \"a\": 1, // about a\n\n  // about the rest\n\n  // about b\n  // more\n  \"b\": 2\n}";
        let out = edit(text, |top| unset(top, "b"));
        assert_eq!(out, "{\n  \"a\": 1 // about a\n\n  // about the rest\n\n}");
    }

    #[test]
    fn comments_go_with_their_own_line_only() {
        // A comment that ends the line above stays, on an object's opening line too.
        let text = "{\n  \"browser\": \"chrome\", // work laptop\n  \"shim\": true\n}";
        let out = edit(text, |top| unset(top, "shim"));
        assert_eq!(out, "{\n  \"browser\": \"chrome\" // work laptop\n}");
        let text = "{ // note\n  \"shim\": true,\n  \"a\": 1\n}";
        let out = edit(text, |top| unset(top, "shim"));
        assert_eq!(out, "{ // note\n  \"a\": 1\n}");
        // A member `set` drops takes its comment lines along, as `unset` does.
        let text = "{\"s\": {\n    // about a\n    \"a\": 1,\n    \"b\": 2\n  }}";
        let out = edit(text, |top| set(top, "s", &serde_json::json!({"b": 2})));
        assert_eq!(out, "{\"s\": {\n    \"b\": 2\n  }}");
    }

    #[test]
    fn an_empty_file_or_one_with_a_bom_takes_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let site = serde_json::json!({"url": "https://a.test"});
        let add = |top: &CstObject| {
            set(&top.object_value_or_set("sites"), "a", &site);
            Ok(())
        };
        // Nothing to change: no file appears.
        update(&path, |_| Ok(()), |_| Ok(())).unwrap();
        assert!(!path.exists());
        for (before, starts) in [
            ("", "{\n  \"$schema\""),
            ("// mine\n", "// mine\n{\n  \"$schema\""),
            ("\u{feff}{\r\n}\r\n", "\u{feff}{\r\n  \"sites\""),
        ] {
            std::fs::write(&path, before).unwrap();
            let config = update(&path, add, |_| Ok(())).unwrap();
            assert_eq!(config.sites["a"].url, "https://a.test");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.starts_with(starts), "{before:?} became {text:?}");
            assert_eq!(
                Config::load(&path).unwrap().sites["a"].url,
                "https://a.test"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_write_keeps_the_file_s_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let add = |top: &CstObject| {
            set(top, "browser", &Value::String("brave".into()));
            Ok(())
        };
        update(&path, add, |_| Ok(())).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_command_s_program_is_a_name_a_full_path_or_under_home() {
        let parse = |program: &str| {
            let text = format!(
                "{{\"sites\": {{\"a\": {{\"url\": \"https://a.test\", \"command\": [{}, \"x\"]}}}}}}",
                serde_json::to_string(program).unwrap()
            );
            Config::parse(&text).map(|(c, _)| c.sites["a"].command.clone())
        };
        assert_eq!(parse("tool").unwrap(), ["tool", "x"]);
        let full = if cfg!(windows) {
            r"C:\tools\tool.exe"
        } else {
            "/usr/bin/tool"
        };
        assert_eq!(parse(full).unwrap(), [full, "x"]);
        // `~/` stays in the site, as `shim add` writes it back, and the command finds it at home.
        let home = dirs::home_dir().unwrap().join("bin").join("tool");
        assert_eq!(parse("~/bin/tool").unwrap(), ["~/bin/tool", "x"]);
        let site: Site = serde_json::from_value(serde_json::json!(
            {"url": "https://a.test", "command": ["~/bin/tool", "x"]}
        ))
        .unwrap();
        assert_eq!(site.command("a"), [home.to_str().unwrap(), "x"]);
        if cfg!(windows) {
            assert_eq!(parse(r"~\bin\tool").unwrap(), [r"~\bin\tool", "x"]);
        }
        for relative in ["bin/tool", "./tool", "../tool"] {
            let e = format!("{:#}", parse(relative).unwrap_err());
            assert!(
                e.contains("is a relative path") && e.contains("column 55"),
                "{e}"
            );
        }
        // `shim add` saves a program in the home directory under `~/`, for every machine.
        assert_eq!(saved_program(home.to_str().unwrap()).unwrap(), "~/bin/tool");
        assert_eq!(saved_program("~/bin/tool").unwrap(), "~/bin/tool");
        assert_eq!(saved_program("tool").unwrap(), "tool");
        // A path that leaves the home directory is not saved under `~/`.
        let out = dirs::home_dir()
            .unwrap()
            .join("..")
            .join("other")
            .join("tool");
        let saved = saved_program(out.to_str().unwrap()).unwrap();
        assert!(!saved.starts_with('~'), "{saved}");
    }

    #[test]
    fn crlf_and_tabs_stay_in_what_an_edit_adds() {
        let text =
            "{\r\n\t\"sites\": {\r\n\t\t\"a\": {\"url\": \"https://a.test\"}\r\n\t}\r\n}\r\n";
        let out = edit(text, |top| {
            let sites = top.object_value("sites").unwrap();
            set(
                &sites,
                "b",
                &serde_json::json!({"url": "https://b.test", "shim": true}),
            );
        });
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "LF only where CRLF was: {out:?}"
        );
        assert!(out.contains("\r\n\t\t\"b\": {\r\n\t\t\t\"url\""), "{out:?}");
    }

    #[test]
    fn a_new_file_names_the_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ssoxy").join(FILE);
        let site = serde_json::json!({"url": "https://a.test", "shim": true});
        update(
            &path,
            |top| {
                set(&top.object_value_or_set("sites"), "a", &site);
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\n  \"$schema\": \"{SCHEMA_URL}\",\n  \"sites\": {{\n    \"a\": {{\n      \
                 \"url\": \"https://a.test\",\n      \"shim\": true\n    }}\n  }}\n}}\n"
            )
        );
        assert!(Config::load(&path).unwrap().sites["a"].shim);
    }

    #[test]
    fn a_write_goes_through_a_link_and_a_refused_change_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        std::fs::create_dir(&dotfiles).unwrap();
        let real = dotfiles.join(FILE);
        std::fs::write(&real, EDITED).unwrap();
        let link = dir.path().join(FILE);
        #[cfg(unix)]
        std::os::unix::fs::symlink("dotfiles/config.jsonc", &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_file(r"dotfiles\config.jsonc", &link) {
            eprintln!("no file links here (Developer Mode is off): {e}");
            return;
        }
        let shim = |top: &CstObject| {
            let site = top
                .object_value("sites")
                .unwrap()
                .object_value("teamcity")
                .unwrap();
            set(&site, "shim", &Value::Bool(true));
            Ok(())
        };
        let refused = update(&link, shim, |_| bail!("no"));
        assert!(refused.is_err());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), EDITED);
        update(&link, shim, |_| Ok(())).unwrap();
        assert!(
            std::fs::symlink_metadata(&link).unwrap().is_symlink(),
            "still a link"
        );
        let text = std::fs::read_to_string(&real).unwrap();
        assert!(text.contains("\"shim\": true") && text.contains("// TeamCity at work."));
        let files: Vec<_> = std::fs::read_dir(&dotfiles).unwrap().collect();
        assert_eq!(files.len(), 1, "no temporary file left behind");
    }

    #[test]
    fn typos_and_wrong_values_say_where() {
        // An unknown key is skipped with a warning that says where: the file may be shared with a
        // newer ssoxy.
        let text = "{\n  \"sites\": {\n    \"a\": {\"url\": \"https://a.test\", \"browsr\": \"brave\"}\n  },\n  \"new\": [1]\n}";
        let (config, unknown) = Config::parse(text).unwrap();
        assert_eq!(config.sites["a"].url, "https://a.test");
        assert_eq!(
            unknown,
            [
                "unknown key `sites.a.browsr` on line 3 column 36, skipped: a typo, or a key from a \
                 newer ssoxy",
                "unknown key `new` on line 5 column 3, skipped: a typo, or a key from a newer ssoxy",
            ]
        );
        // A wrong value is pointed at where it is, not at the object around it.
        let e = Config::parse("{\n  \"browser\": \"brve\"\n}")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("unknown value `brve`, expected one of chrome,")
                && e.contains("line 2 column 14"),
            "{e}"
        );
        let e = Config::parse("{\"sites\": {\"a\": {\"url\": \"a.test\"}}}").unwrap_err();
        assert!(e.to_string().contains("such as https://a.test"), "{e}");
        assert!(e.to_string().contains("column 25"), "{e}");
        let text = "{\"sites\": {\"a\": {\"url\": \"https://a.test\", \"login-url\": \"nope\"}}}";
        let e = Config::parse(text).unwrap_err().to_string();
        assert!(
            e.contains("nope is not a URL") && e.contains("column 56"),
            "{e}"
        );
        let e = Config::parse("{\"sites\": {\"ssoxy-a\": {\"url\": \"https://a.test\"}}}");
        assert!(format!("{:#}", e.unwrap_err()).contains("site \"ssoxy-a\""));
        assert!(
            Config::parse("").unwrap().0.sites.is_empty(),
            "an empty file is no config"
        );
        assert!(Config::parse("{'a': 1}").is_err(), "JSONC, not JSON5");
    }

    /// The schema editors use is the one these types make. `SSOXY_WRITE_SCHEMA=1` writes it.
    #[cfg(feature = "schema")]
    #[test]
    fn the_schema_file_is_up_to_date() {
        use schemars::transform::{RecursiveTransform, Transform};
        // Doc comments wrap at 100 columns; editors show a description as one paragraph. And
        // `writeOnly`, from `skip_serializing`, would tell editors something untrue: ssoxy only reads
        // `$schema` and `sites` through serde (edits go through the CST).
        fn tidy(schema: &mut schemars::Schema) {
            if let Some(obj) = schema.as_object_mut() {
                obj.remove("writeOnly");
                if let Some(serde_json::Value::String(text)) = obj.get_mut("description") {
                    *text = text
                        .replace("\n\n", "\u{0}")
                        .replace('\n', " ")
                        .replace('\u{0}', "\n\n");
                }
            }
        }
        let mut schema = schemars::generate::SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<Config>();
        RecursiveTransform(tidy).transform(&mut schema);
        // By name: a workspace build turns on serde_json's `preserve_order` (see
        // `Config::settings`), which would give the fields' order instead.
        let mut schema = serde_json::to_value(&schema).unwrap();
        schema.sort_all_objects();
        let json = serde_json::to_string_pretty(&schema).unwrap() + "\n";
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/config.schema.json");
        if std::env::var_os("SSOXY_WRITE_SCHEMA").is_some() {
            std::fs::write(&file, &json).unwrap();
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed.replace("\r\n", "\n") == json,
            "schema/config.schema.json is out of date: run `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema`"
        );
    }

    #[test]
    fn choices_are_the_names_the_flags_take() {
        for b in Browser::value_variants() {
            let json = serde_json::to_value(Choice(*b)).unwrap();
            assert_eq!(json, b.id());
            assert_eq!(
                serde_json::from_value::<Choice<Browser>>(json).unwrap().0,
                *b
            );
        }
        assert_eq!(Method::Extension.binary(), "ssoxy-extension");
    }

    /// A binary's parser with `run` and `mcp` as the method binaries have them.
    fn cli() -> clap::Command {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            command: Sub,
        }
        #[derive(clap::Subcommand)]
        enum Sub {
            Run {
                #[command(flatten)]
                run: crate::config::RunArgs,
                #[arg(long, value_enum)]
                browser: Option<Browser>,
            },
            Mcp(crate::bridge::McpArgs),
            Shim,
        }
        <Cli as clap::CommandFactory>::command()
    }

    fn strings(s: &[&str]) -> Vec<OsString> {
        s.iter().map(Into::into).collect()
    }

    #[test]
    fn a_site_s_name_stands_for_its_url_and_settings() {
        let (config, _) = Config::parse(
            r#"{
              "browser": "brave", "notify": "never",
              "sites": {
                "tc": {"url": "https://tc.test", "method": "cookies", "browser": "edge",
                       "env": {"T": "{token}", "U": "{url}"}, "login-url": "https://tc.test/login",
                       "seed-cookie": ["a=1"], "command": ["teamcity", "--x"]},
                "mcp": {"url": "https://mcp.test/mcp", "env": {"T": "{token}"}}
              }
            }"#,
        )
        .unwrap();
        let run = |args: &[&str]| expand("ssoxy-cookies", &cli(), strings(args), &config);
        // SSOXY_NOTIFY may be set where the tests run; it wins over the file.
        let notify: &[&str] = match std::env::var_os("SSOXY_NOTIFY") {
            Some(_) => &[],
            None => &["--notify", "never"],
        };
        let want = |rest: &[&str]| {
            // By name, a site's own value in its default's place.
            let mut w = strings(&["ssoxy-cookies", "run", "--browser", "edge"]);
            w.extend(strings(&["--env", "T={token}", "--env", "U={url}"]));
            w.extend(strings(&["--login-url", "https://tc.test/login"]));
            w.extend(strings(notify));
            w.extend(strings(&["--seed-cookie", "a=1"]));
            w.extend(strings(rest));
            w
        };
        assert_eq!(
            run(&["ssoxy-cookies", "run", "tc"]).unwrap(),
            want(&["https://tc.test", "--", "teamcity", "--x"])
        );
        // The user's flags win, a variable they set replaces the site's (which `run` would still
        // count as giving the command the token), and their command replaces the site's.
        let user = ["--browser", "chrome", "tc", "--env", "T=x", "--", "other"];
        let got = run(&[&["ssoxy-cookies", "run"][..], &user].concat()).unwrap();
        let mut w = want(&[
            "--browser",
            "chrome",
            "https://tc.test",
            "--env",
            "T=x",
            "--",
            "other",
        ]);
        w.drain(2..6);
        assert_eq!(got, w);
        let got = run(&["ssoxy-cookies", "run", "tc", "--env=U=y"]).unwrap();
        assert!(got.contains(&"T={token}".into()) && !got.contains(&"U={url}".into()));

        // `mcp` has no `--env` or `--browser` and takes the rest; a URL gets the defaults.
        let got = run(&["ssoxy-cookies", "mcp", "mcp"]).unwrap();
        let mut w = strings(&["ssoxy-cookies", "mcp"]);
        w.extend(strings(notify));
        w.extend(strings(&["https://mcp.test/mcp"]));
        assert_eq!(got, w);
        let got = run(&["ssoxy-cookies", "run", "https://x.test", "--", "c"]).unwrap();
        let mut w = strings(&["ssoxy-cookies", "run", "--browser", "brave"]);
        w.extend(strings(notify));
        w.extend(strings(&["https://x.test", "--", "c"]));
        assert_eq!(got, w);

        // Other subcommands, and other binaries' sites, are left alone or refused.
        let shim = strings(&["ssoxy-cookies", "shim", "tc"]);
        assert_eq!(
            expand("ssoxy-cookies", &cli(), shim.clone(), &config).unwrap(),
            shim
        );
        let other = expand(
            "ssoxy-extension",
            &cli(),
            strings(&["x", "run", "tc"]),
            &config,
        );
        assert!(
            other
                .unwrap_err()
                .to_string()
                .contains("run `ssoxy-cookies run tc`")
        );
        let missing = run(&["ssoxy-cookies", "run", "nope"])
            .unwrap_err()
            .to_string();
        assert!(missing.contains("no site named nope"), "{missing}");
    }

    #[test]
    fn a_value_the_subcommand_refuses_names_the_file_and_a_typed_flag_wins() {
        use clap::{Arg, ArgAction};
        let run = clap::Command::new("run")
            .arg(Arg::new("target"))
            .arg(
                Arg::new("browser")
                    .long("browser")
                    .value_parser(["chrome", "edge"]),
            )
            .arg(Arg::new("attach").long("attach").action(ArgAction::SetTrue))
            .arg(Arg::new("launch").long("launch").action(ArgAction::SetTrue))
            .arg(Arg::new("command").last(true).num_args(1..));
        let cli = clap::Command::new("ssoxy-ui").subcommand(run);
        let (mut config, _) = Config::parse(
            r#"{"browser": "firefox", "sites": {"a": {"url": "https://a.test", "attach": true}}}"#,
        )
        .unwrap();
        config.path = PathBuf::from("config.jsonc");
        let expand = |args: &[&str]| expand("ssoxy-ui", &cli, strings(args), &config);
        let e = expand(&["ssoxy-ui", "run", "a"]).unwrap_err().to_string();
        assert_eq!(
            e,
            "config.jsonc: the site a gets \"browser\": \"firefox\" from the top of the file, but \
             `ssoxy-ui run --browser` takes chrome, edge: give the site its own \"browser\""
        );
        let got = expand(&["ssoxy-ui", "run", "a", "--browser", "edge"]).unwrap();
        assert_eq!(
            got,
            strings(&[
                "ssoxy-ui",
                "run",
                "--attach",
                "https://a.test",
                "--browser",
                "edge",
                "--",
                "a"
            ])
        );
        let got = expand(&["ssoxy-ui", "run", "--launch", "a", "--browser", "edge"]).unwrap();
        assert_eq!(
            got,
            strings(&[
                "ssoxy-ui",
                "run",
                "--launch",
                "https://a.test",
                "--browser",
                "edge",
                "--",
                "a"
            ])
        );
    }

    /// ADR 0015: every flag of `run` and `mcp` is a key of a site, so the file can hold it.
    #[cfg(feature = "schema")]
    #[test]
    fn every_run_and_mcp_flag_is_a_site_s_key() {
        let schema = schemars::schema_for!(Site);
        let keys = schema.get("properties").and_then(Value::as_object).unwrap();
        let cli = cli();
        for sub in ["run", "mcp"] {
            for arg in cli.find_subcommand(sub).unwrap().get_arguments() {
                let Some(long) = arg.get_long().filter(|_| !arg.is_hide_set()) else {
                    continue;
                };
                assert!(
                    keys.contains_key(long),
                    "`{sub} --{long}` has no key in a site"
                );
            }
        }
    }

    #[test]
    fn the_flags_of_a_run_make_its_site() {
        let cli = cli();
        let argv = [
            "x",
            "run",
            "https://tc.test",
            "--browser",
            "brave",
            "--env",
            "T={token}",
            "--port",
            "8080",
            "--seed-cookie",
            "a=1",
            "--no-open",
            "--ask",
            "on",
            "--",
            "teamcity",
        ];
        let m = cli.clone().try_get_matches_from(argv).unwrap();
        let run = cli.find_subcommand("run").unwrap();
        let site = site_from(run, m.subcommand_matches("run").unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&site).unwrap(),
            serde_json::json!({
                "url": "https://tc.test", "browser": "brave", "env": {"T": "{token}"},
                "port": 8080, "ask": "always", "command": ["teamcity"],
                "seed-cookie": ["a=1"], "no-open": true,
            })
        );
    }
}
