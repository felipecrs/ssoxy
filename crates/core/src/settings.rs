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
#[derive(Deserialize, Serialize, Default, Debug)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "ssoxy config file", extend("$id" = SCHEMA_URL)))]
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
    pub sites: BTreeMap<String, Site>,
}

/// A site: what `run`, `mcp`, `serve`, `cookies` and a shim need for it. Each key is the flag of
/// the same name (`login-url` is `--login-url`); a method binary uses the keys it has flags for and
/// ignores the rest, so one site serves `run` and `mcp` alike.
#[derive(Deserialize, Serialize, Default, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_url: Option<String>,
    /// Pass on requests that carry no `Authorization`, without your session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_anonymous: bool,
    /// Do not add `X-Requested-With: XMLHttpRequest` to upstream requests.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_xhr_header: bool,
    /// The local port: the proxy's for `run`, the MCP endpoint's for `serve`.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_url: Option<String>,
    /// `ssoxy-ui` and `ssoxy-capture`: seconds to wait for each step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// The command `run` and the shim run, with its leading arguments (default: the site's
    /// name). `run <site>` runs it when no `--` follows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// Put a command named after the site in ssoxy's shim directory, which runs the real command
    /// through ssoxy. `<method> shim sync` makes it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub shim: bool,
    // Test hooks, as the hidden flags of the same name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub seed_cookie: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub no_open: bool,
}

impl Site {
    /// The command and its leading arguments: `command`, or the site's name.
    pub fn command(&self, name: &str) -> Vec<String> {
        if self.command.is_empty() {
            vec![name.to_owned()]
        } else {
            self.command.clone()
        }
    }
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
    /// The config at `path`, or the defaults when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).with_context(|| path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let config: Option<Self> =
            jsonc_parser::parse_to_serde_value(text, &JSONC).map_err(|e| anyhow!("{e}"))?;
        let config = config.unwrap_or_default();
        for name in config.sites.keys() {
            check_name(name).with_context(|| format!("site {name:?}"))?;
        }
        Ok(config)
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
        out
    }

    /// The method binary for `site`, if the site or the defaults name one.
    pub fn binary(&self, site: &Site) -> Option<String> {
        let method = site.method.or(self.method);
        method.map(|m| m.0.binary())
    }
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

