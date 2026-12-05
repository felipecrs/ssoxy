//! `ssoxy-webtools`: web search, pages as Markdown, and product and cashback search for agents, all
//! loaded by the user's own browser. `mcp` serves them to an MCP host; the other commands run one
//! from the shell.
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use rmcp::ServiceExt;
use ssoxy_core::ask::Ask;
use ssoxy_core::config::{Browser as AnyBrowser, BrowserKind};
use ssoxy_core::notify::Notify;
use ssoxy_core::settings::{Config, Method, Paths};
use ssoxy_webtools::browser::{Browser, Mode};
use ssoxy_webtools::items::Detail;
use ssoxy_webtools::markdown::Extract;
use ssoxy_webtools::mcp::{self, Server};
use ssoxy_webtools::memory::Memory;
use ssoxy_webtools::printable;
use ssoxy_webtools::sites::{MAX_FILE, Sites};
use ssoxy_webtools::tools::actions::{Acting, Actions, Ran, ask_in_dialog};
use ssoxy_webtools::tools::{Sort, Web, netted, netted_error, netted_lines};
use std::collections::BTreeMap;
use std::sync::Arc;
use url::Url;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Serve the tools on stdio, for any MCP host.
    Mcp(BrowserArgs),
    /// Search the web.
    Search {
        query: String,
        /// An engine's id in the site catalog. Without it, the first default engine that
        /// answers.
        #[arg(long)]
        engine: Option<String>,
        /// The results page, from 1.
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[command(flatten)]
        out: Out,
    },
    /// Print a page as Markdown.
    Fetch {
        url: String,
        /// auto: the main content when the page has one; page: the whole page.
        #[arg(long, value_enum, default_value = "auto")]
        extract: ExtractArg,
        /// Start at this character.
        #[arg(long, default_value_t = 0)]
        start_index: usize,
        /// The most characters to print.
        #[arg(long, default_value_t = mcp::MAX_LENGTH)]
        max_length: usize,
        #[command(flatten)]
        out: Out,
    },
    /// Search stores for a product.
    Shop {
        query: String,
        /// A store to search, by its id in the site catalog. Repeatable. Without it, the default
        /// stores.
        #[arg(long = "store")]
        stores: Vec<String>,
        /// Sort by price, cheapest first, instead of each store's own order.
        #[arg(long)]
        by_price: bool,
        /// The most products from each store.
        #[arg(long, default_value_t = mcp::PER_STORE)]
        per_store: usize,
        /// Also print each product's seller, brand, units sold, shipping and installments.
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        out: Out,
    },
    /// Search hotels and other places to stay for a trip's dates.
    Stay {
        /// Where: a city, a neighborhood or a landmark.
        place: String,
        /// The first night, as yyyy-mm-dd.
        #[arg(long)]
        checkin: String,
        /// The day you leave, as yyyy-mm-dd.
        #[arg(long)]
        checkout: String,
        /// How many adults, 1 to 20 (2 without it). A site whose address can't take it prices
        /// for its own number, and says so when you name another.
        #[arg(long)]
        adults: Option<u8>,
        /// A lodging site to search, by its id in the site catalog. Repeatable. Without it, the
        /// default ones.
        #[arg(long = "site")]
        sites: Vec<String>,
        /// Sort by the price of a night, cheapest first, instead of each site's own order.
        #[arg(long)]
        by_price: bool,
        /// The most places from each site.
        #[arg(long, default_value_t = mcp::PER_SITE)]
        per_site: usize,
        #[command(flatten)]
        out: Out,
    },
    /// Search one website with its own search: a domain or URL, or a site defined in
    /// ssoxy's sites folder.
    Site {
        site: String,
        query: String,
        /// Ten results per page, from 1.
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[command(flatten)]
        out: Out,
    },
    /// Add a site definition to your catalog, from a file or an https URL, after checking it.
    /// See docs/webtools.md for the format.
    Add {
        /// A path, or an https URL such as a file's raw link on GitHub.
        source: String,
        /// Replace a file of the same name in the catalog.
        #[arg(long)]
        force: bool,
        /// Add it without asking: its sites get your signed-in session on the hosts it lists.
        #[arg(long, short)]
        yes: bool,
    },
    /// What cashback sites and points programs pay at a store.
    Cashback {
        store: String,
        #[command(flatten)]
        out: Out,
    },
    /// Act for yourself on a site, as an agent would through `list_actions` and `run_action`:
    /// claim a free game, turn on cashback at a store.
    Actions {
        #[command(subcommand)]
        command: ActionsCommand,
    },
    /// Open ssoxy's own profile of the browser at URL in a window, to sign in to a site or pass
    /// its check once. Close the window when done.
    Login {
        url: Url,
        /// The browser whose ssoxy profile to open.
        #[arg(long, value_enum)]
        browser: Option<BrowserKind>,
    },
}

