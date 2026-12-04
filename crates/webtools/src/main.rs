//! `ssoxy-webtools`: web search, pages as Markdown, and product and cashback search for agents, all
//! loaded by the user's own browser. `mcp` serves them to an MCP host; the other commands run one
//! from the shell.
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use rmcp::ServiceExt;
use ssoxy_core::config::{Browser as AnyBrowser, BrowserKind};
use ssoxy_core::notify::Notify;
use ssoxy_core::settings::{Config, Method, Paths};
use ssoxy_webtools::browser::{Browser, Mode};
use ssoxy_webtools::items::Detail;
use ssoxy_webtools::markdown::Extract;
use ssoxy_webtools::mcp::Server;
use ssoxy_webtools::memory::Memory;
use ssoxy_webtools::sites::Sites;
use ssoxy_webtools::tools::{Sort, Web};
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
        /// google, bing, duckduckgo or one in ssoxy's sites folder. Without it, the first
        /// default engine that answers.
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
        #[arg(long, default_value_t = 10_000)]
        max_length: usize,
        #[command(flatten)]
        out: Out,
    },
    /// Search stores for a product.
    Shop {
        query: String,
        /// A store to search: mercadolivre, amazon, aliexpress, google_shopping or one in ssoxy's
        /// sites folder. Repeatable. Without it, the default stores.
        #[arg(long = "store")]
        stores: Vec<String>,
        /// Sort by price, cheapest first, instead of each store's own order.
        #[arg(long)]
        by_price: bool,
        /// The most products from each store.
        #[arg(long, default_value_t = 5)]
        per_store: usize,
        /// Also print each product's seller, units sold, shipping and installments.
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        out: Out,
    },
    /// Search one website with its own search: a domain or URL, or a site defined in
    /// ssoxy's sites folder.
    Site {
        site: String,
        query: String,
        /// The results page, from 1.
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
    },
    /// What cashback sites and points programs pay at a store.
    Cashback {
        store: String,
        #[command(flatten)]
        out: Out,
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
    /// When a captcha, sign-in or consent page stops a page in your own browser, open it there
    /// in a tab of its own for you to answer. ssoxy never answers one. Off: it only tells you.
    #[arg(long, env = "SSOXY_SHOW_CHALLENGES")]
    show_challenges: bool,
    /// Desktop notifications, such as the one asking to click Allow for `--devtools running`.
    /// `auto` turns them off when `CI` is set.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    notify: Notify,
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
    ssoxy_core::run::exit(dispatch(Cli::parse()))
}

fn dispatch(cli: Cli) -> Result<u8> {
    if let Command::Login { url, browser } = &cli.command {
        return ssoxy_devtools::login(pick(*browser)?, url);
    }
    ssoxy_core::run::runtime()?.block_on(async_dispatch(cli.command))
}

async fn async_dispatch(command: Command) -> Result<u8> {
    match command {
        Command::Mcp(b) => {
            let server = Server::new(web(&b)?);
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
            let got = web(&out.browser)?
                .search(&query, engine.as_deref(), page.max(1))
                .await?;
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
            let got = web(&out.browser)?
                .fetch(&url, extract, start_index, max_length)
                .await?;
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
            let got = web(&out.browser)?
                .shop(&query, &stores, sort, per_store.max(1))
                .await?
                .at(if full { Detail::Full } else { Detail::Brief });
            print(&out, &got, got.markdown())
        }
        Command::Site {
            site,
            query,
            page,
            out,
        } => {
            let got = web(&out.browser)?
                .search_site(&site, &query, page.max(1))
                .await?;
            print(&out, &got, got.markdown())
        }
        Command::Add { source, force } => add(&source, force).await,
        Command::Cashback { store, out } => {
            let got = web(&out.browser)?.cashback(&store).await?;
            print(&out, &got, got.markdown())
        }
        Command::Login { .. } => unreachable!("handled before the runtime starts"),
    }
}

/// The user's own site files: the `sites` folder next to ssoxy's config file.
fn catalog(paths: &Paths) -> std::path::PathBuf {
    paths.config.with_file_name("sites")
}

/// Saves the site file at `source`, a path or an https URL, in the user's catalog.
async fn add(source: &str, force: bool) -> Result<u8> {
    let text = if let Some(url) = source.strip_prefix("https://") {
        let url = format!("https://{url}");
        let r = ssoxy_core::upstream::http_client()
            .build()?
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("downloading {url}"))?;
        r.text()
            .await
            .with_context(|| format!("downloading {url}"))?
    } else if source.contains("://") {
        bail!("{source}: give an https URL or a path");
    } else {
        std::fs::read_to_string(source).with_context(|| format!("reading {source}"))?
    };
    let dir = catalog(&Paths::get()?);
    let (path, sites) = Sites::install(&text, source, &dir, force)?;
    println!("Saved {}:\n{}", path.display(), sites.summary());
    Ok(0)
}

fn web(b: &BrowserArgs) -> Result<Web<Browser>> {
    ssoxy_core::notify::init(b.notify);
    let paths = Paths::get()?;
    let web = Web::new(
        Browser::new(pick(b.browser)?),
        b.devtools,
        Sites::load(&catalog(&paths))?,
        Memory::load(paths.data.join("webtools").join("browsers.json")),
    )
    .showing_challenges(b.show_challenges);
    // With the extension method, ssoxy's profile can take the user's session on a site that
    // shows it a sign-in wall, without asking them anything. The other methods either ask (a
    // DevTools approval) or read the browser's cookie store, which only `ssoxy-cookies` links.
    let method = Config::load(&paths.config)?.method.map(|m| m.0);
    Ok(match method {
        Some(Method::Extension) => web.with_cookies(Arc::new(ssoxy_extension::ExtensionSource)),
        _ => web,
    })
}

fn print(out: &Out, value: &impl serde::Serialize, markdown: String) -> Result<u8> {
    if out.json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        println!("{markdown}");
    }
    Ok(0)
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
}
