//! `ssoxy`: run a command, or serve a remote MCP server, with the session you are signed in to in
//! your browser; and `ssoxy web`, web tools for agents. `--method` picks how the session is read;
//! each method is a library crate with its cookie source, and core does the rest.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_capture::{CaptureOptions, CaptureSource, capture::check_capture_url};
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::bail_usage;
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{Browser, BrowserKind, ProbeArgs, RunArgs};
use ssoxy_core::cookie::CookieSource;
use ssoxy_core::output::{self, Json, usage};
use ssoxy_core::run::runtime;
use ssoxy_core::settings::Method;
use ssoxy_extension::{ExtensionSource, HostArgs, HostBrowser, InstallArgs, install, uninstall};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

mod schema;

#[derive(Parser, Debug)]
#[command(name = "ssoxy", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run a command with a loopback proxy that attaches your browser session for TARGET.
    Run(RunCmd),
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpCmd),
    /// Serve the remote MCP server at URL over HTTP on 127.0.0.1, for MCP hosts that connect to a
    /// URL. Hosts sign in through ssoxy's own page, with your browser session for its site.
    Serve(ServeCmd),
    /// Print the names (never values) of the cookies ssoxy would send to TARGET.
    Cookies(CookiesCmd),
    /// Web search, pages as Markdown, and product, stay, flight, cashback and points promotion
    /// search, all loaded by your own browser. `ssoxy web mcp` serves them to an MCP host.
    #[command(subcommand)]
    Web(ssoxy_webtools::cli::Command),
    /// Register the native messaging host a browser starts for the extension method, and add the
    /// ssoxy extension to that browser: from its store once the extension is listed there, else
    /// written for you to load unpacked. Run once per browser, and again after an upgrade.
    Install(InstallArgs),
    /// Remove a browser's native messaging host registration and the entry that adds the extension
    /// from its store, and the extension's unpacked files once no browser is registered.
    Uninstall(HostArgs),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
    /// Print what each command takes, changes and answers: its flags, what it does to your
    /// machine and accounts, and the JSON Schema of the `data` it prints with `--json`. Generated
    /// from the commands themselves, so it is never out of date. Name a command to see one.
    Schema(SchemaCmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

#[derive(Args, Debug)]
struct SchemaCmd {
    /// A command's words, such as `web search`, or a group's, such as `web`. Without them, every
    /// command.
    #[arg(value_name = "COMMAND")]
    words: Vec<String>,
    #[command(flatten)]
    json: Json,
}

impl Cli {
    /// Whether the command prints `--json`'s envelope, so that a failure does too.
    fn json(&self) -> Json {
        match &self.command {
            Command::Cookies(c) => c.json,
            Command::Web(w) => w.json(),
            Command::Install(a) => a.host.json,
            Command::Uninstall(a) => a.json,
            Command::Shim(
                ssoxy_core::shim::Cmd::List { json } | ssoxy_core::shim::Cmd::Sync { json },
            ) => *json,
            Command::Schema(s) => s.json,
            _ => Json::default(),
        }
    }
}

/// How ssoxy reads your session, for every subcommand that reads it.
#[derive(Args, Debug)]
struct Source {
    /// How ssoxy reads your session: `cookies` reads the browser's cookie store, `extension` asks
    /// the ssoxy extension in your running browser (see `ssoxy install --help`), and `capture`
    /// copies it on screen through the browser's DevTools (experimental, `run` and `mcp` only; see
    /// docs/adr/0007-visible-cookie-capture.md). Default: `extension`.
    #[arg(long, value_enum)]
    method: Option<Method>,
    /// The browser to read (`cookies`), ask through its ssoxy extension (`extension`), or drive
    /// (`capture`). The `extension` method needs it only when the extension is connected in more
    /// than one browser.
    #[arg(long, value_enum)]
    browser: Option<Browser>,
    /// `cookies`: the profile to read, by directory name ("Default", "Profile 2"), profile name or
    /// full path. Without it, ssoxy reads every profile and needs exactly one with cookies for the
    /// target, except when Firefox's profiles.ini names the profile of exactly one installation (a
    /// removed one counts): then it reads that profile.
    #[arg(long)]
    profile: Option<String>,
}

/// How the `capture` method drives the browser to copy the session.
#[derive(Args, Debug)]
#[group(multiple = false)]
struct Capture {
    /// Use your running browser: open a new window in it for the capture, closed again afterwards.
    #[arg(long)]
    attach: bool,
    /// Start the browser for the capture instead. Pass --user-data-dir for a throwaway profile; your
    /// normal profile only works this way when the browser is not already running.
    #[arg(long)]
    launch: bool,
}

/// The `capture` method's other flags.
#[derive(Args, Debug)]
struct CaptureMore {
    /// The browser's profile directory. With --launch, a throwaway one to start the browser on;
    /// with --attach, the one the running browser was started with, if it was not the default.
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
    /// The page whose request is copied (default: the target; for `mcp`, the server's origin). Its
    /// cookies are the ones replayed, so pick a page under the path your session cookie is scoped
    /// to. Must be on the target's origin.
    #[arg(long)]
    capture_url: Option<Url>,
    /// Seconds to wait for each step of the capture (default: 30).
    #[arg(long)]
    timeout: Option<u64>,
}

/// The flags of `run` and `mcp` that pick and drive the method.
#[derive(Args, Debug)]
struct MethodArgs {
    #[command(flatten)]
    source: Source,
    #[command(flatten, next_help_heading = "The capture method")]
    capture: Capture,
    #[command(flatten, next_help_heading = "The capture method")]
    more: CaptureMore,
}

#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    method: MethodArgs,
}