#[derive(Subcommand, Debug)]
enum ActionsCommand {
    /// Every site's actions, or what a site's actions could be done to now.
    List {
        /// A site with actions, such as gog or meliuz. Without it, every action, and no page loads.
        site: Option<String>,
        /// Only this action of the site.
        action: Option<String>,
        /// A value for one of the action's params, as NAME=VALUE. Repeatable.
        #[arg(long = "param", value_parser = param)]
        params: Vec<(String, String)>,
        #[command(flatten)]
        out: Out,
    },
    /// Read every action that needs no params, and notify about what is new since the last check.
    /// Changes nothing: run it from cron or Task Scheduler, then act with `actions run`. It reads
    /// in ssoxy's own browser profile only, so it never asks you to allow remote debugging.
    Check {
        #[command(flatten)]
        out: Out,
    },
    /// Run an action after you confirm it here, or in ssoxy's dialog when this is no terminal.
    Run {
        site: String,
        action: String,
        /// A value for one of the action's params, as NAME=VALUE. Repeatable.
        #[arg(long = "param", value_parser = param)]
        params: Vec<(String, String)>,
        /// The id of an item to act on, from `actions list`. Repeatable. Without it, every item
        /// that is open now.
        #[arg(long = "item")]
        items: Vec<String>,
        #[command(flatten)]
        out: Out,
    },
}

fn param(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .ok_or_else(|| format!("`{s}` is not NAME=VALUE"))
}

#[derive(Args, Debug)]
struct BrowserArgs {
    /// The browser that loads the pages. Default: `browser` in the ssoxy config file when it is
    /// Chromium-based, else the first of these that is installed.
    #[arg(long, value_enum)]
    browser: Option<BrowserKind>,
    /// Which browsers load pages. `auto`: ssoxy's own profile, started without a window (sign in
    /// with `ssoxy-webtools login`), and your running browser for sites that turn it away, once
    /// you turn on remote debugging in it. `dedicated`: only ssoxy's profile. `running`: only
    /// your browser. Your browser asks you to click Allow once per run.
    #[arg(long, value_enum, default_value = "auto")]
    devtools: Mode,
    /// When a captcha, sign-in or consent page stops a page in your own browser, bring its tab
    /// to the front there for you to answer, and wait up to 5 minutes for you. ssoxy never
    /// answers one. Off: it only tells you, unless an MCP host asks you first.
    #[arg(long, env = "SSOXY_SHOW_CHALLENGES")]
    show_challenges: bool,
    /// Desktop notifications, such as the one asking to click Allow for `--devtools running`.
    /// `auto` turns them off when `CI` is set.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    notify: Notify,
    /// Dialogs, such as the one that confirms an action when the MCP host can't ask. `auto` turns
    /// them off when `CI` is set.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    ask: Ask,
}

#[derive(Args, Debug)]
struct Out {
    #[command(flatten)]
    browser: BrowserArgs,
    /// Print the answer as JSON, as the MCP tool's `structuredContent`.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ExtractArg {
    Auto,
    Page,
}

fn main() -> std::process::ExitCode {
    // Errors quote pages and site files: escaped once here, before they reach the terminal.
    let done =
        dispatch(Cli::parse()).map_err(|e| anyhow::anyhow!("{}", printable(&netted_error(&e))));
    ssoxy_core::run::exit(done)
}

