//! `ssoxy`: run a command, or serve a remote MCP server, with the session you are signed in to in
//! your browser; and `ssoxy web`, web tools for agents. `--method` picks how the session is read;
//! each method is a library crate with its cookie source, and core does the rest.
use anyhow::{Context, Result};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use ssoxy_capture::{CaptureOptions, CaptureSource, capture::check_capture_url};
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::bail_usage;
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{Browser, BrowserKind, RunArgs};
use ssoxy_core::cookie::CookieSource;
use ssoxy_core::limits::Limits;
use ssoxy_core::output::{self, Json, usage};
use ssoxy_core::run::runtime;
use ssoxy_core::settings::Method;
use ssoxy_extension::{
    ExtensionSource, HostBrowser, SetupArgs, UninstallArgs, WebUse, setup, uninstall,
};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

#[cfg(test)]
mod plugin_tree;
mod record;
mod schema;
#[cfg(test)]
mod skill_commands;

#[derive(Parser, Debug)]
#[command(name = "ssoxy", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run a command with a loopback proxy that attaches your browser session for SITE.
    Run(RunCmd),
    /// ssoxy's MCP server on stdio, for any MCP host: web search, pages, the API tools, and tools
    /// that say what ssoxy may do and ask you for more. With SITE, serve the remote MCP server
    /// there instead, with your browser session for its site attached to every request, over HTTP
    /// with --port.
    Mcp(McpCmd),
    /// Print the names (never values) of the cookies ssoxy would send to SITE, and warn when none
    /// looks like a login.
    Cookies(CookiesCmd),
    /// Make one HTTP request to a site with your browser session, as curl would, and print the
    /// answer. Exits 22 when the server answers 400 or more, and 1 when your session expired and
    /// you have to sign in, or `limits` refused the request.
    Request(RequestCmd),
    /// Web search, pages as Markdown, and product, stay, flight, cashback and points promotion
    /// search, all loaded by your own browser. `ssoxy mcp` serves them to an MCP host.
    #[command(subcommand)]
    Web(ssoxy_webtools::cli::Command),
    /// The sites that may use your session, in `allow` in the config file: `run`, `mcp`, `request`,
    /// `cookies` and `web` read your session only for a host that is in it, with every method.
    #[command(subcommand)]
    Allow(ssoxy_core::allow::Cmd),
    /// Check that ssoxy works, and say in plain words what is missing: which browsers have its
    /// native messaging host, whether the extension is connected in each, and which of your
    /// sites it may read. With --browser, also register the host for that browser and add the
    /// extension to it from its store, or with `--unpacked` write it for you to load unpacked. Run it
    /// once per browser, and again after an upgrade.
    Setup(SetupCmd),
    /// Remove a browser's native messaging host registration and the entry that adds the extension
    /// from its store, and the extension's unpacked files once no browser is registered.
    Uninstall(UninstallCmd),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
    /// What the agent plugin's hooks run, for Claude Code, GitHub Copilot, VS Code, opencode and Hermes Agent
    /// (see /guides/agent-plugin/ on the docs site). A hook speaks its host's own JSON and exit
    /// codes, not `--json`'s: it exits 0 whatever happens, even for arguments it can't read, and fails
    /// open.
    #[command(subcommand)]
    Hook(ssoxy_webtools::hook::Cmd),
    /// Print what each command takes, changes and answers: its flags, what it does to your
    /// machine and accounts, and the JSON Schema of the `data` it prints with `--json`. Generated
    /// from the commands themselves, so it is never out of date. Name a command to see one.
    Schema(SchemaCmd),
    /// Open the terminal dashboard, which `ssoxy` with no command opens in a terminal: what is in
    /// use now, the sites and the allow list, the log and the health checks.
    ///
    /// It has keys to allow a host and to set a site's method and browser, as `ssoxy allow` and
    /// the config file do. For a person only: without a terminal on stdin and stdout it is a usage
    /// error (exit 2), and a script or an agent runs `ssoxy` with no command to get the help.
    Tui,
    /// Show what ssoxy did for you, from its local log: the commands it ran, the pages and tools
    /// agents used, and the actions it took, with the site, how each ended and how long it took.
    /// It holds no cookie, no query string and no page content. Newest last.
    Log(ssoxy_core::log::view::Args),
    /// The text of the PDF on standard input: the child ssoxy reads a PDF in.
    #[command(name = ssoxy_webtools::pdf::COMMAND, hide = true)]
    PdfText,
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
            Command::Setup(a) => a.setup.json,
            Command::Uninstall(a) => a.uninstall.json,
            Command::Mcp(McpCmd {
                sub: Some(McpSub::Config(a)),
                ..
            }) => a.json,
            Command::Shim(
                ssoxy_core::shim::Cmd::List { json } | ssoxy_core::shim::Cmd::Sync { json, .. },
            ) => *json,
            Command::Allow(ssoxy_core::allow::Cmd::List { json }) => *json,
            Command::Schema(s) => s.json,
            Command::Log(a) => a.json(),
            _ => Json::default(),
        }
    }
}