/// The arguments for the binary `own` to parse: the process's own, the `run` a shim stands for when
/// started under a shim's name, and in either, a site's settings where a site's name stands in for
/// the URL. `cli` is the binary's parser, for which flags each subcommand takes. Exits with an
/// error when the config file or a shim is broken. Call it first in `main`, before any thread
/// starts.
pub fn argv(own: &str, cli: fn() -> clap::Command) -> Vec<OsString> {
    let args = (|| {
        let paths = Paths::get()?;
        let args = crate::shim::argv(own, &paths)?;
        // Only these read the file: a broken one leaves `--help` and `shim` working.
        let sub = args.get(1).and_then(|a| a.to_str());
        if !sub.is_some_and(|s| BY_SITE.contains(&s)) {
            return Ok(args);
        }
        let config = Config::load(&paths.config)?;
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
                "no site named {first} in the config file: add it under \"sites\", or give the URL, \
                 such as https://{first}"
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
    let given: Vec<&str> = user[..end]
        .iter()
        .filter_map(|a| a.to_str()?.strip_prefix("--"))
        .map(|a| a.split('=').next().unwrap_or(a))
        .collect();
    let mut out = args[..2].to_vec();
    for (flag, value) in &settings {
        let Some(arg) = cmd.get_arguments().find(|a| a.get_long() == Some(flag)) else {
            continue; // `url`, `command`, `shim`, `method`, and flags this subcommand lacks
        };
        let env = arg.get_env().is_some_and(|v| std::env::var_os(v).is_some());
        if env || (flag != "env" && given.contains(&flag.as_str())) {
            continue;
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
                for (k, v) in env {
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
            "command" => ("command", raw.iter().cloned().collect()),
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

/// Change the config file at `path` with `change`, which edits its syntax tree, and write it when
/// `check` accepts what it now holds. Only what `change` touches differs: comments, order, layout
/// and line endings stay, and a change that changes nothing writes nothing. A new file starts with
/// `$schema`. Hold [`Paths::lock`] around it.
pub fn update(
    path: &Path,
    change: impl FnOnce(&CstObject) -> Result<()>,
    check: impl FnOnce(&Config) -> Result<()>,
) -> Result<()> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let text = old.clone().unwrap_or_else(|| new_file(""));
    let root = CstRootNode::parse(&text, &JSONC)
        .map_err(|e| anyhow!("{}: {e}; fix it first", path.display()))?;
    let Some(top) = root.object_value() else {
        bail!("{} holds no JSON object; fix it first", path.display());
    };
    change(&top)?;
    let new = root.to_string();
    let config =
        Config::parse(&new).with_context(|| format!("the change to {}", path.display()))?;
    check(&config)?;
    if old.as_deref() == Some(new.as_str()) {
        return Ok(());
    }
    write(path, &new)
}

/// A config file that names the schema and holds `body`, the members after it.
fn new_file(body: &str) -> String {
    format!("{{\n  \"$schema\": \"{SCHEMA_URL}\"{body}\n}}\n")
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
            for p in child.properties() {
                if p.decoded_name().is_some_and(|n| !want.contains_key(&n)) {
                    p.remove();
                }
            }
            for (k, v) in want {
                set(&child, k, v);
            }
        }
        _ => prop.set_value(input(value)),
    }
}

/// Remove the member `key` of `obj`, with the comment lines right above it: a blank line, or a
/// comment that ends the line of what comes before, stays.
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
    // Then the lines above, each with the newline before it, while they hold only a comment.
    let (mut doomed, mut line, mut comment) = (Vec::new(), Vec::new(), false);
    for node in before {
        match &node {
            CstNode::Leaf(CstLeafNode::Newline(_)) if !comment => break,
            CstNode::Leaf(CstLeafNode::Newline(_)) => comment = false,
            CstNode::Leaf(CstLeafNode::Comment(_)) => comment = true,
            CstNode::Leaf(CstLeafNode::Whitespace(_)) => {}
            _ => break,
        }
        let ends = node.is_newline();
        line.push(node);
        if ends {
            doomed.append(&mut line);
        }
    }
    if comment {
        // The comment that opens the file.
        doomed.append(&mut line);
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
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

/// Write `text` to `path`, or to the file it links to: a config file is often a link into a
/// dotfiles repository, which must stay a link. Written beside that file and renamed over it, so a
/// shim reading it at the same time finds the old file or the new, never half of one.
fn write(path: &Path, text: &str) -> Result<()> {
    let file = linked_file(path)?;
    let dir = file.parent().context("no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = file.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, text)
        .and_then(|()| match std::fs::metadata(&file) {
            Ok(meta) => std::fs::set_permissions(&tmp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&tmp, &file));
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
        let site = Config::parse(&out).unwrap();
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
        let e = Config::parse("{\n  \"sites\": {\n    \"a\": {\"url\": \"https://a.test\", \"browsr\": \"brave\"}\n  }\n}").unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("unknown field `browsr`") && e.contains("line 3"),
            "{e}"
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
        let e = Config::parse("{\"sites\": {\"ssoxy-a\": {\"url\": \"https://a.test\"}}}");
        assert!(format!("{:#}", e.unwrap_err()).contains("site \"ssoxy-a\""));
        assert!(
            Config::parse("").unwrap().sites.is_empty(),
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
        let config = Config::parse(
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
            // The defaults' order, then the site's: a site's own value takes its default's place.
            let mut w = strings(&["ssoxy-cookies", "run", "--browser", "edge"]);
            w.extend(strings(notify));
            w.extend(strings(&["--env", "T={token}", "--env", "U={url}"]));
            w.extend(strings(&["--login-url", "https://tc.test/login"]));
            w.extend(strings(&["--seed-cookie", "a=1"]));
            w.extend(strings(rest));
            w
        };
        assert_eq!(
            run(&["ssoxy-cookies", "run", "tc"]).unwrap(),
            want(&["https://tc.test", "--", "teamcity", "--x"])
        );
        // The user's flags win, their `--env` comes later and so wins too, and their command
        // replaces the site's.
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
        w.drain(2..4);
        assert_eq!(got, w);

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
