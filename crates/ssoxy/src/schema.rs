//! `ssoxy schema [COMMAND...] [--json]`: what each command takes, changes and answers, for an
//! agent that has not read the docs (ADR 0038). Its flags come from the clap definitions, so they
//! cannot drift; what a command changes and the shape of the `data` it answers with are in
//! [`CONTRACTS`], and a test fails for a command that has no entry there, or an entry for a
//! command that is gone.
use clap::{Arg, ArgAction, Command};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;
use ssoxy_core::output::CONTRACT;
use ssoxy_extension::{Setup, Uninstalled};
use ssoxy_webtools::check::Run;
use ssoxy_webtools::cli::{Added, Listed};
use ssoxy_webtools::download::Saved;
use ssoxy_webtools::tools::actions::{Actions, Ran};
use ssoxy_webtools::tools::{
    Cashback, Drafted, Fetched, Flown, Probed, Promos, Screenshot, Searched, Shopped, SiteSearched,
    Stayed,
};

/// What a command does besides print: for the agent to weigh before it runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Reads your signed-in session from your browser (cookie names, or the cookies themselves
    /// into the proxy it runs), and sends it to the sites you allowed.
    ReadsSession,
    /// Loads web pages in your browser, or in ssoxy's own, with your session where a site is
    /// allowed it.
    LoadsPages,
    /// Writes or removes files, registry keys or config on this machine.
    WritesFiles,
    /// Acts on a site in your account, such as activating coupons. It asks you first.
    ChangesAccounts,
    /// Keeps running and serves MCP or HTTP until it is stopped.
    Serves,
    /// Runs the command it is given.
    RunsCommand,
    /// May ask you in a dialog, or tell you in a notification.
    AsksUser,
}

use Effect::*;

/// What one command is, beyond its flags.
pub struct Contract {
    /// The command's words, such as `web search`.
    pub command: &'static str,
    pub effects: &'static [Effect],
    /// The JSON Schema of the `data` it answers with under `--json`; none for a command that
    /// prints no envelope: its own output, or its child's, and its exit code.
    pub data: Option<fn() -> Value>,
}

/// The schema of what `T` serializes to: a field that may be left out of the JSON is not required.
fn schema_of<T: JsonSchema>() -> Value {
    let settings = schemars::generate::SchemaSettings::draft2020_12().for_serialize();
    let schema = settings.into_generator().into_root_schema_for::<T>();
    serde_json::to_value(schema).unwrap_or_default()
}

macro_rules! data {
    ($t:ty) => {
        Some(schema_of::<$t> as fn() -> Value)
    };
}