/// How ssoxy reads your session, for every subcommand that reads it.
#[derive(Args, Debug)]
struct Source {
    /// How ssoxy reads your session: `cookies` reads the browser's cookie store, `extension` asks
    /// the ssoxy extension in your running browser (see `ssoxy setup --help`), and `capture`
    /// copies it on screen through the browser's DevTools (experimental, for stdio only; see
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
    /// site, and stops if another profile could not be read (its database locked or denied, or its
    /// rows won't decrypt), since the session may be in that one. Firefox is the exception when its
    /// profiles.ini names the profile of exactly one installation (a removed one counts): then it
    /// reads that profile.
    #[arg(long)]
    profile: Option<String>,
    /// The name of a cookie that is your login, such as the one the site's own page sets when you
    /// sign in. ssoxy says so when none of the cookies it sends looks like a login, and this teaches
    /// it yours. Repeatable.
    #[arg(long, value_name = "NAME", value_parser = cookie_name)]
    login_cookie: Vec<String>,
}

/// A cookie's name for `--login-cookie`: what the browser stores, and no wildcard or space.
fn cookie_name(name: &str) -> Result<String, String> {
    match name.is_empty() || name.contains(|c: char| c.is_whitespace() || "*=;,".contains(c)) {
        true => {
            Err("a cookie's name, such as `session`, with no space, `*`, `=`, `;` or `,`".into())
        }
        false => Ok(name.to_owned()),
    }
}

/// `--method` for the commands that make no use of the screen (`capture` takes the keyboard and
/// mouse, so a command that runs in the background, or just prints, has no use for it): `cookies`
/// and `extension` only, so `--help` doesn't offer what the command would refuse.
fn method_no_screen(arg: clap::Arg) -> clap::Arg {
    use clap::builder::{PossibleValuesParser, TypedValueParser};
    let parser = PossibleValuesParser::new(["cookies", "extension"])
        .map(|name| Method::from_str(&name, false).expect("the name of a method"));
    helped(
        arg.value_parser(parser),
        "How ssoxy reads your session: `cookies` reads the browser's cookie store, `extension` \
         asks the ssoxy extension in your running browser (see `ssoxy setup --help`). Default: \
         `extension`",
    )
}

/// `--browser` for the same commands, which don't drive one.
fn browser_no_screen(arg: clap::Arg) -> clap::Arg {
    helped(
        arg,
        "The browser to read (`cookies`), or ask through its ssoxy extension (`extension`). The \
         `extension` method needs it only when the extension is connected in more than one browser",
    )
}

/// `arg` with `text` as its help, as clap's derive gives a doc comment of one paragraph: `-h` has
/// it without the final period, `--help` with it, so every flag in `--help` reads alike.
fn helped(arg: clap::Arg, text: &'static str) -> clap::Arg {
    arg.help(text).long_help(format!("{text}."))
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
    /// The page whose request is copied (default: the site; for `mcp`, the server's origin). Its
    /// cookies are the ones replayed, so pick a page under the path your session cookie is scoped
    /// to. Must be on the site's origin.
    #[arg(long)]
    capture_url: Option<Url>,
    /// Seconds to wait for each step of the capture (default: 30).
    #[arg(long)]
    capture_timeout: Option<u64>,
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
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    /// Serve over HTTP at http://127.0.0.1:PORT/mcp instead of on stdio, for MCP hosts that
    /// connect to a URL. Hosts sign in through ssoxy's own page, with your browser session for the
    /// site. The port is fixed, so a host's configuration can hold it; 0 picks a free one. Not for
    /// the `capture` method, which takes the screen.
    #[arg(long, requires = "url")]
    port: Option<u16>,
    /// Without SITE: the browser ssoxy starts, without a window, to load the pages of the web
    /// tools, as `ssoxy web --render` does.
    #[arg(long, value_enum, conflicts_with = "url")]
    render: Option<BrowserKind>,
    #[command(flatten)]
    method: MethodArgs,
    #[command(subcommand)]
    sub: Option<McpSub>,
}