fn dispatch(cli: Cli) -> Result<u8> {
    if let Command::Login { url, browser } = &cli.command {
        let kind = pick(*browser)?;
        let dir = ssoxy_webtools::browser::profile_dir(kind)?;
        ssoxy_devtools::login_at(kind, &dir, url).map_err(|e| held_by_server(e, &dir))?;
        ssoxy_core::eprintln!("ssoxy: done. ssoxy-webtools uses this session from its next start.");
        return Ok(0);
    }
    ssoxy_core::run::runtime()?.block_on(async_dispatch(cli.command))
}

/// `e`, from `login` on the profile at `dir`, naming the ssoxy-webtools that holds the profile when
/// that is why it failed.
fn held_by_server(e: anyhow::Error, dir: &std::path::Path) -> anyhow::Error {
    match (
        e.is::<ssoxy_devtools::ProfileInUse>(),
        ssoxy_webtools::browser::holder(dir),
    ) {
        (true, Some(pid)) => anyhow::anyhow!(
            "ssoxy-webtools is running (pid {pid}) and holds its profile: stop it in your MCP \
             host, then run login again. While it runs, its tools open a window of this \
             profile themselves when a site needs you."
        ),
        _ => e,
    }
}

/// Adds `host` to `webtools.allow` in the config file, which keeps its comments and layout.
fn save_allow(host: &str) -> Result<()> {
    use jsonc_parser::cst::CstInputValue;
    let paths = Paths::get()?;
    let _lock = paths.lock()?;
    ssoxy_core::settings::update(
        &paths.config,
        |top| {
            let allow = top
                .object_value_or_set("webtools")
                .array_value_or_set("allow");
            let has = (allow.elements().iter()).any(|e| {
                e.to_serde_value()
                    .and_then(|v| v.as_str().map(|v| v == host))
                    == Some(true)
            });
            if !has {
                allow.append(CstInputValue::String(host.to_owned()));
            }
            Ok(())
        },
        |config| {
            let allow = config.webtools.as_ref().map(|w| w.allow.as_slice());
            ssoxy_webtools::browser::check_allow(allow.unwrap_or_default())
        },
    )?;
    Ok(())
}

async fn async_dispatch(command: Command) -> Result<u8> {
    if let Command::Add { source, force, yes } = &command {
        return add(source, *force, *yes).await;
    }
    let args = match &command {
        Command::Mcp(b) => b,
        Command::Search { out, .. }
        | Command::Fetch { out, .. }
        | Command::Shop { out, .. }
        | Command::Stay { out, .. }
        | Command::Site { out, .. }
        | Command::Cashback { out, .. } => &out.browser,
        Command::Actions { command } => match command {
            ActionsCommand::List { out, .. }
            | ActionsCommand::Check { out }
            | ActionsCommand::Run { out, .. } => &out.browser,
        },
        Command::Add { .. } | Command::Login { .. } => unreachable!("handled above"),
    };
    // Nobody watches a scheduled check, so it never connects to the user's browser over
    // DevTools, which would ask them to click Allow: ssoxy's own profile only, with what the
    // extension method copies into it.
    let mode = match &command {
        Command::Actions {
            command: ActionsCommand::Check { .. },
        } => match args.devtools {
            Mode::Running => bail!(
                "`actions check` runs unattended, so it can't use `--devtools running`, which \
                 asks you to click Allow in your browser"
            ),
            _ => Mode::Dedicated,
        },
        _ => args.devtools,
    };
    let (web, browser) = web(args, mode)?;
    let done = run(command, web).await;
    // ssoxy's own browser quits and saves its profile, on success and on error alike.
    browser.shutdown().await;
    done
}