/// Every command that is not hidden.
pub const CONTRACTS: &[Contract] = &[
    Contract {
        command: "run",
        effects: &[ReadsSession, RunsCommand, AsksUser],
        data: None,
    },
    // With no site, ssoxy's own tools: they load pages, act for the user and write `allow`.
    Contract {
        command: "mcp",
        effects: &[
            ReadsSession,
            LoadsPages,
            ChangesAccounts,
            WritesFiles,
            Serves,
            AsksUser,
        ],
        data: None,
    },
    Contract {
        command: "mcp config",
        effects: &[],
        data: data!(ssoxy_core::mcp_config::Printed),
    },
    Contract {
        command: "cookies",
        effects: &[ReadsSession],
        data: data!(ssoxy_core::cookie::Names),
    },
    // `curl` for a site: the body is the site's, as it sent it, and `--json` is curl's (a body to
    // send). Its own failures are text on stderr with the exit codes of the contract.
    Contract {
        command: "request",
        effects: &[ReadsSession, AsksUser],
        data: None,
    },
    // The host's own protocol (ADR 0046): its JSON on stdin and stdout, and always exit code 0.
    Contract {
        command: "hook pre-tool-use",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "hook session-start",
        effects: &[],
        data: None,
    },
    // The dashboard (ADR 0051): it prints no data. Without a terminal it is a usage error.
    Contract {
        command: "tui",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "web search",
        effects: &[LoadsPages, AsksUser],
        data: data!(Searched),
    },
    Contract {
        command: "web fetch",
        effects: &[LoadsPages, AsksUser],
        data: data!(Fetched),
    },
    Contract {
        command: "web download",
        effects: &[ReadsSession, WritesFiles, AsksUser],
        data: data!(Saved),
    },
    Contract {
        command: "web probe",
        effects: &[LoadsPages, AsksUser],
        data: data!(Probed),
    },
    Contract {
        command: "web screenshot",
        effects: &[LoadsPages, AsksUser, WritesFiles],
        data: data!(Screenshot),
    },
    Contract {
        command: "web products",
        effects: &[LoadsPages, AsksUser],
        data: data!(Shopped),
    },
    Contract {
        command: "web stays",
        effects: &[LoadsPages, AsksUser],
        data: data!(Stayed),
    },
    Contract {
        command: "web flights",
        effects: &[LoadsPages, AsksUser],
        data: data!(Flown),
    },
    Contract {
        command: "web promos",
        effects: &[LoadsPages, AsksUser],
        data: data!(Promos),
    },
    Contract {
        command: "web website",
        effects: &[LoadsPages, AsksUser],
        data: data!(SiteSearched),
    },
    Contract {
        command: "web cashback",
        effects: &[LoadsPages, AsksUser],
        data: data!(Cashback),
    },
    Contract {
        command: "web catalog list",
        effects: &[],
        data: data!(Listed),
    },
    Contract {
        command: "web catalog add",
        effects: &[WritesFiles, AsksUser],
        data: data!(Added),
    },
    Contract {
        command: "web catalog new",
        effects: &[LoadsPages, WritesFiles, AsksUser],
        data: data!(Drafted),
    },
    Contract {
        command: "web catalog check",
        effects: &[LoadsPages, WritesFiles],
        data: data!(Run),
    },
    Contract {
        command: "web actions list",
        effects: &[LoadsPages, AsksUser],
        data: data!(Actions),
    },
    Contract {
        command: "web actions notify",
        effects: &[LoadsPages, WritesFiles, AsksUser],
        data: data!(Actions),
    },
    Contract {
        command: "web actions run",
        effects: &[LoadsPages, ChangesAccounts, WritesFiles, AsksUser],
        data: data!(Ran),
    },
    Contract {
        command: "setup",
        effects: &[WritesFiles],
        data: data!(Setup),
    },
    Contract {
        command: "uninstall",
        effects: &[WritesFiles],
        data: data!(Uninstalled),
    },
    Contract {
        command: "allow add",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "allow remove",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "allow list",
        effects: &[],
        data: data!(ssoxy_core::allow::Allowed),
    },
    Contract {
        command: "shim add",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "shim list",
        effects: &[],
        data: data!(ssoxy_core::shim::Shims),
    },
    Contract {
        command: "shim sync",
        effects: &[WritesFiles],
        data: data!(ssoxy_core::shim::Synced),
    },
    Contract {
        command: "shim remove",
        effects: &[WritesFiles],
        data: None,
    },
    Contract {
        command: "log",
        effects: &[],
        data: data!(ssoxy_core::log::view::Entries),
    },
    Contract {
        command: "schema",
        effects: &[],
        data: data!(Schema),
    },
];

/// What `ssoxy schema` answers (`data`).
#[derive(Serialize, JsonSchema)]
pub struct Schema {
    /// The version of the output contract, which only grows: a field may be added; none is
    /// removed, renamed or given another meaning within one version.
    pub contract: u32,
    /// The ssoxy that answered.
    pub ssoxy: String,
    pub commands: Vec<CommandSchema>,
}