#[derive(Subcommand, Debug)]
enum McpSub {
    /// Print the entry that adds a site to an MCP host's config file, ready to paste: Claude Code,
    /// VS Code, Cursor or Claude Desktop starts `ssoxy run SITE` for a stdio MCP server, or
    /// `ssoxy mcp SITE` for a remote one.
    Config(ssoxy_core::mcp_config::ConfigArgs),
}

#[derive(Args, Debug)]
#[command(
    mut_arg("method", method_no_screen),
    mut_arg("browser", browser_no_screen)
)]
struct CookiesCmd {
    /// The site: a name in the config, or its URL, e.g. https://app.example.org
    #[arg(value_name = "SITE")]
    site: Url,
    #[command(flatten)]
    source: Source,
    #[command(flatten)]
    json: Json,
}

#[derive(Args, Debug)]
#[command(
    mut_arg("method", method_no_screen),
    mut_arg("browser", browser_no_screen)
)]
struct RequestCmd {
    #[command(flatten)]
    request: ssoxy_core::request::RequestArgs,
    #[command(flatten)]
    source: Source,
}

#[derive(Args, Debug)]
struct SetupCmd {
    #[command(flatten)]
    setup: SetupArgs,
}

#[derive(Args, Debug)]
struct UninstallCmd {
    #[command(flatten)]
    uninstall: UninstallArgs,
}

fn main() -> std::process::ExitCode {
    // `args_os`: `args` panics on an argument that is no Unicode, which a release build turns into
    // an abort, before clap could refuse it.
    let first = std::env::args_os().nth(1);
    let first = first.as_deref().and_then(std::ffi::OsStr::to_str);
    // The browser starts a native messaging host as `<path> chrome-extension://<id>/ [...]`.
    if first.is_some_and(|a| a.starts_with("chrome-extension://")) {
        ssoxy_extension::host::main();
    }
    // The overlay card's process, which an ssoxy that has something to show starts (ADR 0057). Not a
    // command: it has no flags and no output, takes no cards from the command line, and runs only
    // when started that way, so a tool called `overlay` through a shim still gets its argument.
    if first == Some("overlay")
        && std::env::args_os().count() == 2
        && std::env::var_os(ssoxy_overlay::client::PROCESS_ENV).is_some()
    {
        return match ssoxy_overlay::serve::run() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                ssoxy_core::eprintln!("ssoxy overlay: {e}");
                std::process::ExitCode::from(70)
            }
        };
    }
    ssoxy_core::bridge::serve_if_child();
    ssoxy_core::request::serve_if_child();
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    // After the shim's name is resolved: `tool probe ...` is `ssoxy run tool -- ... probe ...`.
    ssoxy_core::probe_if_asked(&args);
    // The log's switch and retention, from the config file, before anything is written to it.
    ssoxy_core::log::start();
    // No command, at a terminal: the dashboard. In a pipe or a script, the help as ever.
    if args.len() == 1 && ssoxy_tui::interactive() {
        match ssoxy_tui::run(Cli::command) {
            // A terminal that can't be put in raw mode (Git Bash's): the help, as in a pipe.
            Ok(ssoxy_tui::Opened::NoTerminal(why)) => ssoxy_core::eprintln!("ssoxy: {why}"),
            result => {
                return ssoxy_core::run::exit_as(
                    result.map(|_| 0),
                    Json::default(),
                    ssoxy_webtools::failure::Failure::report,
                );
            }
        }
    }
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(e) => return usage_error(&e, &args),
    };
    let json = cli.json();
    let note = record::begin(&cli);
    let result = dispatch(cli);
    if let Some(note) = note {
        note.end(&result);
    }
    ssoxy_core::run::exit_as(result, json, ssoxy_webtools::failure::Failure::report)
}

