//! `ssoxy web`: web search, pages as Markdown, and product and cashback search for agents, all
//! loaded by the user's own browser. `mcp` serves them to an MCP host; the other commands run one
//! from the shell.
use crate::browser::{Browser, Scope, Shoot, ShotFormat, Theme, Via};
use crate::check::{Checked, Env, Results, Run};
use crate::download::{Dest, Downloads};
use crate::draft;
use crate::failure::{Code, Failure};
use crate::items::Detail;
use crate::markdown::Extract;
use crate::mcp::{self, Server};
use crate::printable;
use crate::sites::{MAX_FILE, Site, Sites};
use crate::tools::actions::{Acting, Actions, Ran, ask_in_dialog};
use crate::tools::{Answer, Sort, Web, netted, netted_lines};
use anyhow::{Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use rmcp::ServiceExt;
use ssoxy_core::ask::Ask;
use ssoxy_core::config::{Browser as AnyBrowser, BrowserKind};
use ssoxy_core::cookie::{CookieSource, Found};
use ssoxy_core::notify::Notify;
use ssoxy_core::output::Json;
use ssoxy_core::settings::{Config, Method, Paths};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

/// `ssoxy web`'s subcommands. Each search is the MCP tool `search_<name>` and takes the tool's
/// arguments as flags (ADR 0037).
#[derive(Subcommand, Debug)]
pub enum Command {
    /// `ssoxy mcp` with no site: the MCP server, not a subcommand of `web`.
    #[command(skip)]
    Mcp(BrowserArgs),
    /// Search the web.
    Search {
        query: String,
        /// An engine's id in the catalog (`ssoxy web catalog list`). Without it, the first default
        /// engine ssoxy can use now.
        #[arg(long)]
        engine: Option<String>,
        /// The results page, from 1.
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[command(flatten)]
        out: Out,
    },
    /// Print a page as Markdown, or a JSON or text response as its body.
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
        /// Print the account and delivery blocks too, which ssoxy leaves out on Amazon.com.br,
        /// AliExpress, Mercado Livre and Google, and on sites whose file marks them `private`.
        #[arg(long)]
        show_private: bool,
        #[command(flatten)]
        out: Out,
    },
    /// Save a file to disk by ssoxy's own request, with no tab or download in your browser.
    ///
    /// With your session on a site in `allow`, without it elsewhere. The file is never opened or
    /// run.
    Download {
        url: String,
        /// A new file, or a folder to put it in [default: the current folder]. In a folder, the
        /// file takes the last part of URL as its name, as `curl -O` does. No file is ever written
        /// over.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
    /// Tell how a page can be read, by its structure: the requests it makes, the shape of the
    /// JSON it carries, the names of its cookies and what CSS selectors match, never a value.
    /// For finding where a site's data comes from before writing its catalog entry. Needs the
    /// extension: the page loads in your browser.
    Probe {
        url: String,
        /// A CSS selector to try on the page's HTML: how many elements match, and the tag and
        /// attribute names of the first. Repeatable, at most 10. Structural only (tags, #ids,
        /// .classes, `[attr]` being there, combinators, :not() :is() :where() :has(),
        /// :nth-child()): one that tests a text or a value would tell it, a guess at a time.
        #[arg(long = "select")]
        selects: Vec<String>,
        /// A URL path, such as `/api/v4/search`: the shape of what the page's own request to a
        /// path ending with it answers, as JSON, never a value. ssoxy calls that request again
        /// in the page, once, with your session, as a `page_request` of a catalog entry does: a
        /// `GET`, which a page that changes something on a `GET` would do again.
        #[arg(long)]
        request: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// Save a picture of a page, or of one element of it, as a PNG or a JPEG, or an `<svg>`
    /// element of it as an SVG, taken in a browser that ssoxy starts without a window, with your
    /// session only where a page of a host in `allow` asks you to sign in (or answers 401 or 403,
    /// except under `capture`).
    Screenshot {
        url: String,
        /// Where to save it: a file that ends in `.png`, `.jpg`, or `.svg` for the `<svg>`
        /// element that `--selector` names.
        #[arg(long)]
        output: std::path::PathBuf,
        #[command(flatten)]
        look: Look,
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
        /// Price each result after the best cashback or points program pays back at its store,
        /// from the cashback site: one more page load per seller, at most 6. `--sort price` then
        /// sorts by that price.
        #[arg(long)]
        cashback: bool,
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
        /// The most places from each source: with `--sort price`, its cheapest.
        #[arg(long, default_value_t = mcp::PER_SITE)]
        per_source: usize,
        /// How many places, from the first, to open on their own page for their address and
        /// every provider's offer: one more page load each. 0 for none.
        #[arg(long, default_value_t = mcp::OFFERS)]
        offers: usize,
        /// Price each result after the best cashback or points program pays back at the provider of each offer that `--offers` read,
        /// and of a place whose site names who sells it, from the cashback site: one more page
        /// load per seller, at most 6. The places keep their order.
        #[arg(long)]
        cashback: bool,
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
        /// The most flights from each source: with `--sort price`, its cheapest before cashback.
        #[arg(long, default_value_t = mcp::PER_SITE)]
        per_source: usize,
        /// Price each result after the best cashback or points program pays back at who sells it (the airline when the site names no one else),
        /// from the cashback site: one more page load per seller, at most 6. `--sort price` then
        /// sorts by that price.
        #[arg(long)]
        cashback: bool,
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
        /// Add what each program paid over the last 30 days, its usual and best rate: one more
        /// page load, and the site may show it only to a signed-in visitor.
        #[arg(long)]
        history: bool,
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
    /// activate coupons, turn on cashback at a store.
    Actions {
        #[command(subcommand)]
        command: ActionsCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum CatalogCommand {
    /// List the entries: the built-in ones and yours, with what each searches and where it comes
    /// from.
    List {
        #[command(flatten)]
        json: Json,
    },
    /// Add an entry file to your catalog, from a file or an https URL, after checking it. See
    /// https://ssoxy.felipecrs.com/web/sites/ for the format.
    Add {
        /// A path, or an https URL such as a file's raw link on GitHub.
        file: String,
        /// Replace a file of the same name in the catalog.
        #[arg(long)]
        force: bool,
        /// Add it without asking: its entries load the hosts they list, and its actions can act on
        /// them, once you confirm a run. Your session only goes to a host in `allow`.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        json: Json,
    },
    /// Run each entry's test case for real, in your own browser, and say which entries work, which
    /// are broken and which need you. Try it first when a search comes back empty. It loads one
    /// page per entry, one entry at a time, and only the way the config picks: never another.
    /// Exit code: 0 every entry works, 1 one is broken, 3 none is broken but some need you (a
    /// sign-in, allowing the site in the extension, a captcha), 70 ssoxy itself failed, 130
    /// Ctrl-C. With --report: 0 it printed a report, 3 the entry needs you, 4 it works, so a
    /// script files an issue only after a 0. See https://ssoxy.felipecrs.com/web/check/.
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
        /// Run each case against the page `web catalog new` saved for the entry, in the
        /// `fixtures` folder of your catalog, with no browser and no network. Without entries,
        /// every one of yours that has a saved page.
        #[arg(long, conflicts_with_all = ["report", "write_status"])]
        saved: bool,
        #[command(flatten)]
        out: Out,
    },
    /// Draft an entry for a site that isn't in the catalog, from a results page of it. Search for
    /// something on the site, then pass the address of the page and the words you searched for:
    /// ssoxy loads it in your browser, finds where the results are (schema.org data, the elements
    /// the page repeats, the JSON in its scripts, or the request it makes), writes an entry that
    /// reads them with a test case, and a saved page to check it by with `catalog check --saved`.
    /// It saves nothing before you say yes, asks again before it replaces a file (`--yes` never
    /// does), and says what it could not draft. The saved page keeps only the first ten results, cut to what the draft reads: read
    /// it before sharing it. See https://ssoxy.felipecrs.com/web/new/.
    New {
        /// The address of a results page of the site, for the text you searched for.
        url: String,
        /// The text you searched for there, which becomes `{query}` in the address.
        #[arg(long)]
        query: String,
        /// The entry's id, and its file's name. Default: from the site's name.
        #[arg(long)]
        id: Option<String>,
        /// Print the draft, and save nothing.
        #[arg(long)]
        dry_run: bool,
        /// Save it without asking. It still refuses to replace a file: remove it first.
        #[arg(long, conflicts_with = "dry_run")]
        yes: bool,
        #[command(flatten)]
        out: Out,
    },
}

#[derive(Subcommand, Debug)]
pub enum ActionsCommand {
    /// Every entry's actions, or what an entry's actions could be done to now.
    List {
        /// A catalog entry with actions, such as mercadolivre or meliuz. Without it, every action, and no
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
    /// Where ssoxy gets your session to load pages: `extension` loads them in your own browser,
    /// which holds the session, and `cookies` and `capture` copy it into a browser of ssoxy's own,
    /// as `extension` does with `--render`. Default: `web.method` in the ssoxy config file, else
    /// `method`, else `extension`.
    #[arg(long, value_enum)]
    method: Option<Method>,
    /// The browser your session is in: the cookie store `cookies` reads, the browser `capture`
    /// drives, or, under `extension`, the one whose extension is asked, when it runs in more than
    /// one. Default: `web.browser` in the ssoxy config file, else `browser`; under
    /// `cookies` and `capture`, else the first Chromium-based browser that is installed.
    #[arg(long, value_enum)]
    browser: Option<BrowserKind>,
    /// The browser ssoxy starts, without a window, to load the pages under `cookies` and
    /// `capture`, with your session copied in: read it from Chrome and load pages in Brave, where
    /// your organization's policy stops ssoxy from starting Chrome. Under `extension` it makes
    /// ssoxy start one too, and read your session through the extension, for the sites you allowed
    /// there, instead of your own browser loading the pages. Default: `web.render` in the ssoxy
    /// config file; else, under `cookies` and `capture`, the browser the session is in when it is
    /// Chromium-based, else the first Chromium-based browser that is installed; under `extension`,
    /// your own browser.
    /// `SSOXY_BROWSER_PATH`, when set, is the executable whichever browser this names.
    #[arg(long, value_enum)]
    render: Option<BrowserKind>,
    /// The overlay card, such as the one saying a page needs you. `auto` turns it off when `CI` is
    /// set or there is no desktop (and `never` leaves only the line on stderr).
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    notify: Notify,
    /// Dialogs, such as the one that confirms an action when the MCP host can't ask. `auto` turns
    /// them off when `CI` is set. With them and `--notify` off, and no terminal, nobody can be
    /// asked to answer a captcha, a sign-in or a consent page that stops a page in your own
    /// browser: the command then stops with `needs_user`. Otherwise its tab comes to the front, ssoxy says which site
    /// and what to do, and waits up to 5 minutes for you. ssoxy never answers one, and never
    /// looks for another way.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    ask: Ask,
}

#[derive(Args, Debug)]
pub struct Out {
    #[command(flatten)]
    browser: BrowserArgs,
    #[command(flatten)]
    json: Json,
}

/// What a picture is of and how it is drawn: the options of `screenshot` that become a [`Shoot`].
#[derive(Args, Debug)]
pub struct Look {
    /// A CSS selector: the picture is of the first element it matches (a chart, a panel, a
    /// form), and ssoxy waits for one to show. Without it, the page.
    #[arg(long)]
    selector: Option<String>,
    /// The whole page from its top, up to 6000 pixels, in place of the part a window shows.
    #[arg(long)]
    full_page: bool,
    /// The window's width in pixels, 200 to 3840: 375 for a phone.
    #[arg(long, default_value_t = Shoot::default().width)]
    width: u32,
    /// The window's height in pixels, 200 to 3840.
    #[arg(long, default_value_t = Shoot::default().height)]
    height: u32,
    /// The page's colour scheme. A page with no style for it is unchanged. Without it, the
    /// browser's own scheme.
    #[arg(long, value_enum)]
    theme: Option<Theme>,
    /// Show the account and delivery blocks, which are blank on Amazon.com.br, AliExpress,
    /// Mercado Livre and Google, and on sites whose file marks them `private`.
    #[arg(long)]
    show_private: bool,
}

impl Look {
    /// The request for a picture in `format`, which goes to a file.
    fn shoot(self, format: ShotFormat) -> Shoot {
        Shoot {
            selector: self.selector,
            full_page: self.full_page,
            format,
            file: true,
            width: self.width,
            height: self.height,
            theme: self.theme,
            show_private: self.show_private,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ExtractArg {
    Auto,
    Page,
}

impl Command {
    /// What `ssoxy mcp` with no site runs: the MCP server, with the flags `ssoxy web` takes.
    pub fn mcp(
        method: Option<Method>,
        browser: Option<BrowserKind>,
        render: Option<BrowserKind>,
        notify: Notify,
        ask: Ask,
    ) -> Command {
        Command::Mcp(BrowserArgs {
            method,
            browser,
            render,
            notify,
            ask,
        })
    }

    /// Its words as `ssoxy` is typed, such as `web search`: what the local log calls it.
    pub fn words(&self) -> &'static str {
        match self {
            Command::Mcp(_) => "mcp",
            Command::Search { .. } => "web search",
            Command::Fetch { .. } => "web fetch",
            Command::Download { .. } => "web download",
            Command::Probe { .. } => "web probe",
            Command::Screenshot { .. } => "web screenshot",
            Command::Products { .. } => "web products",
            Command::Stays { .. } => "web stays",
            Command::Flights { .. } => "web flights",
            Command::Promos { .. } => "web promos",
            Command::Website { .. } => "web website",
            Command::Cashback { .. } => "web cashback",
            Command::Catalog { command } => match command {
                CatalogCommand::List { .. } => "web catalog list",
                CatalogCommand::Add { .. } => "web catalog add",
                CatalogCommand::Check { .. } => "web catalog check",
                CatalogCommand::New { .. } => "web catalog new",
            },
            Command::Actions { command } => match command {
                ActionsCommand::List { .. } => "web actions list",
                ActionsCommand::Notify { .. } => "web actions notify",
                ActionsCommand::Run { .. } => "web actions run",
            },
        }
    }

    /// The host of the one page the command is asked to load, for the local log: none for a
    /// search, which loads the engine's.
    pub fn host(&self) -> Option<String> {
        let address = match self {
            Command::Fetch { url, .. }
            | Command::Download { url, .. }
            | Command::Probe { url, .. }
            | Command::Screenshot { url, .. }
            | Command::Catalog {
                command: CatalogCommand::New { url, .. },
            } => url,
            // A domain or URL, or the id of a catalog entry, which names no host.
            Command::Website { website, .. } if website.contains(['.', ':']) => website,
            _ => return None,
        };
        let url = Url::parse(address).or_else(|_| Url::parse(&format!("https://{address}")));
        url.ok()?.host_str().map(str::to_owned)
    }

    /// How the command was told to notify: for the relay that stands in front of `ssoxy mcp`.
    pub fn notify(&self) -> Notify {
        match self {
            Command::Mcp(b) => b.notify,
            _ => Notify::Auto,
        }
    }

    /// Whether the command prints `--json`'s envelope.
    pub fn json(&self) -> Json {
        match self {
            Command::Mcp(_) => Json::default(),
            Command::Catalog { command } => match command {
                CatalogCommand::List { json } | CatalogCommand::Add { json, .. } => *json,
                CatalogCommand::Check { out, .. } | CatalogCommand::New { out, .. } => out.json,
            },
            Command::Search { out, .. }
            | Command::Fetch { out, .. }
            | Command::Download { out, .. }
            | Command::Probe { out, .. }
            | Command::Screenshot { out, .. }
            | Command::Products { out, .. }
            | Command::Stays { out, .. }
            | Command::Flights { out, .. }
            | Command::Promos { out, .. }
            | Command::Website { out, .. }
            | Command::Cashback { out, .. } => out.json,
            Command::Actions { command } => match command {
                ActionsCommand::List { out, .. }
                | ActionsCommand::Notify { out }
                | ActionsCommand::Run { out, .. } => out.json,
            },
        }
    }
}

/// Runs `command` and returns the exit code. An error is [`Failure::report`]ed by the caller,
/// which quotes pages and site files, escaped for the terminal.
pub fn run(command: Command) -> Result<u8> {
    dispatch(command)
}

fn dispatch(command: Command) -> Result<u8> {
    let rt = ssoxy_core::run::runtime()?;
    // On the heap: `block_on` keeps its future on the main thread's stack, and every command's
    // future is in this one. At 1 MB on Windows, a debug build overflowed it as the results grew
    // by a field.
    let done = rt.block_on(Box::pin(async_dispatch(command)));
    // The MCP server's read of stdin holds a thread until the host writes or closes it: waiting
    // for that thread would keep a run that Ctrl-C or SIGTERM stopped alive.
    rt.shutdown_background();
    done
}

/// Adds `host` to `allow` in the config file, which keeps its comments and layout.
fn save_allow(host: &str) -> Result<()> {
    let paths = Paths::get()?;
    let _lock = paths.lock()?;
    let began = std::time::Instant::now();
    let at = jiff::Timestamp::now();
    let saved = ssoxy_core::allow::save(&[host.to_owned()], &[]);
    // The local log says who allowed what, as `ssoxy allow add` does.
    let error = saved.is_err().then_some("other");
    let exit = error.map_or(0, |_| ssoxy_core::code::EXIT_FAILED);
    let line = ssoxy_core::log::Command {
        at,
        command: "allow add",
        host: None,
        hosts: vec![host.to_owned()],
        outcome: ssoxy_core::log::Outcome::of(exit, error),
        error,
        exit,
        duration_ms: began.elapsed().as_millis() as u64,
    };
    if let Err(e) = line.write(&ssoxy_core::log::path(&paths)) {
        ssoxy_core::eprintln!("ssoxy: could not write the log: {e:#}");
    }
    saved.map(|_| ())
}

async fn async_dispatch(command: Command) -> Result<u8> {
    if let Command::Catalog { command } = &command {
        match command {
            CatalogCommand::List { json } => return list(*json),
            CatalogCommand::Add {
                file,
                force,
                yes,
                json,
            } => return add(file, *force, *yes, *json).await,
            // Loads no page: the saved ones are read.
            CatalogCommand::Check {
                saved: true,
                entries,
                out,
                ..
            } => return check_saved(entries, out),
            // Loads pages: it goes on to the browser below.
            CatalogCommand::Check { .. } | CatalogCommand::New { .. } => {}
        }
    }
    // Starts no browser: ssoxy makes the request itself.
    if let Command::Download { url, output, out } = &command {
        let got = tokio::select! {
            got = download(url, output.clone(), out) => got,
            // Dropping the download deletes what it had written.
            code = stopped() => {
                let error = serde_json::json!({
                    "code": Code::Other,
                    "message": "stopped before it was done, by Ctrl-C or a termination signal",
                });
                ssoxy_core::output::emit_error(out.json, &error, &[]);
                return Ok(code);
            }
        };
        return got;
    }
    let args = match &command {
        Command::Mcp(b) => b,
        Command::Search { out, .. }
        | Command::Fetch { out, .. }
        | Command::Probe { out, .. }
        | Command::Screenshot { out, .. }
        | Command::Products { out, .. }
        | Command::Stays { out, .. }
        | Command::Flights { out, .. }
        | Command::Promos { out, .. }
        | Command::Website { out, .. }
        | Command::Cashback { out, .. }
        | Command::Catalog {
            command: CatalogCommand::Check { out, .. } | CatalogCommand::New { out, .. },
        } => &out.browser,
        Command::Actions { command } => match command {
            ActionsCommand::List { out, .. }
            | ActionsCommand::Notify { out }
            | ActionsCommand::Run { out, .. } => &out.browser,
        },
        Command::Catalog { .. } | Command::Download { .. } => unreachable!("handled above"),
    };
    let pictures = matches!(command, Command::Screenshot { .. } | Command::Mcp(_));
    let (web, browsers) = web(args, pictures)?;
    let json = command.json();
    // Ctrl-C or a SIGTERM ends the run as its end would. A kill can't be caught: the next run
    // deletes the profile it left (`browser::sweep`).
    let done = tokio::select! {
        done = Box::pin(serve(command, web)) => done,
        code = stopped() => {
            // A question still open, such as a capture's for the screen, closes as Not now.
            ssoxy_core::ask::close();
            // Under `--json` stdout still gets its one object, with the code the signal gives.
            let error = serde_json::json!({
                "code": Code::Other,
                "message": "stopped before it was done, by Ctrl-C or a termination signal",
            });
            ssoxy_core::output::emit_error(json, &error, &[]);
            Ok(code)
        }
    };
    // ssoxy's own browser quits and its profile goes, with the user's cookies copied into it, on
    // success and on error alike.
    for browser in browsers {
        browser.shutdown().await;
    }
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
        Command::Mcp(args) => {
            Box::pin(async move {
                // The host keeps stderr as the server's log: say how each page went there.
                (crate::tools::TRACE).store(true, std::sync::atomic::Ordering::Relaxed);
                let server = Server::new(web, acting()?).with_control(control(&args)?);
                let server = server.with_downloads(downloads(&args, false)?);
                let server = match api(&args) {
                    Ok(Some(api)) => server.with_api(api),
                    Ok(None) => server,
                    Err(e) => {
                        ssoxy_core::eprintln!("ssoxy web: the API tools are not served: {e:#}");
                        server
                    }
                };
                // Also on Ctrl-C or SIGTERM, which drop this future.
                let _tasks = server.until_end();
                let running = match server.serve(rmcp::transport::stdio()).await {
                    // stdin closed before a request that begins a session, as for the server a
                    // relay swapped in and its host then never spoke to (ADR 0084): an end.
                    Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => return Ok(0),
                    running => running.context("starting the MCP server")?,
                };
                running.waiting().await?;
                Ok(0)
            })
            .await
        }
        Command::Search {
            query,
            engine,
            page,
            out,
        } => {
            Box::pin(async move {
                let got = Box::pin(web.search(&query, engine.as_deref(), page.max(1))).await?;
                answer(&out, &got)
            })
            .await
        }
        Command::Fetch {
            url,
            extract,
            start_index,
            max_length,
            show_private,
            out,
        } => {
            Box::pin(async move {
                let extract = match extract {
                    ExtractArg::Auto => Extract::Auto,
                    ExtractArg::Page => Extract::Page,
                };
                let got = web.fetch_showing(&url, extract, start_index, max_length, show_private);
                let got = Box::pin(got).await?;
                answer(&out, &got)
            })
            .await
        }
        Command::Probe {
            url,
            selects,
            request,
            out,
        } => {
            Box::pin(async move {
                let got = Box::pin(web.probe(&url, &selects, request.as_deref())).await?;
                answer(&out, &got)
            })
            .await
        }
        Command::Download { .. } => unreachable!("handled in async_dispatch"),
        Command::Screenshot {
            url,
            output,
            look,
            out,
        } => {
            Box::pin(async move {
                // The file's ending says the format, and a wrong one fails before a page loads.
                let ending = output.extension().and_then(|e| e.to_str());
                let format = match ending.map(str::to_ascii_lowercase).as_deref() {
                    Some("png") => ShotFormat::Png,
                    Some("jpg" | "jpeg") => ShotFormat::Jpeg,
                    Some("svg") => ShotFormat::Svg,
                    _ => {
                        return Err(Failure::new(
                            Code::InvalidInput,
                            format!("`{}` must end in .png, .jpg or .svg", output.display()),
                        )
                        .into());
                    }
                };
                // Nor does a folder that is not there cost a page's load.
                let folder = output.parent().filter(|p| !p.as_os_str().is_empty());
                if let Some(folder) = folder.filter(|p| !p.is_dir()) {
                    return Err(Failure::new(
                        Code::InvalidInput,
                        format!("`{}` is not a folder", folder.display()),
                    )
                    .into());
                }
                let mut got = Box::pin(web.screenshot(&url, look.shoot(format))).await?;
                std::fs::write(&output, &got.image)
                    .with_context(|| format!("saving the picture to {}", output.display()))?;
                got.path = Some(output.display().to_string());
                answer(&out, &got)
            })
            .await
        }
        Command::Products {
            query,
            sources,
            sort,
            per_source,
            detail,
            cashback,
            out,
        } => {
            Box::pin(async move {
                let got = Box::pin(web.shop_at(
                    &query,
                    &sources,
                    sort,
                    per_source.max(1),
                    cashback,
                    detail,
                ))
                .await?;
                answer(&out, &got)
            })
            .await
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
            cashback,
            out,
        } => {
            Box::pin(async move {
                let trip = crate::tools::trip(&checkin, &checkout, adults.unwrap_or(mcp::ADULTS))?;
                let mut got = Box::pin(web.stays(
                    &place,
                    &trip,
                    adults.is_some(),
                    &sources,
                    sort,
                    per_source.max(1),
                    offers,
                ))
                .await?;
                if cashback {
                    Box::pin(web.stays_cashback(&mut got)).await;
                }
                answer(&out, &got)
            })
            .await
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
            cashback,
            out,
        } => {
            Box::pin(async move {
                let journey = crate::tools::journey(
                    &from,
                    &to,
                    &depart,
                    ret.as_deref(),
                    adults.unwrap_or(1),
                )?;
                let mut got = Box::pin(web.flights(
                    &journey,
                    adults.is_some(),
                    &sources,
                    sort,
                    per_source.max(1),
                ))
                .await?;
                if cashback {
                    Box::pin(web.flights_cashback(&mut got, sort)).await;
                }
                answer(&out, &got)
            })
            .await
        }
        Command::Promos {
            program,
            sources,
            out,
        } => {
            Box::pin(async move {
                let got = Box::pin(web.promos(program.as_deref(), &sources)).await?;
                answer(&out, &got)
            })
            .await
        }
        Command::Website {
            website,
            query,
            page,
            out,
        } => {
            let got = Box::pin(web.search_site(&website, &query, page.max(1))).await?;
            answer(&out, &got)
        }
        Command::Cashback {
            store,
            history,
            out,
        } => {
            Box::pin(async move {
                let got = Box::pin(web.cashback(&store, history)).await?;
                answer(&out, &got)
            })
            .await
        }
        Command::Catalog {
            command:
                CatalogCommand::Check {
                    entries,
                    report,
                    write_status,
                    saved: _,
                    out,
                },
        } => {
            Box::pin(async move {
                // Nobody is asked to answer a page here: an entry that needs the user is its result.
                let web = web.attended(false).only_as_configured();
                Box::pin(check(&web, &entries, report, write_status.as_deref(), &out)).await
            })
            .await
        }
        Command::Catalog {
            command:
                CatalogCommand::New {
                    url,
                    query,
                    id,
                    dry_run,
                    yes,
                    out,
                },
        } => {
            Box::pin(async move {
                Box::pin(new_entry(
                    &web,
                    &url,
                    &query,
                    id.as_deref(),
                    dry_run,
                    yes,
                    &out,
                ))
                .await
            })
            .await
        }
        Command::Actions { command } => Box::pin(actions(command, web)).await,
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
            ssoxy_core::bail_usage!("no catalog entry `{id}`: use {}", known.join(", "));
        };
        if site.test.is_none() && !site.tools.is_empty() {
            ssoxy_core::bail_usage!(
                "`{id}` has API tools, which `check` doesn't run: they read your account. Call one \
                 through `ssoxy mcp`: https://ssoxy.felipecrs.com/web/api-tools/"
            );
        }
        if site.test.is_none() {
            ssoxy_core::bail_usage!(
                "`{id}` has no `test` in its definition: see https://ssoxy.felipecrs.com/web/sites/"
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
        ssoxy_core::bail_usage!(
            "`{}` is defined in your own catalog folder: a report is for the built-in entries. \
             Fix your file, or remove it to check the built-in one",
            own.id
        );
    }
    if report && chosen.len() != 1 {
        ssoxy_core::bail_usage!(
            "--report takes one entry: `ssoxy web catalog check <entry> --report`"
        );
    }
    if let Some(failure) = web.browser_problem().await {
        return Err(failure.into());
    }
    let (mut done, text) = (Vec::<Checked>::new(), !out.json.json && !report);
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
    } else if out.json.json {
        show(out, run.exit_code() == 0, &run, "", &[]);
    } else {
        println!("{}", run.summary());
        for line in run.todo() {
            println!("{}", printable(&line));
        }
    }
    Ok(run.exit_code())
}

/// `ssoxy web catalog check --saved`: each chosen entry's case, run against the page saved for it.
fn check_saved(ids: &[String], out: &Out) -> Result<u8> {
    let dir = catalog(&Paths::get()?);
    let sites = Sites::load(&dir)?;
    let saved =
        |id: &str| std::fs::read_to_string(dir.join("fixtures").join(format!("{id}.html"))).ok();
    let chosen: Vec<&Site> = match ids.is_empty() {
        true => sites
            .iter()
            .filter(|s| s.source.is_some() && s.test.is_some() && saved(&s.id).is_some())
            .collect(),
        false => chosen(&sites, ids)?,
    };
    if chosen.is_empty() {
        ssoxy_core::bail_usage!(
            "no entry of yours has a saved page in {}: `ssoxy web catalog new` saves one",
            dir.join("fixtures").display()
        );
    }
    let mut done = Vec::<Checked>::new();
    for site in chosen {
        let Some(html) = saved(&site.id) else {
            ssoxy_core::bail_usage!(
                "`{}` has no saved page: {} is where `ssoxy web catalog new` saves it",
                site.id,
                dir.join("fixtures")
                    .join(format!("{}.html", site.id))
                    .display()
            );
        };
        let got = crate::tools::saved(site, &html)?;
        if !out.json.json {
            println!("{}", printable(&got.line()));
        }
        done.push(got);
    }
    let run = Run::new(Env::here("saved page", None, Default::default()), done);
    if out.json.json {
        show(out, run.exit_code() == 0, &run, "", &[]);
    } else {
        println!("{}", run.summary());
        for line in run.todo() {
            println!("{}", printable(&line));
        }
    }
    Ok(run.exit_code())
}

/// `ssoxy web catalog new`: the draft of an entry, shown, and saved in the user's catalog once
/// they say yes (or `yes`). A file that is there is replaced only when the user says so at a
/// terminal: `yes` never replaces one.
async fn new_entry(
    web: &Web<Browser>,
    url: &str,
    query: &str,
    id: Option<&str>,
    dry_run: bool,
    yes: bool,
    out: &Out,
) -> Result<u8> {
    use std::io::IsTerminal as _;
    let tty = std::io::stdin().is_terminal();
    let dir = catalog(&Paths::get()?);
    // What can stop the save is known before a page loads.
    if !dry_run
        && let Some(host) = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
    {
        let id = id.map_or_else(|| draft::names(&host).id, str::to_owned);
        ready(&dir, &id, yes, tty)?;
    }
    let mut got = web.draft(url, query, id).await?;
    if dry_run {
        let page = match &got.saved_page {
            Some(html) => {
                let lines: Vec<&str> = html.lines().collect();
                let more = lines.len().saturating_sub(DRY_RUN_LINES);
                let tail = if more > 0 {
                    format!("\n… {more} more lines")
                } else {
                    String::new()
                };
                format!(
                    "\nThe saved page ({} bytes):\n{}{tail}\n",
                    html.len(),
                    lines[..lines.len().min(DRY_RUN_LINES)].join("\n")
                )
            }
            None => String::new(),
        };
        let text = format!("{}{}{}", got.draft, todo_lines(&got.could_not), page);
        show(out, true, &got, &text, &got.warnings);
        return Ok(0);
    }
    if !yes {
        eprintln!("{}", printable(&got.draft));
        for line in todo_lines(&got.could_not).lines() {
            eprintln!("{}", printable(line));
        }
        match &got.saved_page {
            Some(_) => eprintln!(
                "\nThe saved page ({} bytes) keeps the first {} results, cut to what the draft reads. \
                 Read it before you share it: a page can show your name or your location.",
                got.saved_page_bytes.unwrap_or(0),
                draft::KEPT
            ),
            None => eprintln!("\nThere is no saved page for it."),
        }
    }
    let mut ask = |question: &str| -> Result<bool> {
        eprint!("{question} [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
    };
    save(&dir, &mut got, yes, tty, &mut ask)?;
    // The saved page is on disk now: the answer says where, not what is in it.
    got.saved_page = None;
    let written = got.written.as_ref().expect("saved");
    let text = format!(
        "Saved {}{}\n{}Next: `ssoxy web catalog check {}`{}",
        written.entry,
        written
            .saved_page
            .as_ref()
            .map_or(String::new(), |p| format!(" and {p}")),
        todo_lines(&got.could_not),
        got.id,
        match &written.saved_page {
            Some(_) => format!(
                ", or `ssoxy web catalog check {} --saved` with no browser",
                got.id
            ),
            None => String::new(),
        }
    );
    show(out, true, &got, &text, &got.warnings);
    Ok(0)
}

/// How many lines of the saved page `--dry-run` prints.
const DRY_RUN_LINES: usize = 60;

/// Whether the entry `id` can be saved in `dir`: with `yes`, none of its files may be there (it
/// never replaces one), and without it there must be a terminal to ask at.
fn ready(dir: &std::path::Path, id: &str, yes: bool, tty: bool) -> Result<()> {
    if yes {
        let files = [
            dir.join(format!("{id}.jsonc")),
            dir.join("fixtures").join(format!("{id}.html")),
        ];
        if let Some(p) = files.iter().find(|p| p.exists()) {
            let f = Failure::new(
                Code::InvalidInput,
                format!(
                    "{} is there already: --yes doesn't replace a file",
                    p.display()
                ),
            )
            .agent("Remove the file, or pick another id with `--id`.");
            return Err(f.into());
        }
    } else if !tty {
        return Err(Failure::new(
            Code::Declined,
            "not saved: pass --yes to save it without a terminal to ask in, or --dry-run to print it",
        )
        .into());
    }
    Ok(())
}

/// Writes the draft's saved page and then its entry in `dir`, after `ask` says yes to saving
/// them, and to replacing a file that is there (`yes` skips the first question and never
/// replaces). A file is created, never opened over one that appeared meanwhile, and a saved page
/// made here goes again when the entry can't be written: no entry is left whose case has no page.
pub(crate) fn save(
    dir: &std::path::Path,
    got: &mut crate::tools::Drafted,
    yes: bool,
    tty: bool,
    ask: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<()> {
    ready(dir, &got.id, yes, tty)?;
    let entry = dir.join(format!("{}.jsonc", got.id));
    let fixture = got
        .saved_page
        .as_ref()
        .map(|_| dir.join("fixtures").join(format!("{}.html", got.id)));
    let files: Vec<&std::path::PathBuf> = [Some(&entry), fixture.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    let there: Vec<&std::path::PathBuf> = files.iter().copied().filter(|p| p.exists()).collect();
    let declined = |why: &str| -> anyhow::Error { Failure::new(Code::Declined, why).into() };
    if !yes {
        let names: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
        if !ask(&format!("Save {}?", names.join(" and ")))? {
            return Err(declined("not saved: you didn't say yes"));
        }
        if !there.is_empty() {
            let names: Vec<String> = there.iter().map(|p| p.display().to_string()).collect();
            if !ask(&format!(
                "{} is there already. Replace it?",
                names.join(" and ")
            ))? {
                return Err(declined("not saved: you didn't say replace"));
            }
        }
    }
    std::fs::create_dir_all(dir.join("fixtures"))
        .with_context(|| format!("creating {}", dir.display()))?;
    let write = |path: &std::path::Path, text: &str| -> Result<()> {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        match path.exists() {
            true => options.truncate(true),
            false => options.create_new(true),
        };
        let mut file = options
            .open(path)
            .with_context(|| format!("writing {}", path.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    };
    let mut made: Vec<&std::path::PathBuf> = Vec::new();
    if let (Some(path), Some(html)) = (&fixture, &got.saved_page) {
        let new = !path.exists();
        write(path, html)?;
        if new {
            made.push(path);
        }
    }
    if let Err(e) = write(&entry, &got.draft) {
        for path in made {
            let _ = std::fs::remove_file(path);
        }
        return Err(e);
    }
    got.written = Some(crate::tools::Written {
        entry: entry.display().to_string(),
        saved_page: fixture.as_ref().map(|p| p.display().to_string()),
    });
    Ok(())
}

/// What the draft could not do, as lines to finish.
fn todo_lines(could_not: &[String]) -> String {
    match could_not.is_empty() {
        true => String::new(),
        false => {
            let lines: Vec<String> = could_not.iter().map(|l| format!("- {l}")).collect();
            format!("\nTo finish:\n{}\n", lines.join("\n"))
        }
    }
}

async fn actions(command: ActionsCommand, web: Web<Browser>) -> Result<u8> {
    match command {
        ActionsCommand::List {
            entry,
            action,
            params,
            out,
        } => {
            Box::pin(async move {
                let got = match entry {
                    None => web.catalog(None)?,
                    Some(entry) => {
                        let params = params.into_iter().collect();
                        Box::pin(web.list_actions(&entry, action.as_deref(), &params)).await?
                    }
                };
                show(&out, !got.partial(), &got, &listed(&got), &got.warnings);
                Ok(u8::from(got.partial()))
            })
            .await
        }
        ActionsCommand::Notify { out } => {
            Box::pin(async move {
                let (mut all, mut notes) = (Vec::new(), Vec::new());
                for a in web.catalog(None)?.actions {
                    if a.params.is_empty() {
                        let got =
                            Box::pin(web.list_actions(&a.site, Some(&a.action), &BTreeMap::new()))
                                .await?;
                        all.extend(got.actions);
                        notes.extend(got.warnings);
                    }
                }
                let got = Actions {
                    actions: all,
                    warnings: notes,
                };
                tell_new(&got);
                show(&out, !got.partial(), &got, &listed(&got), &got.warnings);
                Ok(u8::from(got.partial()))
            })
            .await
        }
        ActionsCommand::Run {
            entry,
            action,
            params,
            items,
            out,
        } => {
            Box::pin(async move {
                let params = params.into_iter().collect();
                let plan = Box::pin(web.plan_action(&entry, &action, &params, &items)).await?;
                let Some(confirmed) = Box::pin(confirm_here(&plan)).await? else {
                    let f = Failure::new(Code::Declined, "you didn't confirm, so nothing was done");
                    return Err(f.into());
                };
                // Nobody cancels it: Ctrl+C ends the process, and the log has each acting line.
                let stop = &crate::actions::CancellationToken::new();
                let ran = Box::pin(web.act(&plan, &acting()?, confirmed, None, stop)).await?;
                show(
                    &out,
                    ran.exit_code() == 0,
                    &ran,
                    &outcomes(&ran),
                    &ran.warnings,
                );
                Ok(ran.exit_code())
            })
            .await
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
        None => Err(Failure::new(
            Code::Declined,
            "no terminal and no dialog to confirm in, so nothing was done: run this in a \
             terminal, or turn dialogs on (--ask always)",
        )
        .into()),
    }
}

/// Notifies about open items that weren't open at the last check.
fn tell_new(got: &Actions) {
    let Ok(paths) = Paths::get() else { return };
    let path = paths.data.join("actions-seen.json");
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
    netted_lines(&out)
}

fn outcomes(ran: &Ran) -> String {
    use crate::actions::run::Outcome;
    let out = ran
        .results
        .iter()
        .map(|r| match &r.outcome {
            Outcome::Done { detail } => format!("- {}: done ({detail})", r.title),
            Outcome::NeedsUser { why, page, .. } => {
                format!("- {}: needs you: {why} ({page})", r.title)
            }
            Outcome::Failed { why } => format!("- {}: failed: {why}", r.title),
            Outcome::Unknown { why, page } => {
                format!("- {}: unknown: {why} ({page})", r.title)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    netted_lines(&out)
}

/// The API tools of the catalog (ADR 0076): each call is `ssoxy request`, with the session as
/// this run reads it. `None` where `request` can't be that: the `capture` method takes the screen.
fn api(b: &BrowserArgs) -> Result<Option<mcp::api::Api>> {
    let paths = Paths::get()?;
    let config = Config::load(&paths.config)?;
    let method = b.method.unwrap_or_else(|| config.web_method());
    if method == Method::Capture {
        ssoxy_core::eprintln!(
            "ssoxy web: the API tools need the `extension` or `cookies` method, not `capture`"
        );
        return Ok(None);
    }
    let allow = ssoxy_core::allow::Allow::of(&config)?;
    let named = allow.clone();
    let file = paths.config.clone();
    // Read at each call: the user can set a value while the host keeps this server.
    let settings = move || {
        let config = Config::load(&file).ok()?;
        Some(config.web.map(|w| w.settings).unwrap_or_default())
    };
    Ok(Some(mcp::api::Api::new(
        Arc::new(requests(b, &paths, &config, method)?),
        paths.config.display().to_string(),
        settings,
        move |host| allow.allows(host),
        move |host| named.lists(host),
    )))
}

/// The plans, pace and audit log of this process; the log is `log.jsonl` in ssoxy's data folder.
/// How the API tools and `request` send: `ssoxy request`, with the flags that say where the
/// session is.
fn requests(
    b: &BrowserArgs,
    paths: &Paths,
    config: &Config,
    method: Method,
) -> Result<crate::api::send::Spawn> {
    fn named<V: ValueEnum>(v: V) -> Option<String> {
        v.to_possible_value().map(|p| p.get_name().to_owned())
    }
    let browser = b.browser.or_else(|| match config.web_browser() {
        Some(AnyBrowser::Chromium(kind)) => Some(kind),
        _ => None,
    });
    let mut flags: Vec<String> = Vec::new();
    for (flag, value) in [
        ("--method", named(method)),
        ("--browser", browser.map(|b| b.id().to_owned())),
        ("--ask", named(b.ask)),
        ("--notify", named(b.notify)),
    ] {
        if let Some(value) = value {
            flags.extend([flag.to_owned(), value]);
        }
    }
    let exe = std::env::current_exe().context("finding ssoxy's own path")?;
    let config = paths.config.display().to_string();
    Ok(crate::api::send::Spawn::new(exe, config, flags))
}

/// What `status`, `request_access` and `read_log` work with (ADR 0093).
fn control(b: &BrowserArgs) -> Result<mcp::control::Control> {
    let paths = Paths::get()?;
    let config = Config::load(&paths.config)?;
    let method = b.method.unwrap_or_else(|| config.web_method());
    let attended = ssoxy_core::ask::attended() && b.ask != ssoxy_core::ask::Ask::Never;
    Ok(mcp::control::Control::new(
        paths.config,
        method,
        Arc::new(mcp::control::Desktop),
        attended,
    ))
}

fn acting() -> Result<Acting> {
    Ok(Acting::new(ssoxy_core::log::path(&Paths::get()?)))
}

/// The user's own catalog: the `catalog` folder next to ssoxy's config file.
pub(crate) fn catalog(paths: &Paths) -> std::path::PathBuf {
    paths.config.with_file_name("catalog")
}

/// What `web catalog add` answers (`data`).
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Added {
    /// The file it saved.
    pub path: String,
    /// The entries it defines.
    pub sites: Vec<AddedSite>,
}

/// One entry of [`Added`].
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct AddedSite {
    pub id: String,
    pub name: String,
    /// What it is for: a search engine, a store, a place to stay, or `actions`.
    pub kind: String,
}

/// What `web catalog list` answers (`data`).
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Listed {
    /// The built-in entries, then the user's.
    pub entries: Vec<ListedEntry>,
}

/// One entry of [`Listed`].
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct ListedEntry {
    pub id: String,
    pub name: String,
    /// What it is for: a search engine, a store, a place to stay, or `actions`.
    pub kind: String,
    /// The file of the user's catalog it comes from, none for a built-in entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Prints the catalog's entries: the built-in ones, then the user's.
fn list(json: Json) -> Result<u8> {
    let sites = Sites::load(&catalog(&Paths::get()?))?;
    let got = Listed {
        entries: sites.entries(),
    };
    let data = serde_json::to_value(&got)?;
    ssoxy_core::output::emit(json, true, &data, &[], &printable(&sites.listing()));
    Ok(0)
}

/// Saves the entry file at `source`, a path or an https URL, in the user's catalog, once the
/// user has seen which hosts its entries load with their session and said yes (or passed `yes`).
async fn add(source: &str, force: bool, yes: bool, json: Json) -> Result<u8> {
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
        ssoxy_core::bail_usage!("{source}: give an https URL or a path");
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
                "{source} loads these hosts, with your signed-in session in your browser if you \
                 allowed the site in the extension, and with cookies copied from it only for a \
                 host in your `allow` list:\n  {}",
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
                 confirm it. Their lists load them without asking you, in your browser if you \
                 allowed the site in the extension, and in ssoxy's own browser with your \
                 cookies only for a host in your `allow` list; what a list picks from a page \
                 goes back to your agent. A run you confirm copies your cookies for them into \
                 ssoxy's own browser when it meets a sign-in. The actions aren't built in to ssoxy, \
                 so nobody reviewed them: one can click any button on these hosts, including \
                 ones that pay with a saved card:\n  {}",
                acts.join("\n  ")
            );
        }
        let tools: Vec<String> = (sites.iter())
            .flat_map(|s| (s.tools.iter()).map(move |(name, t)| t.disclosure(s, name)))
            .collect();
        if !tools.is_empty() {
            eprintln!(
                "{source} adds API tools (ADR 0076): `ssoxy mcp` serves them once you allow \
                 the host they call by name (`ssoxy allow add <host>`), or allow it some other way \
                 and set what they need in `web.settings`, and each call is a request made with \
                 your session. They give an agent only the fields their file maps, but \
                 nobody reviewed them, and they use the service's own web app API, which can \
                 change without notice. Whether a tool only reads is the file author's word \
                 (`access: read`): ssoxy can't tell from a request, and so it does not tell your \
                 AI host that a tool from your file only reads. Each tool, with what it sends \
                 and what it tells the agent:\n  {}",
                tools.join("\n  ")
            );
        }
        for line in sites.replacing() {
            eprintln!("It {line}.");
        }
        for line in sites.warnings() {
            eprintln!("It has {line}.");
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
        let declined = |why: &str| Err(Failure::new(Code::Declined, why).into());
        if !std::io::stdin().is_terminal() {
            return declined("not added: pass --yes to add it without a terminal to ask in");
        }
        eprint!("Add it? [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        match answer.trim().to_lowercase().as_str() {
            "y" | "yes" => Ok(()),
            _ => declined("not added: you didn't say yes"),
        }
    })?;
    let data = Added {
        path: path.display().to_string(),
        sites: (sites.listed().into_iter())
            .map(|(id, name, kind)| AddedSite {
                id,
                name,
                kind: kind.to_owned(),
            })
            .collect(),
    };
    let data = netted(&data)?;
    let text = format!("Saved {}:\n{}", path.display(), sites.summary());
    ssoxy_core::output::emit(json, true, &data, &[], &printable(&text));
    Ok(0)
}

/// What `download` needs: where the session is, as `method` says, and which sites ssoxy never
/// requests itself. `attended` is whether to wait for the user's **Allow** in the extension.
fn downloads(b: &BrowserArgs, attended: bool) -> Result<Downloads> {
    let paths = Paths::get()?;
    let config = Config::load(&paths.config)?;
    let method = b.method.unwrap_or_else(|| config.web_method());
    let session = browsers(method, b.browser, None, &config, first_installed)?.session;
    let cookies: Option<Arc<dyn CookieSource>> = match method {
        Method::Extension => {
            ssoxy_extension::use_browser(extension_browser(b.browser, &config)?);
            Some(Arc::new(ssoxy_extension::ExtensionSource))
        }
        Method::Cookies => {
            let browser = cookies_browser(b.browser, session, &config);
            Some(Arc::new(cookie_source(browser)?))
        }
        Method::Capture => None,
    };
    let sites = Sites::load(&catalog(&paths))?;
    let log = ssoxy_core::log::path(&paths);
    Ok(Downloads {
        config: paths.config,
        folder: paths.data.join("downloads"),
        cookies,
        browser: session,
        walled: Scope::new(sites.user_only_hosts()),
        attended,
        log,
        #[cfg(test)]
        reachable: &[],
        #[cfg(test)]
        root: None,
    })
}

async fn download(url: &str, output: Option<PathBuf>, out: &Out) -> Result<u8> {
    let b = &out.browser;
    ssoxy_core::notify::init(b.notify);
    ssoxy_core::ask::init(b.ask);
    let attended = ssoxy_core::ask::attended() && b.ask != ssoxy_core::ask::Ask::Never;
    let downloads = downloads(b, attended)?;
    let dest = match output {
        Some(path) if path.is_dir() => Dest::Typed(path),
        Some(path) => Dest::As(path),
        None => Dest::Typed(std::env::current_dir().context("finding the current folder")?),
    };
    let got = Box::pin(downloads.save(url, dest)).await?;
    let session = if got.session { "with" } else { "without" };
    let text = format!(
        "Saved {} ({} bytes, {}) from {}, {session} your session.",
        got.path, got.size, got.kind, got.host
    );
    show(out, true, &got, &text, &got.warnings);
    Ok(0)
}

/// `pictures`: the command can take a picture, so it gets a browser of ssoxy's own for it besides
/// the one that loads its pages (ADR 0069).
fn web(b: &BrowserArgs, pictures: bool) -> Result<(Web<Browser>, Vec<Arc<Browser>>)> {
    ssoxy_core::notify::init(b.notify);
    ssoxy_core::ask::init(b.ask);
    let paths = Paths::get()?;
    // Somebody can answer a page that needs them when what ssoxy says reaches them: a line on a
    // terminal's stderr, a dialog, or a desktop notification (`--ask never`, `--notify never` and
    // `CI` turn those off). Else the call stops with `needs_user` at once, as the ADR says.
    let attended = ssoxy_core::ask::attended();
    let config = Config::load(&paths.config)?;
    // The relay of ADR 0084 said what the file's unknown keys are, for the worker it started with.
    if !ssoxy_core::reload::said_warnings() {
        config.warn();
    }
    crate::browser::check_allow(&config.allow)?;
    // The method says who loads every page, and never the other (ADR 0025): the user's own browser
    // under `extension`, else one of ssoxy's own, which `render` names, and which it makes
    // `extension` start (ADR 0068).
    let method = b.method.unwrap_or_else(|| config.web_method());
    let render = b.render.or_else(|| config.web_render());
    // Set here, not in `build`: it is one per process, and a test of `build` must not set it.
    if method == Method::Extension {
        ssoxy_extension::use_browser(extension_browser(b.browser, &config)?);
    }
    let (web, browser) = build(b, &paths, &config, method, render, attended, true)?;
    // The user's browser gives no picture, so `screenshot` has a browser of ssoxy's own, which
    // starts only when it is asked for one, and finds no page of any other tool (ADR 0069).
    let own = match (method, render) {
        (Method::Extension, None) if pictures => pick(b.browser, &config, first_installed).ok(),
        _ => None,
    };
    let Some(own) = own else {
        return Ok((web, vec![browser]));
    };
    let (pictures, own_browser) = build(b, &paths, &config, method, Some(own), attended, false)?;
    Ok((web.with_pictures(pictures), vec![browser, own_browser]))
}

/// The tools over one browser, which loads the pages as `method` and `render` say. `quiet` turns
/// the quiet tier on, as the config's `web.quiet` allows.
fn build(
    b: &BrowserArgs,
    paths: &Paths,
    config: &Config,
    method: Method,
    render: Option<BrowserKind>,
    attended: bool,
    quiet: bool,
) -> Result<(Web<Browser>, Arc<Browser>)> {
    let Browsers { session, loads } = browsers(method, b.browser, render, config, first_installed)?;
    let (via, cookies): (Via, Option<Arc<dyn CookieSource>>) = match method {
        Method::Extension => {
            // The user's own browser loads the pages. With `render`, ssoxy starts one of its own
            // and copies the session in, as the extension hands it over for a site the user
            // allowed there.
            match render {
                None => (Via::User, None),
                Some(_) => (Via::Own, Some(Arc::new(ssoxy_extension::ExtensionSource))),
            }
        }
        Method::Cookies => {
            let browser = cookies_browser(b.browser, session, config);
            (Via::Own, Some(Arc::new(cookie_source(browser)?)))
        }
        Method::Capture => (Via::Own, Some(Arc::new(Capture(session)))),
    };
    let browser = Browser::new(loads, config.lang.clone(), via);
    // Only ssoxy's own browser takes them: the user's keeps its own extensions (ADR 0078).
    browser.use_extensions(config.web_extensions());
    if via == Via::User {
        browser.act_through(Arc::new(crate::act::extension::NativeHost));
    }
    // The quiet tier is the first try of ssoxy's own browser (ADR 0058) and, under the extension,
    // loads with no session a page the user hasn't allowed (ADR 0066). If it can't be built, the
    // browser, or the user's allow, still loads the pages: a line says so.
    if quiet
        && config.web_quiet()
        && let Err(e) = browser.enable_quiet()
    {
        let then = match via {
            Via::Own => "pages load in ssoxy's own browser",
            Via::User => "a site the extension refuses waits for the user to allow it",
        };
        ssoxy_core::eprintln!(
            "ssoxy web: the quiet fetch could not start ({e:#}), so {then}. Set `web.quiet` to \
             false in the config to stop this line"
        );
    }
    let web = Web::new(
        browser.clone(),
        Sites::load(&catalog(paths))?,
        &config.allow,
    )
    .attended(attended)
    .ask_never(b.ask == ssoxy_core::ask::Ask::Never)
    .saving_allow(Arc::new(save_allow))
    .reading_allow(Arc::new(|host| {
        let config = Config::load(&Paths::get().ok()?.config).ok()?;
        let allow = ssoxy_core::allow::Allow::of(&config).ok()?;
        allow
            .allows(host)
            .then(|| ssoxy_core::limits::Limits::of(&config))
    }))
    .with_points_value(config.points_value.clone())
    .with_limits(ssoxy_core::limits::Limits::of(config))
    .paced_in(paths.data.join("pace"))
    .with_pdf_reader(std::env::current_exe().context("finding ssoxy's own path")?);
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

/// The `cookies` method as the source of the user's cookies for any site, read from `browser`.
fn cookie_source(browser: AnyBrowser) -> Result<ssoxy_cookies::RookieSource> {
    Ok(ssoxy_cookies::RookieSource::new(
        ssoxy_cookies::SourceArgs {
            // Unread: each read names its own target.
            target: Url::parse("about:blank")?,
            browser,
            profile: None,
        },
    ))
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

/// `got` as `--json` asks (ADR 0038): the envelope with its JSON as [`netted`] cuts it, else
/// `markdown` on stdout, which cuts each of its fields the same way, and the `warnings` on
/// stderr. `ok` is whether the command did all of its job: it exits 0.
fn show(out: &Out, ok: bool, got: &impl serde::Serialize, markdown: &str, warnings: &[String]) {
    // A page's words can reach a warning: cut and escaped like the rest.
    let warnings: Vec<String> = warnings
        .iter()
        .map(|w| printable(&netted_lines(w)))
        .collect();
    let data = netted(got).unwrap_or_default();
    ssoxy_core::output::emit(out.json, ok, &data, &warnings, &printable(markdown));
}

/// An [`Answer`] as `--json` asks, and its exit code: 1 when nothing answered, or only in part.
fn answer(out: &Out, got: &impl Answer) -> Result<u8> {
    let code = exit_of(got);
    show(out, code == 0, got, &got.markdown(), got.warnings());
    Ok(code)
}

/// 0 for an answer that is whole; 1 for one that is partial (a store or site failed or was left
/// out) or that failed as a whole.
fn exit_of(got: &impl Answer) -> u8 {
    u8::from(got.failed() || got.partial())
}

/// The browser whose cookie store `ssoxy web` reads: `--browser`, else the config file's
/// `web.browser` or `browser`, which may be Firefox, else `session`, the one [`browsers`] found.
fn cookies_browser(flag: Option<BrowserKind>, session: BrowserKind, config: &Config) -> AnyBrowser {
    let flag = flag.map(AnyBrowser::Chromium);
    flag.or_else(|| config.web_browser())
        .unwrap_or(AnyBrowser::Chromium(session))
}

/// The browser the extension runs in, whose session `ssoxy web` reads (and whose tabs load the
/// pages, unless `render` has ssoxy's own browser do it): `--browser`, else the config file's
/// `web.browser` or `browser` when the extension runs in it, else none, for the one that is
/// connected. Never the first installed.
pub fn extension_browser(
    flag: Option<BrowserKind>,
    config: &Config,
) -> Result<Option<ssoxy_extension::HostBrowser>> {
    use ssoxy_extension::HostBrowser;
    let Some(kind) = flag else {
        return Ok(match config.web_browser() {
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

/// `--browser`, else the config file's `web.browser` or `browser` when it is Chromium-based, else
/// the first Chromium-based browser installed, which `first` finds.
fn pick(
    flag: Option<BrowserKind>,
    config: &Config,
    first: impl FnOnce() -> Result<BrowserKind>,
) -> Result<BrowserKind> {
    if let Some(b) = flag {
        return Ok(b);
    }
    if let Some(AnyBrowser::Chromium(b)) = config.web_browser() {
        return Ok(b);
    }
    first()
}

/// The first Chromium-based browser installed in a standard location.
fn first_installed() -> Result<BrowserKind> {
    BrowserKind::value_variants()
        .iter()
        .copied()
        .find(|&b| ssoxy_core::browser::installed(b).is_some())
        .context(
            "no Chromium-based browser (Chrome, Edge, Brave, Brave Origin, Chromium, Vivaldi) is installed in \
             a standard location: install one, or pass --browser or --render and set \
             SSOXY_BROWSER_PATH",
        )
}

/// The two browsers of `ssoxy web` (ADR 0068).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Browsers {
    /// Where the session is: the cookie store `cookies` reads and the browser `capture` drives.
    /// Under `extension` it goes unused: the browser whose extension answers is
    /// [`extension_browser`]'s.
    session: BrowserKind,
    /// The browser that loads the pages. Under `extension`, with no `render`, that is the user's
    /// own, which ssoxy never starts: this is the same name and goes unused.
    loads: BrowserKind,
}

/// The browsers `ssoxy web` reads the session from and loads the pages in. `--browser` (`flag`),
/// else the config's, else the first installed (`first`) is the session's, and, unless `render`
/// names another, loads the pages that ssoxy starts a browser for.
fn browsers(
    method: Method,
    flag: Option<BrowserKind>,
    render: Option<BrowserKind>,
    config: &Config,
    first: impl FnOnce() -> Result<BrowserKind>,
) -> Result<Browsers> {
    let same = |kind| Browsers {
        session: kind,
        loads: kind,
    };
    match (method, render) {
        (Method::Extension, None) => Ok(same(flag.unwrap_or(BrowserKind::Chrome))),
        // The extension runs in the browser `--browser` or the config names, or the only one that
        // is connected: no installed browser is picked for it.
        (Method::Extension, Some(render)) => Ok(Browsers {
            session: flag.unwrap_or(BrowserKind::Chrome),
            loads: render,
        }),
        (_, None) => pick(flag, config, first).map(same),
        // The browser that loads the pages need not be one the session can be read from, and no
        // browser may be named or installed for the session: then the one that loads stands in.
        (_, Some(render)) => Ok(Browsers {
            session: pick(flag, config, first).unwrap_or(render),
            loads: render,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_of_a_screenshot_reaches_the_request_for_the_picture() {
        use clap::{FromArgMatches as _, Subcommand as _};
        let look = |extra: &[&str]| {
            let args = ["web", "screenshot", "https://a.test", "--output", "a.png"];
            let command = Command::augment_subcommands(clap::Command::new("web"));
            let m = command.try_get_matches_from([&args[..], extra].concat());
            match Command::from_arg_matches(&m.map_err(|e| e.to_string())?) {
                Ok(Command::Screenshot { look, .. }) => Ok(look),
                other => Err(format!("{other:?}")),
            }
        };
        assert_eq!(look(&[]).unwrap().shoot(ShotFormat::Png).theme, None);
        for (word, theme) in [("light", Theme::Light), ("dark", Theme::Dark)] {
            let shoot = look(&["--theme", word]).unwrap().shoot(ShotFormat::Jpeg);
            assert_eq!((shoot.theme, shoot.format), (Some(theme), ShotFormat::Jpeg));
        }
        assert!(look(&["--theme", "dim"]).is_err());
    }

    #[test]
    fn an_answer_with_a_failed_store_or_a_site_left_out_exits_1() {
        use crate::tools::{Shopped, Skipped, StoreAnswer};
        let store = |error: Option<Failure>| StoreAnswer {
            store: "s".into(),
            url: "https://s.test/".into(),
            products_total: 0,
            more: false,
            pages_read: 1,
            error,
        };
        let shopped = |stores, skipped| Shopped {
            via: Default::default(),
            products: Vec::new(),
            stores,
            skipped,
            warnings: Vec::new(),
        };
        let whole = shopped(vec![store(None)], Vec::new());
        assert_eq!(exit_of(&whole), 0);
        let down = Failure::new(Code::HttpStatus, "down");
        let partial = shopped(vec![store(None), store(Some(down.clone()))], Vec::new());
        assert!(partial.partial() && !partial.failed());
        assert_eq!(exit_of(&partial), 1);
        let left_out = Skipped {
            site: "t".into(),
            error: down,
        };
        let skipped = shopped(vec![store(None)], vec![left_out]);
        assert_eq!(exit_of(&skipped), 1);
    }

    #[tokio::test]
    async fn a_failed_cashback_lookup_exits_1() {
        use crate::tools::Sort;
        use crate::tools::tests::{fixture, web};
        let mut down = fixture("comparemania-500.html", "about:blank");
        down.status = 500;
        let w = web(vec![
            (
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            ),
            ("www.comparemania.com.br", down),
        ]);
        let one = ["mercadolivre".to_owned()];
        let mut got = w.shop("ssd", &one, Sort::Price, 2).await.unwrap();
        assert_eq!(exit_of(&got), 0);
        w.shop_cashback(&mut got, Sort::Price).await;
        assert_eq!(exit_of(&got), 1);
    }

    fn drafted(id: &str, saved_page: bool) -> crate::tools::Drafted {
        crate::tools::Drafted {
            id: id.into(),
            name: "Shop".into(),
            host: "shop.example".into(),
            kind: "shop".into(),
            source: draft::Source::Markup,
            url: "https://shop.example/s?q={query}".into(),
            draft: "{ \"entries\": [] }\n".into(),
            results: Some(5),
            complete: Some(5),
            min: 2,
            saved_page_bytes: saved_page.then_some(5),
            could_not: Vec::new(),
            written: None,
            via: Default::default(),
            warnings: Vec::new(),
            saved_page: saved_page.then(|| "<html></html>".to_owned()),
        }
    }

    fn code(e: &anyhow::Error) -> Code {
        Failure::of(e).code
    }

    /// `render` has ssoxy start the browser that loads the pages under `extension` too, which the
    /// answers say (`via.started_by`); without it the user's own browser loads them.
    #[tokio::test]
    async fn extension_with_render_loads_the_pages_in_ssoxys_own_browser() {
        use crate::browser::Browse;
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            config: dir.path().join("config.jsonc"),
            data: dir.path().to_owned(),
        };
        let args = BrowserArgs {
            method: None,
            browser: None,
            render: None,
            notify: Notify::Never,
            ask: Ask::Never,
        };
        let config = Config::default();
        for (render, via) in [(Some(BrowserKind::Brave), Via::Own), (None, Via::User)] {
            let method = Method::Extension;
            let (_, browser) = build(&args, &paths, &config, method, render, false, false).unwrap();
            assert_eq!(browser.via(), via, "render: {render:?}");
        }
    }

    #[test]
    fn a_draft_is_saved_with_its_page_after_two_yeses_for_a_file_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let (entry, page) = (
            dir.path().join("shop.jsonc"),
            dir.path().join("fixtures/shop.html"),
        );
        let mut asked = Vec::new();
        let mut yes = |q: &str| {
            asked.push(q.to_owned());
            Ok(true)
        };
        let mut got = drafted("shop", true);
        save(dir.path(), &mut got, false, true, &mut yes).unwrap();
        assert_eq!(std::fs::read_to_string(&entry).unwrap(), got.draft);
        assert_eq!(std::fs::read_to_string(&page).unwrap(), "<html></html>");
        assert_eq!(
            got.written.as_ref().unwrap().entry,
            entry.display().to_string()
        );
        // One question when nothing is there; a second to replace.
        assert_eq!(asked.len(), 1, "{asked:?}");
        let mut again = drafted("shop", true);
        again.draft = "new\n".into();
        asked.clear();
        let mut yes = |q: &str| {
            asked.push(q.to_owned());
            Ok(true)
        };
        save(dir.path(), &mut again, false, true, &mut yes).unwrap();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked[1].contains("Replace"), "{asked:?}");
        assert_eq!(std::fs::read_to_string(&entry).unwrap(), "new\n");
    }

    #[test]
    fn yes_never_replaces_a_file_and_a_script_without_a_terminal_is_declined() {
        let dir = tempfile::tempdir().unwrap();
        let mut never = |_: &str| -> Result<bool> { panic!("asked") };
        // No terminal and no --yes: nothing is saved.
        let e = save(
            dir.path(),
            &mut drafted("shop", true),
            false,
            false,
            &mut never,
        )
        .unwrap_err();
        assert_eq!(code(&e), Code::Declined);
        assert!(!dir.path().join("shop.jsonc").exists());
        // --yes saves what is not there, with no question.
        save(
            dir.path(),
            &mut drafted("shop", true),
            true,
            false,
            &mut never,
        )
        .unwrap();
        // And is invalid_input for the entry that is there, and for a saved page alone.
        let mut other = drafted("shop", true);
        other.draft = "other\n".into();
        let e = save(dir.path(), &mut other, true, false, &mut never).unwrap_err();
        assert_eq!(code(&e), Code::InvalidInput);
        assert_eq!(Failure::of(&e).code.exit_code(), 2);
        std::fs::remove_file(dir.path().join("shop.jsonc")).unwrap();
        let e = save(dir.path(), &mut other, true, false, &mut never).unwrap_err();
        assert_eq!(code(&e), Code::InvalidInput);
        assert_ne!(
            std::fs::read_to_string(dir.path().join("fixtures/shop.html")).unwrap(),
            "other\n"
        );
        assert!(!dir.path().join("shop.jsonc").exists());
    }

    #[test]
    fn a_no_to_either_question_saves_nothing_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut no = |_: &str| Ok(false);
        let e = save(dir.path(), &mut drafted("shop", true), false, true, &mut no).unwrap_err();
        assert_eq!(code(&e), Code::Declined);
        assert!(!dir.path().join("shop.jsonc").exists() && !dir.path().join("fixtures").exists());
        std::fs::write(dir.path().join("shop.jsonc"), "mine\n").unwrap();
        // Yes to saving, no to replacing.
        let mut n = 0;
        let mut second_no = |_: &str| {
            n += 1;
            Ok(n == 1)
        };
        let e = save(
            dir.path(),
            &mut drafted("shop", true),
            false,
            true,
            &mut second_no,
        )
        .unwrap_err();
        assert_eq!(code(&e), Code::Declined);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("shop.jsonc")).unwrap(),
            "mine\n"
        );
        assert!(!dir.path().join("fixtures/shop.html").exists());
    }

    #[test]
    fn an_entry_that_cant_be_written_leaves_no_saved_page_behind() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the entry goes: replacing it fails after the saved page was written.
        std::fs::create_dir(dir.path().join("shop.jsonc")).unwrap();
        let mut yes = |_: &str| Ok(true);
        let e = save(
            dir.path(),
            &mut drafted("shop", true),
            false,
            true,
            &mut yes,
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("shop.jsonc"), "{e:#}");
        assert!(!dir.path().join("fixtures/shop.html").exists());
    }

    #[test]
    fn a_draft_with_no_saved_page_saves_only_its_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut yes = |_: &str| Ok(true);
        let mut got = drafted("shop", false);
        save(dir.path(), &mut got, false, true, &mut yes).unwrap();
        assert!(dir.path().join("shop.jsonc").exists());
        assert!(!dir.path().join("fixtures/shop.html").exists());
        assert!(got.written.unwrap().saved_page.is_none());
    }

    #[test]
    fn web_add_prints_where_it_saved_and_which_sites() {
        let added = Added {
            path: "/home/user/.config/ssoxy/sites/shop.jsonc".into(),
            sites: vec![AddedSite {
                id: "shop".into(),
                name: "Shop".into(),
                kind: "a store".into(),
            }],
        };
        let json = ssoxy_core::output::Json { json: true };
        let data = serde_json::to_value(&added).unwrap();
        let out = ssoxy_core::output::render(json, true, &data, &[], "");
        ssoxy_core::testkit::golden("web_catalog_add", &out);
    }

    #[test]
    fn catalog_list_prints_each_entry_and_where_it_comes_from() {
        let sites = Sites::built_in().unwrap();
        let entries = sites.entries();
        assert!(entries.iter().any(|e| e.id == "kabum" && e.file.is_none()));
        let listed = Listed {
            entries: vec![
                ListedEntry {
                    id: "kabum".into(),
                    name: "KaBuM!".into(),
                    kind: "a store".into(),
                    file: None,
                },
                ListedEntry {
                    id: "mine".into(),
                    name: "My store".into(),
                    kind: "a store".into(),
                    file: Some("/home/user/.config/ssoxy/sites/mine.jsonc".into()),
                },
            ],
        };
        let json = ssoxy_core::output::Json { json: true };
        let data = serde_json::to_value(&listed).unwrap();
        let out = ssoxy_core::output::render(json, true, &data, &[], "");
        ssoxy_core::testkit::golden("web_catalog_list", &out);
    }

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

    /// `web.extensions` (ADR 0078) goes to each browser of ssoxy's own that `build` makes: also
    /// the one `screenshot` gets under the `extension` method, which has the session of the
    /// sites the user allowed. The user's own browser gets none.
    #[tokio::test]
    async fn the_listed_extensions_go_to_the_browsers_of_ssoxys_own_and_never_to_the_users() {
        #[derive(clap::Parser)]
        struct Flags {
            #[command(flatten)]
            browser: BrowserArgs,
        }
        let flags = <Flags as clap::Parser>::parse_from(["web"]).browser;
        let mut config = Config::default();
        config.web = Some(ssoxy_core::settings::Web {
            extensions: vec!["/ext/a".into(), "~/b".into()],
            ..Default::default()
        });
        let home = tempfile::tempdir().unwrap();
        let paths = Paths {
            config: home.path().join("config.jsonc"),
            data: home.path().to_owned(),
        };
        let build = |render| {
            let built = build(
                &flags,
                &paths,
                &config,
                Method::Extension,
                render,
                false,
                false,
            );
            built.unwrap().1.listed_extensions().map(<[_]>::to_vec)
        };
        // Your own browser loads the pages: it keeps what it has.
        assert_eq!(build(None), None);
        // With `render`, and for `screenshot` (the second `build` of `web`), ssoxy starts one.
        let listed = build(Some(BrowserKind::Chrome)).unwrap();
        let written: Vec<_> = listed.iter().map(|f| f.written.as_str()).collect();
        assert_eq!(written, ["/ext/a", "~/b"]);
    }

    /// `ssoxy web` takes its browser from `--browser`, else the config's `web.browser`, else its
    /// top-level `browser`, for the extension, the cookies method and the pick of ssoxy's own.
    #[test]
    fn web_browser_is_the_flag_then_the_web_object_then_the_top() {
        use ssoxy_core::settings::{Choice, Web};
        use ssoxy_extension::HostBrowser;
        let config = |top: Option<AnyBrowser>, web: Option<AnyBrowser>| {
            let mut c = Config::default();
            c.browser = top.map(Choice);
            c.web = web.map(|b| Web {
                method: Some(Choice(Method::Extension)),
                browser: Some(Choice(b)),
                render: None,
                quiet: None,
                extensions: Vec::new(),
                settings: Default::default(),
            });
            c
        };
        let (chrome, brave, edge) = (BrowserKind::Chrome, BrowserKind::Brave, BrowserKind::Edge);
        let split = config(
            Some(AnyBrowser::Chromium(chrome)),
            Some(AnyBrowser::Chromium(brave)),
        );
        assert_eq!(
            extension_browser(None, &split).unwrap(),
            Some(HostBrowser::Brave)
        );
        assert_eq!(
            extension_browser(Some(edge), &split).unwrap(),
            Some(HostBrowser::Edge)
        );
        let none = || -> Result<BrowserKind> { Err(anyhow::anyhow!("none installed")) };
        assert_eq!(pick(None, &split, none).unwrap(), brave);
        assert_eq!(pick(Some(edge), &split, none).unwrap(), edge);
        let cookies = |flag, config: &Config| cookies_browser(flag, chrome, config);
        assert_eq!(cookies(None, &split), AnyBrowser::Chromium(brave));
        assert_eq!(cookies(Some(edge), &split), AnyBrowser::Chromium(edge));
        // With no `web`, the top-level browser, which may be Firefox, is the cookies method's.
        let top = config(Some(AnyBrowser::Firefox), None);
        assert_eq!(cookies(None, &top), AnyBrowser::Firefox);
        assert_eq!(cookies(Some(edge), &top), AnyBrowser::Chromium(edge));
        assert_eq!(
            cookies(None, &Config::default()),
            AnyBrowser::Chromium(chrome)
        );
    }

    /// The browser the session is in and the one that loads the pages are two (ADR 0068): `render`
    /// moves the second and leaves the first, and the extension refuses it.
    #[test]
    fn render_moves_the_browser_that_loads_pages_and_leaves_the_session_s() {
        use ssoxy_core::settings::Choice;
        let (chrome, brave, edge) = (BrowserKind::Chrome, BrowserKind::Brave, BrowserKind::Edge);
        let installed = |b| move || -> Result<BrowserKind> { Ok(b) };
        let none = || -> Result<BrowserKind> { Err(anyhow::anyhow!("none installed")) };
        let of = |session, loads| Browsers { session, loads };
        let mut config = Config::default();
        // The first installed browser is Edge.
        let got = |method, flag, render, config: &Config| {
            browsers(method, flag, render, config, installed(edge))
        };
        // Nothing set: one browser does both.
        assert_eq!(
            got(Method::Cookies, None, None, &config).unwrap(),
            of(edge, edge)
        );
        // The config's browser is the session's, and loads the pages when `render` isn't set.
        config.browser = Some(Choice(AnyBrowser::Chromium(chrome)));
        for method in [Method::Cookies, Method::Capture] {
            assert_eq!(
                got(method, None, None, &config).unwrap(),
                of(chrome, chrome)
            );
            // Read from Chrome, loaded in Brave.
            assert_eq!(
                got(method, None, Some(brave), &config).unwrap(),
                of(chrome, brave)
            );
            // `--browser` is the session's, and `render` still loads the pages.
            assert_eq!(
                got(method, Some(edge), Some(brave), &config).unwrap(),
                of(edge, brave)
            );
        }
        // No browser named for the session, and `render` set: the first installed holds it.
        config.browser = None;
        assert_eq!(
            got(Method::Cookies, None, Some(brave), &config).unwrap(),
            of(edge, brave)
        );
        // Firefox holds the session, and the first installed browser loads the pages.
        config.browser = Some(Choice(AnyBrowser::Firefox));
        assert_eq!(
            got(Method::Cookies, None, None, &config).unwrap(),
            of(edge, edge)
        );
        assert_eq!(
            got(Method::Cookies, None, Some(brave), &config).unwrap(),
            of(edge, brave)
        );
        // No browser to read from by name or installed: the one that loads the pages stands in.
        let alone = browsers(Method::Cookies, None, Some(brave), &config, none).unwrap();
        assert_eq!(alone, of(brave, brave));
        let e = browsers(Method::Cookies, None, None, &config, none).unwrap_err();
        assert!(e.to_string().contains("none installed"), "{e}");
        // The extension's own browser loads pages there: `render` has nothing to name.
        config.browser = None;
        assert_eq!(
            got(Method::Extension, None, None, &config).unwrap(),
            of(chrome, chrome)
        );
        assert_eq!(
            got(Method::Extension, Some(edge), None, &config).unwrap(),
            of(edge, edge)
        );
        // `render` under `extension`: the session is read through the extension, from the browser
        // it runs in, and a browser of ssoxy's own loads the pages.
        assert_eq!(
            got(Method::Extension, None, Some(brave), &config).unwrap(),
            of(chrome, brave)
        );
        assert_eq!(
            got(Method::Extension, Some(edge), Some(brave), &config).unwrap(),
            of(edge, brave)
        );
    }

    /// `--method` is on every `web` command that loads pages, beside `--browser`, and takes the
    /// three methods.
    #[test]
    fn every_web_command_that_loads_pages_takes_method_beside_browser() {
        use clap::Subcommand;
        let mut web = Command::augment_subcommands(clap::Command::new("web"));
        web.build();
        let mut seen = 0;
        let mut each = vec![&web];
        while let Some(cmd) = each.pop() {
            each.extend(cmd.get_subcommands());
            let has = |long: &str| cmd.get_arguments().any(|a| a.get_long() == Some(long));
            assert_eq!(has("browser"), has("method"), "{}", cmd.get_name());
            assert_eq!(has("render"), has("method"), "{}", cmd.get_name());
            seen += usize::from(has("method"));
        }
        assert!(seen > 5, "{seen}");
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
        let e = ids(&["meliuz"]).unwrap_err().to_string();
        assert!(e.starts_with("`meliuz` has no `test`"), "{e}");
        let mine = Sites::parse(
            r#"{"entries": [{"id": "mine", "name": "Mine", "kind": "site",
                "url": "https://mine.test/?q={query}", "each": "li", "fields": {"title": "a"}}]}"#,
        )
        .unwrap();
        assert!(chosen(&mine, &[]).unwrap().is_empty());
        let e = chosen(&mine, &["mine".into()]).unwrap_err().to_string();
        assert!(
            e.starts_with("`mine` has no `test` in its definition"),
            "{e}"
        );
    }
}