#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    #[command(flatten)]
    method: MethodArgs,
}

#[derive(Args, Debug)]
struct ServeCmd {
    #[command(flatten)]
    serve: ssoxy_core::serve::ServeArgs,
    #[command(flatten)]
    source: Source,
}

#[derive(Args, Debug)]
struct CookiesCmd {
    /// Target origin, e.g. https://app.example.org
    target: Url,
    #[command(flatten)]
    source: Source,
    #[command(flatten)]
    json: Json,
}

fn main() -> std::process::ExitCode {
    // The browser starts a native messaging host as `<path> chrome-extension://<id>/ [...]`.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        ssoxy_extension::host::main();
    }
    ssoxy_core::bridge::serve_if_child();
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(e) => return usage_error(&e, &args),
    };
    let json = cli.json();
    ssoxy_core::run::exit_as(
        dispatch(cli),
        json,
        ssoxy_webtools::failure::Failure::report,
    )
}

/// What a command line clap rejects ends as: help and version print as clap does, and any other
/// is a usage error, `invalid_input` with exit code 2, which under `--json` is also the envelope on
/// stdout (ADR 0038), as every other error is. Clap's own text stays on stderr.
fn usage_error(e: &clap::Error, args: &[std::ffi::OsString]) -> std::process::ExitCode {
    let _ = e.print();
    if !e.use_stderr() {
        return std::process::ExitCode::SUCCESS;
    }
    // After `--` the arguments are a command's own, which may have a `--json` of its own.
    let own = args.iter().take_while(|a| *a != "--");
    // `--json=true` too: clap rejects the value, but the caller asked for the envelope.
    let json = |a: &std::ffi::OsString| {
        a.to_str()
            .is_some_and(|a| a == "--json" || a.starts_with("--json="))
    };
    if own.clone().any(json) {
        let text = e.render().to_string();
        let message = text.trim_start_matches("error: ");
        // Its first paragraph: what is wrong. The usage that follows is for stderr.
        let message = message.split("\n\n").next().unwrap_or(message).trim();
        let error = serde_json::json!({ "code": "invalid_input", "message": message });
        output::emit_error(Json { json: true }, &error, &[]);
    }
    std::process::ExitCode::from(ssoxy_core::code::EXIT_USAGE)
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Run(RunCmd { run, method }) => {
            let source = method_source(&run, method)?;
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Mcp(McpCmd { mcp, mut method }) => {
            // The endpoint is no page to open, like for the login page: its site's home page is.
            if method.source.method() == Method::Capture {
                let origin = Url::parse(&mcp.url.origin().ascii_serialization())?;
                method.more.capture_url.get_or_insert(origin);
            }
            dispatch(Cli {
                command: Command::Run(RunCmd {
                    run: mcp.into_run()?,
                    method,
                }),
            })
        }
        Command::Serve(cmd) => {
            let source = source(&cmd.source, &cmd.serve.url, "serve")?;
            runtime()?.block_on(ssoxy_core::serve::serve(cmd.serve, source))
        }
        Command::Cookies(cmd) => {
            fits(&cmd.source, &[])?;
            match cmd.source.method() {
                Method::Cookies => {
                    let src = source_args(&cmd.source, &cmd.target)?;
                    ssoxy_cookies::load_for(&cmd.target, &src)?.print_names(&cmd.target, cmd.json);
                }
                Method::Extension => {
                    ssoxy_extension::use_browser(extension_browser(cmd.source.browser)?);
                    ssoxy_extension::load_for(&cmd.target)?.print_names(&cmd.target, cmd.json);
                }
                Method::Capture => bail_usage!("{}", only_run_and_mcp("cookies")),
            }
            Ok(0)
        }
        Command::Web(cmd) => ssoxy_webtools::cli::run(cmd),
        Command::Install(args) => install(args),
        Command::Uninstall(args) => uninstall(args),
        Command::Shim(cmd) => ssoxy_core::shim::command(cmd, env!("CARGO_BIN_NAME"), Cli::command),
        Command::Schema(cmd) => {
            let mut cli = Cli::command();
            cli.build();
            let Some(schema) = schema::build(&cli, &cmd.words) else {
                bail_usage!(
                    "no command `{}`: `ssoxy schema` lists them all",
                    cmd.words.join(" ")
                );
            };
            let data = serde_json::to_value(&schema)?;
            output::emit(cmd.json, true, &data, &[], &schema::text(&schema));
            Ok(0)
        }
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

/// The source `run` reads the session with, the capture method's included.
fn method_source(run: &RunArgs, m: MethodArgs) -> Result<Arc<dyn CookieSource>> {
    fits(
        &m.source,
        &[
            ("attach", m.capture.attach),
            ("launch", m.capture.launch),
            ("user-data-dir", m.more.user_data_dir.is_some()),
            ("capture-url", m.more.capture_url.is_some()),
            ("timeout", m.more.timeout.is_some()),
        ],
    )?;
    if m.source.method() != Method::Capture {
        return source(&m.source, &run.target, "run");
    }
    // Before the checks below, so their failure is shown too.
    ssoxy_core::notify::init(run.notify);
    let browser = match m.source.browser {
        Some(Browser::Chromium(kind)) => kind,
        Some(Browser::Firefox) => bail_usage!(
            "the capture method drives a Chromium-based browser's DevTools: pass --browser with \
             one of {}",
            kinds()
        ),
        None => bail_usage!(
            "the capture method copies the session from one browser: pass --browser with one of \
             {}, or set \"browser\" in the config file",
            kinds()
        ),
    };
    if !m.capture.attach && !m.capture.launch {
        bail_usage!(
            "the capture method needs --attach, to use your running browser, or --launch, to start \
             it"
        );
    }
    let capture_url = m.more.capture_url.unwrap_or_else(|| run.target.clone());
    check_capture_url(&run.target, &capture_url)?;
    Ok(Arc::new(CaptureSource::new(
        CaptureOptions {
            browser,
            capture_url,
            timeout: m.more.timeout.unwrap_or(30),
            launch: m.capture.launch,
            user_data_dir: m.more.user_data_dir,
        },
        run.state_dir.clone(),
    )))
}

/// The source of the `cookies` or `extension` method for `target`; `sub` refuses `capture`.
fn source(s: &Source, target: &Url, sub: &str) -> Result<Arc<dyn CookieSource>> {
    fits(s, &[])?;
    Ok(match s.method() {
        Method::Cookies => Arc::new(RookieSource::new(source_args(s, target)?)),
        Method::Extension => {
            ssoxy_extension::use_browser(extension_browser(s.browser)?);
            Arc::new(ExtensionSource)
        }
        Method::Capture => bail_usage!("{}", only_run_and_mcp(sub)),
    })
}

impl Source {
    /// The method `--method` names, else the default.
    fn method(&self) -> Method {
        self.method.unwrap_or_default()
    }
}

/// Refuses a flag the method doesn't take, rather than ignore it: of `s`, and of `more`, each
/// flag's name and whether it was given.
fn fits(s: &Source, more: &[(&str, bool)]) -> Result<()> {
    let given = [
        ("browser", s.browser.is_some()),
        ("profile", s.profile.is_some()),
    ];
    let m = s.method();
    match given
        .iter()
        .chain(more)
        .find(|(flag, set)| *set && !m.takes(flag))
    {
        Some((flag, _)) => {
            use clap::ValueEnum;
            let takes: Vec<&str> = Method::value_variants()
                .iter()
                .filter(|v| v.takes(flag))
                .map(|v| v.id())
                .collect();
            // Runs written when `cookies` was the default on macOS and Linux.
            let hint = match s.method {
                None if Method::Cookies.takes(flag) => {
                    ". The default method is now extension (ADR 0027): `--method cookies \
                     --browser <name>` reads the browser's cookie store as before"
                }
                _ => "",
            };
            bail_usage!(
                "--{flag} is for --method {}, not {}{hint}",
                takes.join(" or "),
                m.id()
            )
        }
        None => Ok(()),
    }
}

/// The `cookies` method's settings: it reads one browser, which `--browser` names.
fn source_args(s: &Source, target: &Url) -> Result<SourceArgs> {
    let browser = s.browser.ok_or_else(|| {
        usage(
            "the cookies method reads one browser's cookie store: pass --browser, or set \
             \"browser\" in the config file",
        )
    })?;
    Ok(SourceArgs {
        target: target.clone(),
        browser,
        profile: s.profile.clone(),
    })
}

/// The browser whose extension the `extension` method asks: one it runs in, if any is given.
fn extension_browser(browser: Option<Browser>) -> Result<Option<HostBrowser>> {
    let Some(b) = browser else { return Ok(None) };
    match b {
        Browser::Chromium(kind) => HostBrowser::of(kind).map(Some),
        Browser::Firefox => None,
    }
    .ok_or_else(|| {
        use clap::ValueEnum;
        let names: Vec<_> = HostBrowser::value_variants()
            .iter()
            .filter_map(|b| Some(b.to_possible_value()?.get_name().to_owned()))
            .collect();
        usage(format!(
            "the ssoxy extension doesn't run in {0}: pass --browser with one of {1}, or \
             `--method cookies --browser {2}` to read {0}'s cookie store",
            b.name(),
            names.join(", "),
            b.id()
        ))
    })
}

fn only_run_and_mcp(sub: &str) -> String {
    format!("`ssoxy {sub}` takes the cookies or extension method; capture works with run and mcp")
}

/// The browsers the capture method drives, for messages.
fn kinds() -> String {
    use clap::ValueEnum;
    let names = BrowserKind::value_variants()
        .iter()
        .filter_map(|b| b.to_possible_value())
        .map(|v| v.get_name().to_owned());
    names.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    /// The site's CLI reference is every command's `--help`. `SSOXY_WRITE_CLI_REFERENCE=1` writes it.
    #[test]
    fn the_cli_reference_is_up_to_date() {
        fn section(cmd: &mut clap::Command, depth: usize, out: &mut String) {
            let name = cmd.get_bin_name().unwrap_or(cmd.get_name()).to_owned();
            let help = cmd.render_long_help().to_string();
            let heading = "#".repeat(depth);
            out.push_str(&format!(
                "\n{heading} `{name}`\n\n```text\n{}\n```\n",
                help.trim_end()
            ));
            for sub in cmd.get_subcommands_mut() {
                if !sub.is_hide_set() && sub.get_name() != "help" {
                    section(sub, (depth + 1).min(3), out);
                }
            }
        }
        // Fixed width and no env values, so the page doesn't depend on the terminal or the shell.
        fn no_env(cmd: clap::Command) -> clap::Command {
            cmd.mut_args(|a| a.hide_env_values(true))
                .mut_subcommands(no_env)
        }
        let mut cli = no_env(Cli::command().term_width(100).max_term_width(100));
        cli.build();
        let mut page = String::from(
            "---\ntitle: CLI reference\ndescription: Every ssoxy command and flag, from its --help.\n\
             sidebar:\n  order: 1\n---\n\n\
             {/* Generated from the CLI by `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy \
             cli_reference`: edit the doc comments in the code, not this page. */}\n\n\
             Each command's `--help`, as `ssoxy <command> --help` prints it. `-h` prints a \
             shorter summary.\n",
        );
        section(&mut cli, 1, &mut page);
        // The page has its own title: the binary's section starts the page body.
        let page = page.replacen("\n# `ssoxy`\n", "\n", 1);
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/src/content/docs/reference/cli.mdx");
        if std::env::var_os("SSOXY_WRITE_CLI_REFERENCE").is_some() {
            std::fs::write(&file, &page).unwrap();
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed.replace("\r\n", "\n") == page,
            "site/src/content/docs/reference/cli.mdx is out of date: run \
             `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy cli_reference`"
        );
    }

    /// Every flag of `run` and `mcp` is a key a site can hold, and none has a short form.
    #[test]
    fn a_site_can_hold_every_flag() {
        ssoxy_core::settings::check_cli(&Cli::command());
    }

    /// `ssoxy run https://a.test --env T={token} <rest>`
    fn run_with(rest: &[&str]) -> Result<Cli, clap::Error> {
        let head = ["ssoxy", "run", "https://a.test", "--env", "T={token}"];
        Cli::try_parse_from(head.iter().chain(rest))
    }

    fn run_cmd(rest: &[&str]) -> RunCmd {
        match run_with(rest).unwrap().command {
            Command::Run(cmd) => cmd,
            other => panic!("not run: {other:?}"),
        }
    }

    #[test]
    fn the_method_defaults_to_the_extension_and_checks_its_flags() {
        let default = run_cmd(&["--", "x"]).method.source.method();
        assert_eq!(default, Method::Extension);
        let check = |rest: &[&str]| {
            let cmd = run_cmd(rest);
            method_source(&cmd.run, cmd.method).map(|_| ())
        };
        // `cookies` needs the browser to read; `extension` takes one it runs in.
        let e = check(&["--method", "cookies", "--", "x"]).unwrap_err();
        assert!(e.to_string().contains("pass --browser"), "{e:#}");
        assert!(check(&["--method", "cookies", "--browser", "chrome", "--", "x"]).is_ok());
        assert!(check(&["--method", "extension", "--", "x"]).is_ok());
        assert!(check(&["--method", "extension", "--browser", "brave", "--", "x"]).is_ok());
        for other in ["firefox", "vivaldi"] {
            let e = check(&["--method", "extension", "--browser", other, "--", "x"]).unwrap_err();
            assert!(
                e.to_string().contains(
                    "pass --browser with one of chrome, edge, brave, chromium, or `--method cookies"
                ),
                "{e:#}"
            );
        }
        ssoxy_extension::use_browser(None);
        // `capture` needs a Chromium-based browser and one way to reach it.
        let capture = ["--method", "capture", "--browser", "chrome"];
        let e = check(&[&capture[..], &["--", "x"]].concat()).unwrap_err();
        assert!(e.to_string().contains("--attach"), "{e:#}");
        assert!(check(&[&capture[..], &["--attach", "--", "x"]].concat()).is_ok());
        let firefox = ["--method", "capture", "--browser", "firefox", "--launch"];
        let e = check(&[&firefox[..], &["--", "x"]].concat()).unwrap_err();
        assert!(e.to_string().contains("Chromium-based"), "{e:#}");
        assert!(run_with(&["--attach", "--launch", "--", "x"]).is_err());
        // A flag of another method is an error, not ignored.
        for (method, flag) in [
            (
                &["--method", "extension", "--profile", "P"][..],
                "--profile",
            ),
            (
                &["--method", "cookies", "--browser", "chrome", "--attach"],
                "--attach",
            ),
            (
                &[
                    "--method",
                    "cookies",
                    "--browser",
                    "chrome",
                    "--timeout",
                    "5",
                ],
                "--timeout",
            ),
            (
                &[&capture[..], &["--attach", "--profile", "P"]].concat(),
                "--profile",
            ),
        ] {
            let e = check(&[method, &["--", "x"]].concat()).unwrap_err();
            assert!(
                e.to_string()
                    .starts_with(&format!("{flag} is for --method ")),
                "{e:#}"
            );
            assert!(!e.to_string().contains("default"), "{e:#}");
        }
        // Without --method, the refusal says the default changed and how to keep the cookies.
        let e = check(&["--profile", "P", "--", "x"]).unwrap_err();
        assert!(
            e.to_string().contains(
                "not extension. The default method is now extension (ADR 0027): `--method \
                 cookies --browser <name>`"
            ),
            "{e:#}"
        );
        // A browser the extension doesn't run in says how to read its cookie store instead.
        let e = check(&["--browser", "firefox", "--", "x"]).unwrap_err();
        assert!(
            e.to_string()
                .ends_with("`--method cookies --browser firefox` to read Firefox's cookie store"),
            "{e:#}"
        );
        // A capture-only flag gets no cookies advice: cookies doesn't take it either.
        let e = check(&["--attach", "--", "x"]).unwrap_err().to_string();
        assert!(
            e == "--attach is for --method capture, not extension",
            "{e}"
        );
        // `serve` and `cookies` don't take `capture`.
        let serve =
            Cli::try_parse_from(["ssoxy", "cookies", "https://a.test", "--method", "capture"]);
        let Command::Cookies(cmd) = serve.unwrap().command else {
            panic!("not cookies")
        };
        assert!(source(&cmd.source, &cmd.target, "cookies").is_err());
    }

    #[test]
    fn keeps_nested_double_dash_for_the_child() {
        // A `--` inside the command, as in `mise x pkg -- cmd`, must reach the child untouched.
        let cli = Cli::try_parse_from([
            "ssoxy",
            "run",
            "https://app.example.org",
            "--env",
            "TOKEN={token}",
            "--env",
            "URL=https://app.example.org",
            "--",
            "mise",
            "x",
            "pipx:tool",
            "--",
            "tool",
            "--url",
            "https://app.example.org",
        ])
        .unwrap();
        let Command::Run(cmd) = cli.command else {
            panic!("not run")
        };
        assert_eq!(
            cmd.run.env,
            [
                ("TOKEN".into(), "{token}".into()),
                ("URL".into(), "https://app.example.org".into())
            ]
        );
        assert_eq!(
            cmd.run.command,
            [
                "mise",
                "x",
                "pipx:tool",
                "--",
                "tool",
                "--url",
                "https://app.example.org"
            ]
        );
    }

    #[test]
    fn rejects_env_without_equals() {
        assert!(run_with(&["--env", "K=v", "--", "x"]).is_ok());
        assert!(run_with(&["--env", "NOPE", "--", "x"]).is_err());
        assert!(run_with(&["--env", "=v", "--", "x"]).is_err());
    }
}