/// One command of [`Schema`].
#[derive(Serialize, JsonSchema)]
pub struct CommandSchema {
    /// Its words, such as `web search`.
    pub command: String,
    /// What it does, in a sentence.
    pub about: String,
    /// Its flags and positional arguments.
    pub args: Vec<ArgSchema>,
    /// What it changes or reads besides what it prints.
    pub effects: Vec<Effect>,
    /// Whether it prints the envelope under `--json`: `{ok, data | error, warnings}`.
    pub envelope: bool,
    /// The JSON Schema of the `data` of that envelope, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// One flag or positional argument of a [`CommandSchema`].
#[derive(Serialize, JsonSchema)]
pub struct ArgSchema {
    /// `--engine`, or the name of a positional argument.
    pub name: String,
    pub positional: bool,
    pub required: bool,
    /// It may be given more than once.
    pub repeatable: bool,
    /// Whether it takes no value: a switch.
    pub switch: bool,
    /// The values it takes, when they are a fixed list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The environment variable that sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub help: String,
}

fn arg(a: &Arg) -> ArgSchema {
    let positional = a.is_positional();
    let switch = !positional && !a.get_action().takes_values();
    ArgSchema {
        name: match a.get_long() {
            Some(long) => format!("--{long}"),
            None => a.get_id().to_string(),
        },
        positional,
        required: a.is_required_set(),
        repeatable: matches!(a.get_action(), ArgAction::Append | ArgAction::Count)
            || (positional && a.is_last_set()),
        switch,
        values: (a.get_possible_values().iter())
            .map(|v| v.get_name().to_owned())
            .collect(),
        default: a
            .get_default_values()
            .first()
            .map(|d| d.to_string_lossy().into_owned()),
        env: a.get_env().map(|e| e.to_string_lossy().into_owned()),
        help: a.get_help().map(ToString::to_string).unwrap_or_default(),
    }
}

/// The leaf commands of `cli`, by their words, in the order `--help` lists them. Hidden ones and
/// `help` are left out.
pub fn leaves(cli: &Command) -> Vec<(String, &Command)> {
    fn walk<'a>(cmd: &'a Command, words: &str, out: &mut Vec<(String, &'a Command)>) {
        for sub in cmd.get_subcommands() {
            if sub.is_hide_set() || sub.get_name() == "help" {
                continue;
            }
            let words = match words.is_empty() {
                true => sub.get_name().to_owned(),
                false => format!("{words} {}", sub.get_name()),
            };
            // `mcp` is a command of its own and the group of `mcp config`.
            if sub.has_subcommands() && sub.is_args_conflicts_with_subcommands_set() {
                out.push((words.clone(), sub));
            }
            match sub.has_subcommands() {
                true => walk(sub, &words, out),
                false => out.push((words, sub)),
            }
        }
    }
    let mut out = Vec::new();
    walk(cli, "", &mut out);
    out
}

/// The schema of the commands of `cli` that start with `words`, all of them without any.
/// `None` when no command does.
pub fn build(cli: &Command, words: &[String]) -> Option<Schema> {
    let want = words.join(" ");
    let commands: Vec<CommandSchema> = leaves(cli)
        .into_iter()
        .filter(|(name, _)| {
            want.is_empty() || *name == want || name.starts_with(&format!("{want} "))
        })
        .map(|(name, cmd)| {
            let contract = CONTRACTS.iter().find(|c| c.command == name);
            CommandSchema {
                about: (cmd.get_about())
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                args: (cmd.get_arguments())
                    .filter(|a| {
                        !a.is_hide_set() && !matches!(a.get_id().as_str(), "help" | "version")
                    })
                    .map(arg)
                    .collect(),
                effects: contract.map(|c| c.effects.to_vec()).unwrap_or_default(),
                envelope: contract.is_some_and(|c| c.data.is_some()),
                data: contract.and_then(|c| c.data).map(|f| f()),
                command: name,
            }
        })
        .collect();
    (!commands.is_empty()).then(|| Schema {
        contract: CONTRACT,
        ssoxy: env!("CARGO_PKG_VERSION").to_owned(),
        commands,
    })
}

/// The schema as a person reads it: a line per command, then its arguments.
pub fn text(schema: &Schema) -> String {
    let mut out = String::new();
    for c in &schema.commands {
        out += &format!("ssoxy {}: {}\n", c.command, c.about);
        for a in &c.args {
            let kind = match (a.positional, a.switch) {
                (true, _) => "argument",
                (_, true) => "switch",
                _ => "option",
            };
            let more = [
                a.required.then_some("required"),
                a.repeatable.then_some("repeatable"),
            ];
            let more: Vec<&str> = more.into_iter().flatten().collect();
            let more = match more.is_empty() {
                true => String::new(),
                false => format!(" ({})", more.join(", ")),
            };
            out += &format!("  {} {kind}{more}\n", a.name);
        }
        let effects: Vec<String> = (c.effects.iter())
            .filter_map(|e| serde_json::to_value(e).ok()?.as_str().map(str::to_owned))
            .collect();
        if !effects.is_empty() {
            out += &format!("  effects: {}\n", effects.join(", "));
        }
        let shape = match c.envelope {
            true => "{ok, data, warnings} with --json; see its JSON Schema in the data",
            false => "no envelope: its own output",
        };
        out += &format!("  output: {shape}\n\n");
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn cli() -> Command {
        let mut cli = crate::Cli::command();
        cli.build();
        cli
    }

    /// A command without an entry in [`CONTRACTS`] would be missing what it changes and what it
    /// answers: the test fails for it, and for an entry whose command is gone.
    #[test]
    fn every_command_is_in_the_schema() {
        let cli = cli();
        let names: Vec<String> = leaves(&cli).into_iter().map(|(n, _)| n).collect();
        for name in &names {
            assert!(
                CONTRACTS.iter().any(|c| c.command == name),
                "`ssoxy {name}` has no entry in schema.rs CONTRACTS: say what it changes and what it \
                 answers"
            );
        }
        for c in CONTRACTS {
            assert!(
                names.iter().any(|n| n == c.command),
                "CONTRACTS names `{}`, which is no command",
                c.command
            );
        }
        let all = build(&cli, &[]).unwrap();
        assert_eq!(all.commands.len(), names.len());
        assert!(
            all.commands.iter().all(|c| !c.about.is_empty()),
            "every command says what it does"
        );
    }

    /// Every command that prints an envelope takes `--json`, and none that doesn't.
    #[test]
    fn json_is_a_flag_of_exactly_the_commands_with_an_envelope() {
        let all = build(&cli(), &[]).unwrap();
        for c in &all.commands {
            // `request`'s `--json` is curl's, a body to send: it takes a value.
            let has = c.args.iter().any(|a| a.name == "--json" && a.switch);
            assert_eq!(
                has, c.envelope,
                "`ssoxy {}`: --json and its envelope",
                c.command
            );
        }
    }

    /// What each command prints with `--json` is written down in `tests/golden/`, by the tests of
    /// the crates that print it: one file per command, whose `data` has what the command's schema
    /// requires, and nothing it doesn't describe.
    #[test]
    fn every_envelope_has_a_golden_that_fits_its_schema() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
        // `schema` itself, for one small command, with a fixed version.
        let mut one = build(&cli(), &["shim".into(), "list".into()]).unwrap();
        one.ssoxy = "0.0.0".into();
        let data = serde_json::to_value(&one).unwrap();
        let json = ssoxy_core::output::Json { json: true };
        let out = ssoxy_core::output::render(json, true, &data, &[], "");
        ssoxy_core::testkit::golden("schema", &out);
        for c in CONTRACTS.iter().filter(|c| c.data.is_some()) {
            let name = c.command.replace(' ', "_");
            let file = dir.join(format!("{name}.json"));
            let text = std::fs::read_to_string(&file).unwrap_or_else(|_| {
                panic!(
                    "`ssoxy {}` prints an envelope but has no golden file {}: a test of the crate that \
                     prints it writes one (SSOXY_WRITE_GOLDEN=1)",
                    c.command,
                    file.display()
                )
            });
            let got: Value = serde_json::from_str(&text).unwrap();
            let keys: Vec<&str> = got
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, ["ok", "data", "warnings"], "`ssoxy {}`", c.command);
            let schema = (c.data.unwrap())();
            let known = schema["properties"].as_object().unwrap();
            let data = got["data"].as_object().unwrap();
            for key in data.keys() {
                assert!(
                    known.contains_key(key),
                    "`ssoxy {}`: `data.{key}` is not in its schema",
                    c.command
                );
            }
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                assert!(
                    data.contains_key(key),
                    "`ssoxy {}`: its golden lacks `data.{key}`",
                    c.command
                );
            }
        }
    }

    #[test]
    fn words_pick_the_commands_under_them() {
        let cli = cli();
        let web = build(&cli, &["web".into()]).unwrap();
        assert!(web.commands.len() > 5);
        assert!(web.commands.iter().all(|c| c.command.starts_with("web ")));
        let one = build(&cli, &["web".into(), "search".into()]).unwrap();
        assert_eq!(one.commands.len(), 1);
        let search = &one.commands[0];
        assert!(
            search
                .args
                .iter()
                .any(|a| a.name == "--engine" && !a.required)
        );
        assert!(search.args.iter().any(|a| a.positional && a.required));
        assert!(search.data.as_ref().unwrap()["properties"]["results"].is_object());
        assert!(build(&cli, &["nope".into()]).is_none());
    }
}
