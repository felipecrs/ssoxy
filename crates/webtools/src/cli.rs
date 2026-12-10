//! `ssoxy web`: web search, pages as Markdown, and product and cashback search for agents, all
//! loaded by the user's own browser. `mcp` serves them to an MCP host; the other commands run one
//! from the shell.
use crate::browser::{Browser, Via};
use crate::check::{Checked, Results, Run};
use crate::items::Detail;
use crate::markdown::Extract;
use crate::mcp::{self, Server};
use crate::printable;
use crate::sites::{MAX_FILE, Site, Sites};
use crate::tools::actions::{Acting, Actions, Ran, ask_in_dialog};
use crate::tools::{Sort, Web, netted, netted_error, netted_lines};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use rmcp::ServiceExt;
use ssoxy_core::ask::Ask;
use ssoxy_core::config::{Browser as AnyBrowser, BrowserKind};
use ssoxy_core::cookie::{CookieSource, Found};
use ssoxy_core::notify::Notify;
use ssoxy_core::settings::{Config, Method, Paths};
use std::collections::BTreeMap;
use std::sync::Arc;
use url::Url;

/// `ssoxy web`'s subcommands. Each search is the MCP tool `search_<name>` and takes the tool's
/// arguments as flags (ADR 0037).
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Serve the tools on stdio, for any MCP host.
    Mcp(BrowserArgs),
    /// Search the web.
    Search {
        query: String,
        /// An engine's id in the catalog (`ssoxy web catalog list`). Without it, the first default
        /// engine that answers.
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
    Products {
        query: String,
        /// A store to search, by its id in the catalog. Repeatable. Without it, the default
        /// stores.
        #[arg(long = "source")]
        sources: Vec<String>,
        /// The order of the products: each store's own, or the cheapest first.
        #[arg(long, value_enum, default_value_t)]
        sort: Sort,
        /// The most products from each store.
        #[arg(long, default_value_t = mcp::PER_STORE)]
        per_source: usize,
        /// How much of each product to print.
        #[arg(long, value_enum, default_value_t)]
        detail: Detail,
        #[command(flatten)]
        out: Out,
    },
    /// Search hotels and other places to stay for a trip's dates.
    Stays {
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
        /// A lodging search to use, by its id in the catalog. Repeatable. Without it, the default
        /// ones.
        #[arg(long = "source")]
        sources: Vec<String>,
        /// The order of the places: each source's own, or the cheapest night first.
        #[arg(long, value_enum, default_value_t)]
        sort: Sort,
        /// The most places from each source.
        #[arg(long, default_value_t = mcp::PER_SITE)]
        per_source: usize,
        /// How many places, from the first, to open on their own page for their address and
        /// every provider's offer: one more page load each. 0 for none.
        #[arg(long, default_value_t = mcp::OFFERS)]
        offers: usize,
        #[command(flatten)]
        out: Out,
    },
    /// Search flights between two airports on a date, one way or with a return.
    Flights {
        /// The airport you leave from, by its IATA code (CNF).
        from: String,
        /// The airport you fly to, by its IATA code (GRU).
        to: String,
        /// The day you leave, as yyyy-mm-dd.
        #[arg(long)]
        depart: String,
        /// The day you fly back, as yyyy-mm-dd. Without it, one way.
        #[arg(long = "return")]
        ret: Option<String>,
        /// How many adults, 1 to 20 (1 without it). A site whose address can't take it prices
        /// for its own number, and says so when you name another.
        #[arg(long)]
        adults: Option<u8>,
        /// A flight search to use, by its id in the catalog. Repeatable. Without it, the default
        /// ones.
        #[arg(long = "source")]
        sources: Vec<String>,
        /// The order of the flights: each source's own, or the cheapest first.
        #[arg(long, value_enum, default_value_t)]
        sort: Sort,
        /// The most flights from each source.
        #[arg(long, default_value_t = mcp::PER_SITE)]
        per_source: usize,
        #[command(flatten)]
        out: Out,
    },
    /// Points promotions that still run, such as a bonus for moving points to an airline.
    Promos {
        /// Only those that name this program or bank (Smiles, Livelo).
        program: Option<String>,
        /// A promotions page to read, by its id in the catalog. Repeatable. Without it, the
        /// default ones.
        #[arg(long = "source")]
        sources: Vec<String>,
        #[command(flatten)]
        out: Out,
    },
    /// What cashback sites and points programs pay at a store.
    Cashback {
        store: String,
        #[command(flatten)]
        out: Out,
    },
    /// Search one website with its own search: a domain or URL, or the id of a catalog entry that
    /// defines its search, such as `booking` (built in) or one you added.
    Website {
        website: String,
        query: String,
        /// Ten results per page, from 1.
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[command(flatten)]
        out: Out,
    },
    /// The catalog: the entries that tell `ssoxy web` how to search a store, a lodging site or a
    /// flight search, and what to do on a site.
    Catalog {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    /// Act for yourself on a site, as an agent would through `list_actions` and `run_action`:
    /// claim a free game, turn on cashback at a store.
    Actions {
        #[command(subcommand)]
        command: ActionsCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum CatalogCommand {
    /// List the entries: the built-in ones and yours, with what each searches and where it comes
    /// from.
    List,
    /// Add an entry file to your catalog, from a file or an https URL, after checking it. See
    /// https://ssoxy.felipecrs.com/web-tools/sites/ for the format.
    Add {
        /// A path, or an https URL such as a file's raw link on GitHub.
        file: String,
        /// Replace a file of the same name in the catalog.
        #[arg(long)]
        force: bool,
        /// Add it without asking: its entries get your signed-in session on the hosts it lists.
        #[arg(long)]
        yes: bool,
    },
    /// Run each entry's test case for real, in your own browser, and say which entries work, which
    /// are broken and which need you. Try it first when a search comes back empty. It loads one
    /// page per entry, one entry at a time, and only the way the config picks: never another.
    /// Exit code: 0 every entry works, 1 one is broken, 3 none is broken but some need you (a
    /// sign-in, allowing the site in the extension, a captcha), 70 ssoxy itself failed, 130
    /// Ctrl-C. With --report: 0 it printed a report, 3 the entry needs you, 4 it works, so a
    /// script files an issue only after a 0. See https://ssoxy.felipecrs.com/web-tools/check/.
    Check {
        /// The entries to check, by id. Without any, every entry that has a test case.
        entries: Vec<String>,
        /// Print a GitHub issue body for the one broken entry named, with nothing from your
        /// session in it, to file as a "Broken site" issue.
        #[arg(long, requires = "entries", conflicts_with = "json")]
        report: bool,
        /// Record the entries that work and the ones that are broken, with today's date, in this
        /// JSON file, keeping what it holds of the others. The docs' catalog page is made from
        /// it.
        #[arg(long, value_name = "FILE")]
        write_status: Option<std::path::PathBuf>,
        #[command(flatten)]
        out: Out,
    },
}

#[derive(Subcommand, Debug)]
pub enum ActionsCommand {
    /// Every entry's actions, or what an entry's actions could be done to now.
    List {
        /// A catalog entry with actions, such as gog or meliuz. Without it, every action, and no
        /// page loads.
        entry: Option<String>,
        /// Only this action of the entry.
        action: Option<String>,
        /// A value for one of the action's params, as NAME=VALUE. Repeatable.
        #[arg(long = "param", value_parser = param)]
        params: Vec<(String, String)>,
        #[command(flatten)]
        out: Out,
    },
    /// Read every action that needs no params, and notify about what is new since the last run.
    /// Changes nothing: run it from cron or Task Scheduler, then act with `actions run`.
    Notify {
        #[command(flatten)]
        out: Out,
    },
    /// Run an action after you confirm it here, or in ssoxy's dialog when this is no terminal.
    Run {
        /// The catalog entry that has the action.
        entry: String,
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
pub struct BrowserArgs {
    /// ssoxy's own browser, which loads the pages under the `cookies` and `capture` methods.
    /// Default: `browser` in the ssoxy config file when it is Chromium-based, else the first of
    /// these that is installed. Under the `extension` method, pages load in the browser that
    /// runs the extension: this one, or the config file's, when it runs in more than one.
    #[arg(long, value_enum)]
    browser: Option<BrowserKind>,
    /// When a captcha, sign-in or consent page stops a page in your own browser, bring its tab
    /// to the front there for you to answer, and wait up to 5 minutes for you. ssoxy never
    /// answers one. Off: it only tells you, unless an MCP host asks you first.
    #[arg(long, env = "SSOXY_SHOW_CHALLENGES")]
    show_challenges: bool,
    /// Desktop notifications, such as the one saying a page needs you. `auto` turns them off when
    /// `CI` is set.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    notify: Notify,
    /// Dialogs, such as the one that confirms an action when the MCP host can't ask. `auto` turns
    /// them off when `CI` is set.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    ask: Ask,
}

#[derive(Args, Debug)]
pub struct Out {
    #[command(flatten)]
    browser: BrowserArgs,
    /// Print the answer as JSON, as the MCP tool's `structuredContent`.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ExtractArg {
    Auto,
    Page,
}

/// Runs `command` and returns the exit code. Its error quotes pages and site files, escaped for the
/// terminal.
pub fn run(command: Command) -> Result<u8> {
    dispatch(command).map_err(|e| anyhow::anyhow!("{}", printable(&netted_error(&e))))
}

fn dispatch(command: Command) -> Result<u8> {
    let rt = ssoxy_core::run::runtime()?;
    let done = rt.block_on(async_dispatch(command));
    // The MCP server's read of stdin holds a thread until the host writes or closes it: waiting
    // for that thread would keep a run that Ctrl-C or SIGTERM stopped alive.
    rt.shutdown_background();
    done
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
            crate::browser::check_allow(allow.unwrap_or_default())
        },
    )?;
    Ok(())
}

async fn async_dispatch(command: Command) -> Result<u8> {
    if let Command::Catalog { command } = &command {
        match command {
            CatalogCommand::List => return list(),
            CatalogCommand::Add { file, force, yes } => return add(file, *force, *yes).await,
            // Loads pages: it goes on to the browser below.
            CatalogCommand::Check { .. } => {}
        }
    }
    let args = match &command {
        Command::Mcp(b) => b,
        Command::Search { out, .. }
        | Command::Fetch { out, .. }
        | Command::Products { out, .. }
        | Command::Stays { out, .. }
        | Command::Flights { out, .. }
        | Command::Promos { out, .. }
        | Command::Website { out, .. }
        | Command::Cashback { out, .. }
        | Command::Catalog {
            command: CatalogCommand::Check { out, .. },
        } => &out.browser,
        Command::Actions { command } => match command {
            ActionsCommand::List { out, .. }
            | ActionsCommand::Notify { out }
            | ActionsCommand::Run { out, .. } => &out.browser,
        },
        Command::Catalog { .. } => unreachable!("handled above"),
    };
    let (web, browser) = web(args)?;
    // Ctrl-C or a SIGTERM ends the run as its end would. A kill can't be caught: the next run
    // deletes the profile it left (`browser::sweep`).
    let done = tokio::select! {
        done = serve(command, web) => done,
        code = stopped() => {
            // A question still open, such as a capture's for the screen, closes as Not now.
            ssoxy_core::ask::close();
            Ok(code)
        }
    };
    // ssoxy's own browser quits and its profile goes, with the user's cookies copied into it, on
    // success and on error alike.
    browser.shutdown().await;
    done
}

/// Waits for Ctrl-C, on Unix a SIGTERM or SIGHUP, or on Windows its console closing, and returns
/// the exit code for it. Never returns where none can be listened for.
async fn stopped() -> u8 {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => 130,
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut term), Ok(mut hup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) {
            return tokio::select! {
                code = ctrl_c => code,
                _ = term.recv() => 143,
                _ = hup.recv() => 129,
            };
        }
    }
    // Windows ends the process about five seconds after its console closes: time to clean up.
    #[cfg(windows)]
    if let Ok(mut close) = tokio::signal::windows::ctrl_close() {
        return tokio::select! {
            code = ctrl_c => code,
            _ = close.recv() => 129,
        };
    }
    ctrl_c.await
}

async fn serve(command: Command, web: Web<Browser>) -> Result<u8> {
    match command {
        Command::Mcp(_) => {
            // The host keeps stderr as the server's log: say how each page went there.
            (crate::tools::TRACE).store(true, std::sync::atomic::Ordering::Relaxed);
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
        Command::Products {
            query,
            sources,
            sort,
            per_source,
            detail,
            out,
        } => {
            let got = web
                .shop(&query, &sources, sort, per_source.max(1))
                .await?
                .at(detail);
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Stays {
            place,
            checkin,
            checkout,
            adults,
            sources,
            sort,
            per_source,
            offers,
            out,
        } => {
            let trip = crate::tools::trip(&checkin, &checkout, adults.unwrap_or(mcp::ADULTS))?;
            let got = web
                .stays(
                    &place,
                    &trip,
                    adults.is_some(),
                    &sources,
                    sort,
                    per_source.max(1),
                    offers,
                )
                .await?;
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Flights {
            from,
            to,
            depart,
            ret,
            adults,
            sources,
            sort,
            per_source,
            out,
        } => {
            let journey =
                crate::tools::journey(&from, &to, &depart, ret.as_deref(), adults.unwrap_or(1))?;
            let got = (web.flights(
                &journey,
                adults.is_some(),
                &sources,
                sort,
                per_source.max(1),
            ))
            .await?;
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Promos {
            program,
            sources,
            out,
        } => {
            let got = web.promos(program.as_deref(), &sources).await?;
            let code = print(&out, &got, got.markdown())?;
            Ok(if got.failed() { 1 } else { code })
        }
        Command::Website {
            website,
            query,
            page,
            out,
        } => {
            let got = web.search_site(&website, &query, page.max(1)).await?;
            print(&out, &got, got.markdown())
        }
        Command::Cashback { store, out } => {
            let got = web.cashback(&store).await?;
            print(&out, &got, got.markdown())
        }
        Command::Catalog {
            command:
                CatalogCommand::Check {
                    entries,
                    report,
                    write_status,
                    out,
                },
        } => check(&web, &entries, report, write_status.as_deref(), &out).await,
        Command::Actions { command } => actions(command, web).await,
        Command::Catalog { .. } => unreachable!("handled before"),
    }
}

/// The catalog entries `ids` name, or every entry with a test case, as `check` takes them.
fn chosen<'a>(sites: &'a Sites, ids: &[String]) -> Result<Vec<&'a Site>> {
    if ids.is_empty() {
        return Ok(sites.iter().filter(|s| s.test.is_some()).collect());
    }
    let mut chosen = Vec::new();
    for id in ids {
        let Some(site) = sites.iter().find(|s| s.id == *id) else {
            let known: Vec<_> = (sites.iter())
                .filter(|s| s.test.is_some())
                .map(|s| s.id.as_str())
                .collect();
            bail!("no catalog entry `{id}`: use {}", known.join(", "));
        };
        if site.test.is_none() {
            bail!(
                "`{id}` has no `test` in its definition: see https://ssoxy.felipecrs.com/web-tools/sites/"
            );
        }
        if !chosen.iter().any(|s: &&Site| s.id == site.id) {
            chosen.push(site);
        }
    }
    Ok(chosen)
}

/// `ssoxy web catalog check`: each chosen entry's case, one at a time, then how the run went as
/// `--json`, `--report` or text asks.
async fn check(
    web: &Web<Browser>,
    ids: &[String],
    report: bool,
    write_status: Option<&std::path::Path>,
    out: &Out,
) -> Result<u8> {
    let chosen = chosen(web.sites(), ids)?;
    if report && let Some(own) = chosen.iter().find(|s| s.source.is_some()) {
        bail!(
            "`{}` is defined in your own catalog folder: a report is for the built-in entries. \
             Fix your file, or remove it to check the built-in one",
            own.id
        );
    }
    if report && chosen.len() != 1 {
        bail!("--report takes one entry: `ssoxy web catalog check <entry> --report`");
    }
    if let Some(why) = web.browser_problem().await {
        bail!("ssoxy can't reach your browser, so nothing was checked: {why}");
    }
    let (mut done, text) = (Vec::<Checked>::new(), !out.json && !report);
    for site in chosen {
        let got = web.check(site).await?;
        if text {
            println!("{}", printable(&got.line()));
        }
        done.push(got);
    }
    let run = Run::new(web.env().await, done);
    if let Some(path) = write_status {
        let mut results = Results::read(path)?;
        results.record(&run);
        results.write(path)?;
    }
    if report {
        let id = run.sites[0].site.as_str();
        let reported = run.reported(id)?;
        if reported.stdout.is_empty() {
            eprintln!("{}", printable(&reported.stderr));
            return Ok(reported.code);
        }
        print!("{}", printable(&reported.stdout));
        eprintln!(
            "File it at https://github.com/felipecrs/ssoxy/issues/new?template=broken-site.yml, \
             or save the report with `ssoxy web catalog check {id} --report > report.md` and run `gh \
             issue create --repo felipecrs/ssoxy --title \"Broken site: {id}\" --body-file \
             report.md`."
        );
        return Ok(reported.code);
    } else if out.json {
        print(out, &run, String::new())?;
    } else {
        println!("{}", run.summary());
        for line in run.todo() {
            println!("{}", printable(&line));
        }
    }
    Ok(run.exit_code())
}

async fn actions(command: ActionsCommand, web: Web<Browser>) -> Result<u8> {
    match command {
        ActionsCommand::List {
            entry,
            action,
            params,
            out,
        } => {
            let got = match entry {
                None => web.catalog(None)?,
                Some(entry) => {
                    let params = params.into_iter().collect();
                    web.list_actions(&entry, action.as_deref(), &params).await?
                }
            };
            print(&out, &got, listed(&got))
        }
        ActionsCommand::Notify { out } => {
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
            entry,
            action,
            params,
            items,
            out,
        } => {
            let params = params.into_iter().collect();
            let plan = web.plan_action(&entry, &action, &params, &items).await?;
            let confirmed = match confirm_here(&plan).await? {
                Some(how) => how,
                None => {
                    eprintln!("Nothing was done.");
                    return Ok(1);
                }
            };
            // Nobody cancels it: Ctrl+C ends the process, and the log has each acting line.
            let stop = &crate::actions::CancellationToken::new();
            let ran = web.act(&plan, &acting()?, confirmed, None, stop).await?;
            print(&out, &ran, outcomes(&ran))?;
            Ok(ran.exit_code())
        }
    }
}

/// Asks in the terminal when there is one, else in ssoxy's dialog. `None` when the user said no;
/// an error when nothing can ask.
async fn confirm_here(
    plan: &crate::actions::confirm::Plan,
) -> Result<Option<crate::actions::log::Confirmed>> {
    use crate::actions::log::Confirmed;
    use std::io::{BufRead, IsTerminal, Write};
    // Only a person at a terminal answers here: piped input could be an agent's.
    if std::io::stdin().is_terminal() {
        let (heading, text) = crate::actions::confirm::dialog(plan);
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
                "new: {}. Ask your agent, or run `ssoxy web actions list`.",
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
    use crate::actions::run::Outcome;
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

/// Prints the catalog's entries: the built-in ones, then the user's.
fn list() -> Result<u8> {
    let sites = Sites::load(&catalog(&Paths::get()?))?;
    println!("{}", printable(&sites.listing()));
    Ok(0)
}

/// Saves the entry file at `source`, a path or an https URL, in the user's catalog, once the
/// user has seen which hosts its entries load with their session and said yes (or passed `yes`).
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

fn web(b: &BrowserArgs) -> Result<(Web<Browser>, Arc<Browser>)> {
    ssoxy_core::notify::init(b.notify);
    ssoxy_core::ask::init(b.ask);
    let paths = Paths::get()?;
    let config = Config::load(&paths.config)?;
    let settings = config.webtools.clone().unwrap_or_default();
    crate::browser::check_allow(&settings.allow)?;
    // One browser loads every page, the one the method names: never the other (ADR 0025).
    let method = config.method.map_or_else(Method::default, |m| m.0);
    // Only ssoxy's own browser needs one installed: the extension's loads the pages, so `kind`
    // goes unused there.
    let kind = match method {
        Method::Extension => b.browser.unwrap_or(BrowserKind::Chrome),
        Method::Cookies | Method::Capture => pick(b.browser, &config)?,
    };
    let (via, cookies): (Via, Option<Arc<dyn CookieSource>>) = match method {
        Method::Extension => {
            ssoxy_extension::use_browser(extension_browser(b.browser, &config)?);
            (Via::User, None)
        }
        Method::Cookies => {
            let src = ssoxy_cookies::SourceArgs {
                // Unread: each read names its own target.
                target: Url::parse("about:blank")?,
                browser: config.browser.map_or(AnyBrowser::Chromium(kind), |b| b.0),
                profile: None,
            };
            (
                Via::Own,
                Some(Arc::new(ssoxy_cookies::RookieSource::new(src))),
            )
        }
        Method::Capture => (Via::Own, Some(Arc::new(Capture(kind)))),
    };
    let browser = Browser::new(kind, settings.lang, via);
    if via == Via::User {
        browser.act_through(Arc::new(crate::act::extension::NativeHost));
    }
    let web = Web::new(
        browser.clone(),
        Sites::load(&catalog(&paths))?,
        &settings.allow,
    )
    .showing_challenges(b.show_challenges)
    .saving_allow(Arc::new(save_allow));
    let web = match cookies {
        Some(source) => web.with_cookies(source),
        None => web,
    };
    let web = match method {
        Method::Capture => web.with_method("capture"),
        Method::Cookies => web.with_method("cookies"),
        Method::Extension => web.with_method("extension"),
    };
    Ok((web, browser))
}

/// The capture method as the source of the user's cookies for any site: it copies the request for
/// the page asked for out of DevTools in their browser, `kind`.
struct Capture(BrowserKind);

impl Capture {
    fn at(&self, url: &Url) -> ssoxy_capture::CaptureSource {
        let opts = ssoxy_capture::CaptureOptions {
            browser: self.0,
            capture_url: url.clone(),
            timeout: 30,
            launch: false,
            user_data_dir: None,
        };
        ssoxy_capture::CaptureSource::new(opts, None)
    }
}

impl CookieSource for Capture {
    fn load(&self, target: &Url) -> Result<Found> {
        self.at(target).load(target)
    }

    fn sign_in(&self) -> ssoxy_core::expiry::login::SignIn {
        self.at(&Url::parse("about:blank").expect("a valid URL"))
            .sign_in()
    }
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

/// The browser whose extension loads the pages: `--browser`, else the config file's `browser` when
/// the extension runs in it, else none, for the one that is connected. Never the first installed.
fn extension_browser(
    flag: Option<BrowserKind>,
    config: &Config,
) -> Result<Option<ssoxy_extension::HostBrowser>> {
    use ssoxy_extension::HostBrowser;
    let Some(kind) = flag else {
        return Ok(match config.browser.map(|b| b.0) {
            Some(AnyBrowser::Chromium(kind)) => HostBrowser::of(kind),
            _ => None,
        });
    };
    let names: Vec<_> = HostBrowser::value_variants()
        .iter()
        .filter_map(|b| Some(b.to_possible_value()?.get_name().to_owned()))
        .collect();
    HostBrowser::of(kind).map(Some).with_context(|| {
        format!(
            "the ssoxy extension doesn't run in {}: pass --browser with one of {}, or set \
             another \"method\" in the config file",
            kind.name(),
            names.join(", ")
        )
    })
}

/// `--browser`, else the config file's `browser` when it is Chromium-based, else the first
/// Chromium-based browser installed.
fn pick(flag: Option<BrowserKind>, config: &Config) -> Result<BrowserKind> {
    if let Some(b) = flag {
        return Ok(b);
    }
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

    #[test]
    fn the_extension_loads_pages_in_the_browser_given_if_it_runs_there() {
        use ssoxy_extension::HostBrowser;
        let config = |b: Option<AnyBrowser>| {
            let mut c = Config::default();
            c.browser = b.map(ssoxy_core::settings::Choice);
            c
        };
        let none = config(None);
        assert_eq!(extension_browser(None, &none).unwrap(), None);
        let brave = Some(BrowserKind::Brave);
        assert_eq!(
            extension_browser(brave, &none).unwrap(),
            Some(HostBrowser::Brave)
        );
        let e = extension_browser(Some(BrowserKind::Vivaldi), &none).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("the ssoxy extension doesn't run in Vivaldi"),
            "{e}"
        );
        let edge = config(Some(AnyBrowser::Chromium(BrowserKind::Edge)));
        assert_eq!(
            extension_browser(None, &edge).unwrap(),
            Some(HostBrowser::Edge)
        );
        assert_eq!(
            extension_browser(brave, &edge).unwrap(),
            Some(HostBrowser::Brave)
        );
        // The config's Firefox is for the cookies method.
        let firefox = config(Some(AnyBrowser::Firefox));
        assert_eq!(extension_browser(None, &firefox).unwrap(), None);
    }

    #[test]
    fn check_takes_the_sites_with_a_case_and_names_the_ones_that_have_none() {
        let sites = Sites::built_in().unwrap();
        let all = chosen(&sites, &[]).unwrap();
        // Every built-in site that searches has a case; one with only actions has none.
        assert_eq!(all.len(), sites.iter().filter(|s| s.kind.is_some()).count());
        let ids = |names: &[&str]| -> Result<Vec<String>> {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            Ok(chosen(&sites, &names)?
                .iter()
                .map(|s| s.id.clone())
                .collect())
        };
        // Once each, in the order asked.
        assert_eq!(ids(&["kabum", "bing", "kabum"]).unwrap(), ["kabum", "bing"]);
        let e = ids(&["nope"]).unwrap_err().to_string();
        assert!(
            e.starts_with("no catalog entry `nope`: use google, bing,"),
            "{e}"
        );
        let e = ids(&["gog"]).unwrap_err().to_string();
        assert!(e.starts_with("`gog` has no `test`"), "{e}");
        let mine = Sites::parse(
            r#"{"sites": [{"id": "mine", "name": "Mine", "kind": "site",
                "url": "https://mine.test/?q={query}", "items": "li", "fields": {"title": "a"}}]}"#,
        )
        .unwrap();
        assert!(chosen(&mine, &[]).unwrap().is_empty());
        let e = chosen(&mine, &["mine".into()]).unwrap_err().to_string();
        assert!(
            e.starts_with("`mine` has no `test` in its definition"),
            "{e}"
        );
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