async fn run(command: Command, web: Web<Browser>) -> Result<u8> {
    match command {
        Command::Mcp(_) => {
            // The host keeps stderr as the server's log: say how each page went there.
            (ssoxy_webtools::tools::TRACE).store(true, std::sync::atomic::Ordering::Relaxed);
            let server = Server::new(web, acting()?);
            server
                .serve(rmcp::transport::stdio())
                .await
                .context("starting the MCP server")?
                .waiting()
                .await?;
            Ok(0)
        }
        Command::Search {
            query,
            engine,
            page,
            out,
        } => {
            let got = web.search(&query, engine.as_deref(), page.max(1)).await?;
            print(&out, &got, got.markdown())
        }
        Command::Fetch {
            url,
            extract,
            start_index,
            max_length,
            out,
        } => {
            let extract = match extract {
                ExtractArg::Auto => Extract::Auto,
                ExtractArg::Page => Extract::Page,
            };
            let got = web.fetch(&url, extract, start_index, max_length).await?;
            print(&out, &got, got.markdown())
        }
        Command::Shop {
            query,
            stores,
            by_price,
            per_store,
            full,
            out,
        } => {
            let sort = if by_price {
                Sort::Price
            } else {
                Sort::Relevance
            };
            let got = web
                .shop(&query, &stores, sort, per_store.max(1))
                .await?
                .at(if full { Detail::Full } else { Detail::Brief });
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Stay {
            place,
            checkin,
            checkout,
            adults,
            sites,
            by_price,
            per_site,
            out,
        } => {
            let sort = if by_price {
                Sort::Price
            } else {
                Sort::Relevance
            };
            let trip =
                ssoxy_webtools::tools::trip(&checkin, &checkout, adults.unwrap_or(mcp::ADULTS))?;
            let got = web
                .stays(
                    &place,
                    &trip,
                    adults.is_some(),
                    &sites,
                    sort,
                    per_site.max(1),
                )
                .await?;
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Site {
            site,
            query,
            page,
            out,
        } => {
            let got = web.search_site(&site, &query, page.max(1)).await?;
            print(&out, &got, got.markdown())
        }
        Command::Cashback { store, out } => {
            let got = web.cashback(&store).await?;
            print(&out, &got, got.markdown())
        }
        Command::Actions { command } => actions(command, web).await,
        Command::Add { .. } | Command::Login { .. } => unreachable!("handled before"),
    }
}

async fn actions(command: ActionsCommand, web: Web<Browser>) -> Result<u8> {
    match command {
        ActionsCommand::List {
            site,
            action,
            params,
            out,
        } => {
            let got = match site {
                None => web.catalog(None)?,
                Some(site) => {
                    let params = params.into_iter().collect();
                    web.list_actions(&site, action.as_deref(), &params).await?
                }
            };
            print(&out, &got, listed(&got))
        }
        ActionsCommand::Check { out } => {
            let (mut all, mut notes) = (Vec::new(), Vec::new());
            for a in web.catalog(None)?.actions {
                if a.params.is_empty() {
                    let got = web
                        .list_actions(&a.site, Some(&a.action), &BTreeMap::new())
                        .await?;
                    all.extend(got.actions);
                    notes.extend(got.notice);
                }
            }
            let got = Actions {
                actions: all,
                notice: (!notes.is_empty()).then(|| notes.join(" ")),
            };
            tell_new(&got);
            print(&out, &got, listed(&got))
        }
        ActionsCommand::Run {
            site,
            action,
            params,
            items,
            out,
        } => {
            let params = params.into_iter().collect();
            let plan = web.plan_action(&site, &action, &params, &items).await?;
            let confirmed = match confirm_here(&plan).await? {
                Some(how) => how,
                None => {
                    eprintln!("Nothing was done.");
                    return Ok(1);
                }
            };
            // Nobody cancels it: Ctrl+C ends the process, and the log has each acting line.
            let stop = &ssoxy_webtools::actions::CancellationToken::new();
            let ran = web.act(&plan, &acting()?, confirmed, None, stop).await?;
            print(&out, &ran, outcomes(&ran))?;
            Ok(ran.exit_code())
        }
    }
}

/// Asks in the terminal when there is one, else in ssoxy's dialog. `None` when the user said no;
/// an error when nothing can ask.
async fn confirm_here(
    plan: &ssoxy_webtools::actions::confirm::Plan,
) -> Result<Option<ssoxy_webtools::actions::log::Confirmed>> {
    use ssoxy_webtools::actions::log::Confirmed;
    use std::io::{BufRead, IsTerminal, Write};
    // Only a person at a terminal answers here: piped input could be an agent's.
    if std::io::stdin().is_terminal() {
        let (heading, text) = ssoxy_webtools::actions::confirm::dialog(plan);
        let shown = printable(&format!("{heading}\n\n{text}"));
        eprint!("{shown}\n\nType yes to go ahead: ");
        std::io::stderr().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        return Ok((line.trim().eq_ignore_ascii_case("yes")).then_some(Confirmed::Terminal));
    }
    match ask_in_dialog(plan).await {
        Some(yes) => Ok(yes.then_some(Confirmed::Dialog)),
        None => anyhow::bail!(
            "no terminal and no dialog to confirm in, so nothing was done: run this in a \
             terminal, or turn dialogs on (--ask always)"
        ),
    }
}

/// Notifies about open items that weren't open at the last check.
fn tell_new(got: &Actions) {
    let Ok(paths) = Paths::get() else { return };
    let path = paths.data.join("webtools").join("actions-seen.json");
    let seen: std::collections::BTreeSet<String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut now = std::collections::BTreeSet::new();
    let mut new = Vec::new();
    for a in &got.actions {
        for i in a.items.iter().flatten().filter(|i| i.is_open()) {
            let key = format!("{}/{}/{}", a.site, a.action, i.id);
            if !seen.contains(&key) {
                new.push(format!("{} ({})", i.title, a.site));
            }
            now.insert(key);
        }
    }
    if !new.is_empty() {
        ssoxy_core::notify::tell(
            "can act for you",
            &format!(
                "new: {}. Ask your agent, or run `ssoxy-webtools actions list`.",
                new.join(", ")
            ),
        );
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path))
        .and_then(|()| std::fs::write(&path, serde_json::to_string(&now).unwrap_or_default()));
}

fn listed(got: &Actions) -> String {
    let mut out = String::new();
    for a in &got.actions {
        out += &format!("## {} {}: {}\n{}\n", a.site, a.action, a.title, a.effect);
        for (k, p) in &a.params {
            out += &format!("- param `{k}`: {}\n", p.title);
        }
        if let Some(e) = &a.error {
            out += &format!("- error: {e}\n");
        }
        if a.signed_in == Some(false) {
            out += "- you are not signed in there\n";
        }
        for i in a.items.iter().flatten() {
            let until = i
                .until
                .as_deref()
                .map(|u| format!(", until {u}"))
                .unwrap_or_default();
            out += &format!("- [{}] {} (`{}`{until})\n", i.state, i.title, i.id);
        }
        out.push('\n');
    }
    netted_lines(&noted(out, &got.notice))
}

/// `out`, then the run's notice, if any, as the other commands print it.
fn noted(mut out: String, notice: &Option<String>) -> String {
    if let Some(n) = notice {
        out += &format!("\n\nNote: {n}");
    }
    out
}

fn outcomes(ran: &Ran) -> String {
    use ssoxy_webtools::actions::run::Outcome;
    let out = ran
        .results
        .iter()
        .map(|r| match &r.outcome {
            Outcome::Done { detail } => format!("- {}: done ({detail})", r.title),
            Outcome::NeedsYou { why, page, .. } => {
                format!("- {}: needs you: {why} ({page})", r.title)
            }
            Outcome::Failed { why } => format!("- {}: failed: {why}", r.title),
        })
        .collect::<Vec<_>>()
        .join("\n");
    netted_lines(&noted(out, &ran.notice))
}

/// The plans, pace and audit log of this process; the log is `actions.jsonl` in ssoxy's data
/// folder.
fn acting() -> Result<Acting> {
    let paths = Paths::get()?;
    Ok(Acting::new(
        paths.data.join("webtools").join("actions.jsonl"),
    ))
}

/// The user's own site files: the `sites` folder next to ssoxy's config file.
fn catalog(paths: &Paths) -> std::path::PathBuf {
    paths.config.with_file_name("sites")
}

/// Saves the site file at `source`, a path or an https URL, in the user's catalog, once the
/// user has seen which hosts its sites load with their session and said yes (or passed `yes`).
async fn add(source: &str, force: bool, yes: bool) -> Result<u8> {
    let text = if let Some(url) = source.strip_prefix("https://") {
        let url = format!("https://{url}");
        let mut r = ssoxy_core::upstream::http_client()
            .build()?
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("downloading {url}"))?;
        let too_big = || {
            anyhow::anyhow!(
                "{url} is over {} KiB: not a site definition",
                MAX_FILE / 1024
            )
        };
        if r.content_length().is_some_and(|n| n > MAX_FILE as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) = r
            .chunk()
            .await
            .with_context(|| format!("downloading {url}"))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_FILE {
                return Err(too_big());
            }
        }
        String::from_utf8(body).with_context(|| format!("{url} is not UTF-8 text"))?
    } else if source.contains("://") {
        bail!("{source}: give an https URL or a path");
    } else {
        std::fs::read_to_string(source).with_context(|| format!("reading {source}"))?
    };
    let dir = catalog(&Paths::get()?);
    let (path, sites) = Sites::install(&text, source, &dir, force, |sites| {
        eprintln!("{source} defines these sites:\n{}", sites.summary());
        let hosts: Vec<String> = (sites.session_hosts().into_iter())
            .map(|(host, paths)| match paths.is_empty() {
                true => host,
                false => format!("{host}, only under {}", paths.join(", ")),
            })
            .collect();
        if !hosts.is_empty() {
            eprintln!(
                "{source} loads these hosts with your signed-in session, in your browser or \
                 with cookies copied from it:\n  {}",
                hosts.join("\n  ")
            );
        }
        let mut acts: Vec<String> = sites.action_hosts().collect();
        acts.sort();
        acts.dedup();
        if !acts.is_empty() {
            // Named here when no session hosts named it above.
            let whose = match hosts.is_empty() {
                true => format!("The actions in {source}"),
                false => "Its actions".to_owned(),
            };
            eprintln!(
                "{whose} act for you on these hosts, with your session, each run once you \
                 confirm it. Their lists load them without asking you, and what a list picks \
                 from a page goes back to your agent; in ssoxy's own browser profile, your \
                 cookies for them are copied there first. The actions aren't built in to ssoxy, \
                 so nobody reviewed them: one can click any button on these hosts, including \
                 ones that pay with a saved card:\n  {}",
                acts.join("\n  ")
            );
        }
        for line in sites.replacing() {
            eprintln!("It {line}.");
        }
        let marks = sites.marks().summary();
        if !marks.is_empty() {
            eprintln!(
                "It also adds these marks, which tell for every site when a page is a captcha, \
                 a sign-in or a consent page:\n  {}",
                marks.join("\n  ")
            );
        }
        if yes {
            return Ok(());
        }
        use std::io::IsTerminal as _;
        if !std::io::stdin().is_terminal() {
            bail!("not added: pass --yes to add it without a terminal to ask in");
        }
        eprint!("Add it? [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        match answer.trim().to_lowercase().as_str() {
            "y" | "yes" => Ok(()),
            _ => bail!("not added"),
        }
    })?;
    println!("Saved {}:\n{}", path.display(), sites.summary());
    Ok(0)
}