/// What a command line clap rejects ends as: help and version print as clap does, and any other
/// is a usage error, `invalid_input` with exit code 2, which under `--json` is also the envelope on
/// stdout (ADR 0038), as every other error is. Clap's own text stays on stderr. `request` has no
/// such envelope: its `--json` is curl's, a body to send.
fn usage_error(e: &clap::Error, args: &[std::ffi::OsString]) -> std::process::ExitCode {
    let _ = e.print();
    // A hook never fails its host (ADR 0046): arguments it can't read, from a plugin made for
    // another ssoxy, pass the call.
    if !e.use_stderr() || args.get(1).is_some_and(|a| a == "hook") {
        return std::process::ExitCode::SUCCESS;
    }
    if output::json_asked(args) {
        let text = e.render().to_string();
        let message = text.trim_start_matches("error: ");
        // Its first paragraph: what is wrong. The usage that follows is for stderr.
        let message = message.split("\n\n").next().unwrap_or(message).trim();
        let error = serde_json::json!({ "code": "invalid_input", "message": message });
        output::emit_error(Json { json: true }, &error, &[]);
    }
    std::process::ExitCode::from(ssoxy_core::code::EXIT_USAGE)
}

/// A server the host started over stdio: `ssoxy mcp` without a port, which with no site also
/// reads the user's catalog folder. The relay of ADR 0084 stands in front of it. Its notify mode,
/// and whether it reads the catalog.
fn relayed(cli: &Cli) -> Option<(ssoxy_core::notify::Notify, bool)> {
    match &cli.command {
        Command::Mcp(McpCmd {
            sub: None,
            port: None,
            mcp,
            ..
        }) => Some((mcp.notify, mcp.url.is_none())),
        _ => None,
    }
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    if let Some((notify, catalog)) = relayed(&cli)
        && ssoxy_core::reload::wanted()
    {
        record::running();
        ssoxy_core::notify::init(notify);
        let files = ssoxy_core::reload::Files::new(catalog)?;
        return ssoxy_core::reload::supervise(files, |msg| {
            ssoxy_core::notify::desktop("did not reload", msg)
        });
    }
    match cli.command {
        Command::Run(RunCmd { mut run, method }) => {
            run.limits = allowed(&run.target, &run.seed_cookie)?;
            starts_unallowed(&run);
            let source = method_source(&run.target, run.notify, run.state_dir.clone(), method)?;
            record::running();
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Mcp(McpCmd {
            sub: Some(McpSub::Config(args)),
            ..
        }) => mcp_config(&args),
        Command::Mcp(McpCmd {
            mcp,
            method,
            render,
            ..
        }) if mcp.url.is_none() => {
            let cmd = own_tools(mcp, method, render)?;
            record::running();
            ssoxy_webtools::cli::run(cmd)
        }
        Command::Mcp(McpCmd {
            mcp,
            port: Some(port),
            method,
            ..
        }) => {
            // The page that guides the host's sign-in replaces the dialogs, and nothing here may
            // take the screen.
            let limits = allowed(mcp.site()?, &[])?;
            let source = method_source_no_screen(&method, mcp.site()?, "mcp --port")?;
            record::running();
            let serve = ssoxy_core::serve::ServeArgs {
                url: mcp.site()?.clone(),
                port,
                login_url: mcp.login_url,
                state_dir: mcp.state_dir,
                limits,
            };
            runtime()?.block_on(ssoxy_core::serve::serve(serve, source))
        }
        Command::Mcp(McpCmd {
            mcp, mut method, ..
        }) => {
            // The endpoint is no page to open, like for the login page: its site's home page is.
            if method.source.method() == Method::Capture {
                let origin = Url::parse(&mcp.site()?.origin().ascii_serialization())?;
                method.more.capture_url.get_or_insert(origin);
            }
            let mut run = mcp.into_run()?;
            run.limits = allowed(&run.target, &run.seed_cookie)?;
            starts_unallowed(&run);
            let source = method_source(&run.target, run.notify, run.state_dir.clone(), method)?;
            record::running();
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Cookies(cmd) => {
            // Prints cookie names and sends nothing: no limit to hold.
            let _ = allowed(&cmd.site, &[])?;
            let source = cmd.source;
            fits(&source, &[])?;
            match source.method() {
                Method::Cookies => {
                    let src = source_args(&source, &cmd.site)?;
                    ssoxy_cookies::load_for(&cmd.site, &src)?
                        .print_names(&cmd.site, cmd.json, true);
                }
                Method::Extension => {
                    ssoxy_extension::use_browser(extension_browser(source.browser)?);
                    ssoxy_extension::load_for(&cmd.site)?.print_names(&cmd.site, cmd.json, true);
                }
                Method::Capture => unreachable!("`cookies` has no `capture` to take"),
            }
            Ok(0)
        }
        Command::Request(RequestCmd { request, source }) => {
            let limits = allowed(&request.url, &request.seed_cookie)?;
            let source = self::source(&source, &request.url, "request")?;
            let mut run = request.into_run()?;
            run.limits = limits;
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Web(cmd) => ssoxy_webtools::cli::run(cmd),
        Command::Allow(cmd) => ssoxy_core::allow::command(cmd),
        Command::Hook(cmd) => ssoxy_webtools::hook::run(cmd),
        Command::Setup(SetupCmd { setup: args }) => {
            let (sites, wanted, web) = configured_sites();
            setup(args, &sites, wanted, web)
        }
        Command::Uninstall(UninstallCmd { uninstall: args }) => uninstall(args),
        Command::Tui => match ssoxy_tui::run(Cli::command)? {
            ssoxy_tui::Opened::Closed => Ok(0),
            ssoxy_tui::Opened::NoTerminal(why) => bail_usage!("{why}"),
        },
        Command::Log(args) => ssoxy_core::log::view::command(args),
        Command::PdfText => Ok(ssoxy_webtools::pdf::child()),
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
    }
}

/// An MCP server (`run --mcp`, or `mcp`'s bridge) starts even while the user hasn't allowed the
/// site in the extension: its host can't restart it after they click, and answers the agent's
/// calls with what to click until they do (ADR 0043). A plain command waits for the click where
/// somebody can be told (ADR 0049), and else stops at once, with the same words.
fn starts_unallowed(run: &RunArgs) {
    if run.mcp || run.bridge {
        ssoxy_extension::start_unallowed();
    }
}

/// Refuses a site that isn't in `allow`, whatever the method: ssoxy reads no session for it
/// (ADR 0040). Not when the session is the test hook's seeded cookies: no browser's. Returns the
/// config's `limits` (ADR 0092), which narrow a seeded session too.
fn allowed(target: &Url, seeded: &[String]) -> Result<Limits> {
    if seeded.is_empty() {
        ssoxy_core::allow::Allow::load()?.check(target)?;
    }
    Limits::load()
}

/// `ssoxy mcp config`: prints the entry on stdout and where it goes on stderr.
fn mcp_config(args: &ssoxy_core::mcp_config::ConfigArgs) -> Result<u8> {
    let config = match ssoxy_core::settings::Paths::get() {
        Ok(paths) => ssoxy_core::settings::Config::load(&paths.config)?,
        // No home directory: a URL still works.
        Err(_) => ssoxy_core::settings::Config::default(),
    };
    let exe = if args.absolute {
        let exe = std::env::current_exe().context("finding ssoxy's own path")?;
        ssoxy_core::shim::stable_exe(&exe)
            .to_string_lossy()
            .into_owned()
    } else {
        "ssoxy".to_owned()
    };
    let ssoxy_core::mcp_config::Rendered { text, config, note } =
        ssoxy_core::mcp_config::entry(args, &config, &exe)?;
    // The note is for a person, on stderr with `--json` too; `data` holds it as well.
    eprintln!("{note}");
    let printed = ssoxy_core::mcp_config::Printed { config, note };
    output::emit(
        args.json,
        true,
        &serde_json::to_value(&printed)?,
        &[],
        &text,
    );
    Ok(0)
}

/// What `setup` checks of the config file: the sites that use the extension, by name and URL,
/// whether the config uses the extension at all, and whether `ssoxy web` does, with the browser the
/// config names for it. A file that can't be read is the check of ssoxy alone, with the extension
/// wanted.
fn configured_sites() -> (Vec<(String, Url)>, bool, Option<WebUse>) {
    let config = ssoxy_core::settings::Paths::get()
        .and_then(|paths| ssoxy_core::settings::Config::load(&paths.config));
    match config {
        Ok(config) => (
            config.extension_sites(),
            config.uses_extension(),
            web_on_the_extension(&config),
        ),
        Err(_) => (Vec::new(), true, None),
    }
}

/// `Some` when `ssoxy web` uses the extension, with the browser the config names for it, if the
/// extension runs in it, and `web.render`: with it, ssoxy's own browser loads the pages and the
/// extension only supplies the session (ADR 0068).
fn web_on_the_extension(config: &ssoxy_core::settings::Config) -> Option<WebUse> {
    (config.web_method() == Method::Extension).then(|| WebUse {
        browser: ssoxy_webtools::cli::extension_browser(None, config)
            .ok()
            .flatten(),
        render: config.web_render(),
    })
}

/// The source `run` and `mcp` read the session with, the capture method's included: for `target`,
/// with `notify` the dialogs and notifications the capture takes the screen for, and its lock in
/// `state_dir`.
fn method_source(
    target: &Url,
    notify: ssoxy_core::notify::Notify,
    state_dir: Option<PathBuf>,
    m: MethodArgs,
) -> Result<Arc<dyn CookieSource>> {
    fits(&m.source, &capture_flags(&m))?;
    if m.source.method() != Method::Capture {
        return source(&m.source, target, "run");
    }
    // Before the checks below, so their failure is shown too.
    ssoxy_core::notify::init(notify);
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
    let capture_url = m.more.capture_url.unwrap_or_else(|| target.clone());
    check_capture_url(target, &capture_url)?;
    Ok(Arc::new(CaptureSource::new(
        CaptureOptions {
            browser,
            capture_url,
            timeout: m.more.capture_timeout.unwrap_or(30),
            launch: m.capture.launch,
            user_data_dir: m.more.user_data_dir,
        },
        state_dir,
    )))
}

/// `ssoxy mcp` with no site: ssoxy's own tools, which take the flags `ssoxy web` takes.
fn own_tools(
    mcp: McpArgs,
    m: MethodArgs,
    render: Option<BrowserKind>,
) -> Result<ssoxy_webtools::cli::Command> {
    let s = &m.source;
    let for_a_site = [
        ("profile", s.profile.is_some()),
        ("login-cookie", !s.login_cookie.is_empty()),
    ];
    if let Some((flag, _)) = for_a_site
        .iter()
        .chain(&capture_flags(&m))
        .find(|(_, given)| *given)
    {
        bail_usage!("--{flag} is for `ssoxy mcp SITE`: ssoxy's own tools don't take it");
    }
    let browser = match s.browser {
        Some(Browser::Chromium(kind)) => Some(kind),
        Some(Browser::Firefox) => bail_usage!(
            "ssoxy's own tools take a Chromium-based browser: pass --browser with one of {}",
            kinds()
        ),
        None => None,
    };
    Ok(ssoxy_webtools::cli::Command::mcp(
        s.method, browser, render, mcp.notify, mcp.ask,
    ))
}

/// The capture method's flags, each with whether it was given, for [`fits`].
fn capture_flags(m: &MethodArgs) -> [(&'static str, bool); 5] {
    [
        ("attach", m.capture.attach),
        ("launch", m.capture.launch),
        ("user-data-dir", m.more.user_data_dir.is_some()),
        ("capture-url", m.more.capture_url.is_some()),
        ("capture-timeout", m.more.capture_timeout.is_some()),
    ]
}

/// The source of `mcp --port`, which serves in the background: it never takes the screen, so the
/// capture method is refused, before anything starts.
fn method_source_no_screen(
    m: &MethodArgs,
    target: &Url,
    sub: &str,
) -> Result<Arc<dyn CookieSource>> {
    fits(&m.source, &capture_flags(m))?;
    source(&m.source, target, sub)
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
        Method::Capture => bail_usage!("{}", no_capture(sub)),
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
    // Every command that reads a session gets here first: the cookies it reads are judged by it.
    ssoxy_core::cookie::teach_login_names(&s.login_cookie);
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

/// Why `sub`, which runs in the background, takes no `capture`, which takes the screen.
fn no_capture(sub: &str) -> String {
    format!(
        "`ssoxy {sub}` takes the cookies or extension method: the capture method takes the \
         keyboard and mouse, so it works only with `run` and `mcp` on stdio"
    )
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

    /// `ssoxy setup` hears from the config file that `render` has ssoxy's own browser load the
    /// pages, so it doesn't say the extension does (ADR 0068).
    #[test]
    fn setup_is_told_when_render_moves_the_pages_to_ssoxys_browser() {
        let dir = tempfile::tempdir().unwrap();
        let web = |json: &str| {
            let file = dir.path().join("ssoxy.jsonc");
            std::fs::write(&file, json).unwrap();
            let config = ssoxy_core::settings::Config::load(&file).unwrap();
            web_on_the_extension(&config)
        };
        assert_eq!(web(r#"{"web": {"method": "cookies"}}"#), None);
        assert_eq!(
            web(r#"{"web": {"browser": "brave"}}"#),
            Some(WebUse {
                browser: Some(HostBrowser::Brave),
                render: None
            })
        );
        assert_eq!(
            web(r#"{"web": {"browser": "chrome", "render": "brave"}}"#),
            Some(WebUse {
                browser: Some(HostBrowser::Chrome),
                render: Some(BrowserKind::Brave)
            })
        );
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

    /// Every flag of `run` and `mcp` is a key a site can hold, and none has a short form (but
    /// `request`'s, which are curl's).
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
            let run = cmd.run;
            method_source(&run.target, run.notify, None, cmd.method).map(|_| ())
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
                    "pass --browser with one of chrome, edge, brave, brave-origin, chromium, or `--method cookies"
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
                    "--capture-timeout",
                    "5",
                ],
                "--capture-timeout",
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
    }

    /// `cookies` and `request` take no `capture`: the method is not among their choices, so
    /// `--help` doesn't offer it and clap names the ones that work.
    #[test]
    fn commands_that_never_take_the_screen_do_not_offer_capture() {
        for cmd in [
            &["cookies", "https://a.test"][..],
            &["request", "https://a.test"],
        ] {
            let head = [&["ssoxy"][..], cmd, &["--method", "capture"]].concat();
            let e = Cli::try_parse_from(head).unwrap_err().to_string();
            assert!(e.contains("[possible values: cookies, extension]"), "{e}");
            let ok = [&["ssoxy"][..], cmd, &["--method", "cookies"]].concat();
            assert!(Cli::try_parse_from(ok).is_ok(), "{cmd:?}");
        }
        // `mcp --port` serves in the background: it takes `--method capture` to parse, and refuses it
        // before anything starts.
        let cli = Cli::try_parse_from([
            "ssoxy",
            "mcp",
            "https://a.test/mcp",
            "--port",
            "0",
            "--method",
            "capture",
            "--browser",
            "chrome",
            "--attach",
        ])
        .unwrap();
        let Command::Mcp(McpCmd { mcp, method, .. }) = cli.command else {
            panic!("not mcp")
        };
        let e = method_source_no_screen(&method, mcp.site().unwrap(), "mcp --port")
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("`ssoxy mcp --port` takes the cookies or extension method"),
            "{e}"
        );
    }

    /// `ssoxy mcp config` is a subcommand of `mcp`, which also takes a site.
    #[test]
    fn mcp_takes_a_site_or_the_config_subcommand() {
        let site = Cli::try_parse_from(["ssoxy", "mcp", "https://a.test/mcp"]).unwrap();
        assert!(matches!(
            site.command,
            Command::Mcp(McpCmd { sub: None, .. })
        ));
        let config = Cli::try_parse_from([
            "ssoxy",
            "mcp",
            "config",
            "--host",
            "vscode",
            "https://a.test/mcp",
        ])
        .unwrap();
        assert!(matches!(
            config.command,
            Command::Mcp(McpCmd {
                sub: Some(McpSub::Config(_)),
                ..
            })
        ));
        let own = Cli::try_parse_from(["ssoxy", "mcp", "--render", "brave"]).unwrap();
        assert_eq!(relayed(&own).map(|(_, catalog)| catalog), Some(true));
        for wrong in [
            &["--port", "0"][..],
            &["--login-url", "https://a.test/"],
            &["https://a.test/mcp", "--render", "brave"],
        ] {
            let line = ["ssoxy", "mcp"].iter().chain(wrong);
            assert!(Cli::try_parse_from(line).is_err(), "{wrong:?}");
        }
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