fn web(b: &BrowserArgs, mode: Mode) -> Result<(Web<Browser>, Arc<Browser>)> {
    ssoxy_core::notify::init(b.notify);
    ssoxy_core::ask::init(b.ask);
    let paths = Paths::get()?;
    let config = Config::load(&paths.config)?;
    let settings = config.webtools.clone().unwrap_or_default();
    ssoxy_webtools::browser::check_allow(&settings.allow)?;
    let extension = config.method.map(|m| m.0) == Some(Method::Extension);
    let browser = Browser::new(pick(b.browser)?, settings.lang, extension);
    if extension {
        browser.act_through(Arc::new(ssoxy_webtools::act::extension::NativeHost));
    }
    let web = Web::new(
        browser.clone(),
        mode,
        Sites::load(&catalog(&paths))?,
        Memory::load(paths.data.join("webtools").join("browsers.json")),
        &settings.allow,
    )
    .showing_challenges(b.show_challenges)
    .saving_allow(Arc::new(save_allow));
    // With the extension method, ssoxy's profile can take the user's session on a site that
    // shows it a sign-in wall, without asking them anything. The other methods either ask (a
    // DevTools approval) or read the browser's cookie store, which only `ssoxy-cookies` links.
    let web = match extension {
        true => web.with_cookies(Arc::new(ssoxy_extension::ExtensionSource)),
        false => web,
    };
    Ok((web, browser))
}

/// `got` as `--json` asks: its JSON as [`netted`] cuts it, else `markdown`, which cuts each of
/// its fields the same way.
fn print(out: &Out, got: &impl serde::Serialize, markdown: String) -> Result<u8> {
    if out.json {
        let json = serde_json::to_string_pretty(&netted(got)?)?;
        println!("{}", json_printable(&json));
    } else {
        println!("{}", printable(&markdown));
    }
    Ok(0)
}

/// JSON with the control characters serde_json leaves raw (DEL and C1) escaped as `\u00XX`. Pretty
/// JSON holds raw controls only inside strings, besides its line breaks, so it stays valid.
fn json_printable(json: &str) -> String {
    json.chars()
        .map(|c| match c.is_control() && c != '\n' {
            true => format!("\\u{:04x}", c as u32),
            false => c.to_string(),
        })
        .collect()
}

/// `--browser`, else the config file's `browser` when it is Chromium-based, else the first
/// Chromium-based browser installed.
fn pick(flag: Option<BrowserKind>) -> Result<BrowserKind> {
    if let Some(b) = flag {
        return Ok(b);
    }
    let config = Config::load(&Paths::get()?.config)?;
    if let Some(choice) = config.browser
        && let AnyBrowser::Chromium(b) = choice.0
    {
        return Ok(b);
    }
    BrowserKind::value_variants()
        .iter()
        .copied()
        .find(|&b| ssoxy_core::browser::installed(b).is_some())
        .context(
            "no Chromium-based browser (Chrome, Edge, Brave, Chromium, Vivaldi) is installed in \
             a standard location: install one, or pass --browser and set SSOXY_BROWSER_PATH",
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn login_names_the_server_that_holds_the_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("chrome-webtools");
        let in_use = || {
            anyhow::Error::from(ssoxy_devtools::ProfileInUse {
                browser: BrowserKind::Chrome,
                dir: dir.clone(),
            })
        };
        // No server noted: Chrome's own reason stands.
        let e = held_by_server(in_use(), &dir).to_string();
        assert!(e.contains("another program holds this profile"), "{e}");
        // A server that is gone, say killed, names nobody.
        let pid_file = ssoxy_webtools::browser::pid_file(&dir);
        std::fs::write(&pid_file, u32::MAX.to_string()).unwrap();
        let e = held_by_server(in_use(), &dir).to_string();
        assert!(e.contains("another program holds this profile"), "{e}");
        let pid = std::process::id();
        std::fs::write(&pid_file, pid.to_string()).unwrap();
        let e = held_by_server(in_use(), &dir).to_string();
        assert_eq!(
            e,
            format!(
                "ssoxy-webtools is running (pid {pid}) and holds its profile: stop it in your \
                 MCP host, then run login again. While it runs, its tools open a window of this \
                 profile themselves when a site needs you."
            )
        );
        // Another failure says what it is.
        let other = held_by_server(anyhow::anyhow!("Chrome exited with 1"), &dir).to_string();
        assert_eq!(other, "Chrome exited with 1");
    }

    #[test]
    fn json_cannot_drive_the_terminal() {
        let value = serde_json::json!({"title": "a\u{1b}]52;c;aGk=\u{7} \u{7f}b\u{9b}2J\nc"});
        let json = json_printable(&serde_json::to_string_pretty(&value).unwrap());
        assert!(!json.chars().any(|c| c.is_control() && c != '\n'), "{json}");
        assert!(json.contains(r"\u007fb\u009b2J"), "{json}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            value
        );
    }
}
