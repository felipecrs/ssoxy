//! The renderer: a page loaded with no session whose content its own scripts draw (ADR 0067).
//!
//! [obscura](https://github.com/h4ckf0r0day/obscura), a headless browser engine (V8 and its own
//! DOM), runs in this process. Its `Page` is not `Send`, so one thread owns it and the tools talk to
//! that thread through a channel ([`Renderer`]). It is no stand-in for a browser with the user's
//! session: [`crate::browser::Browser`] reaches it only for a page the user's browser refused, after
//! the quiet client fetched that page and its markup says it needs its scripts ([`crate::quiet`]).
//!
//! What a load keeps from the user, and from every other load: nothing. Each one is a browser of
//! its own, with no cookie, storage or cache, dropped when the page is read. What it may reach: only
//! the public internet. obscura refuses a private, loopback or link-local address in a page's URL,
//! in every redirect, in what a script fetches and in what a name resolves to, and
//! [`Renderer::start`] refuses to start when the variable that lifts that is set.
use crate::page::{Page, Tier};
use anyhow::{Context, Result, anyhow, bail};
use obscura_browser::{BrowserContext, Page as Engine, WaitUntil};
use obscura_net::{ResourceType, StealthPlatform};
use std::panic::AssertUnwindSafe;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use url::Url;

/// The name of the renderer's thread, and of the threads its runtime starts: the one name a panic
/// may unwind on (`ssoxy_core::panic::abort_on_panic`, ADR 0067).
pub const THREAD: &str = "ssoxy-renderer";
/// How long the engine has to load a page and run its scripts, which it cuts off at the end (it
/// stops running them a second after).
const NAVIGATION: Duration = Duration::from_secs(20);
/// How long the page then has to fill in and be read.
const FILL: Duration = Duration::from_secs(5);
/// How much of that is kept, after the page stops being waited for, to read it ([`LOOK`] and more).
const READ: Duration = Duration::from_secs(3);
/// How long a caller waits past a load's time before it takes the thread for stuck.
const GRACE: Duration = Duration::from_secs(5);
/// The most threads there are at once, the stuck ones that are left to end included: each burns a
/// core for as long as the page it is on takes.
const THREADS: usize = 4;
/// How often a page's text is looked at while it fills in.
const POLL: Duration = Duration::from_millis(250);
/// How long a look at the page's own state may take. The page's scripts can replace what a look
/// reads (`document.body`, `outerHTML`) with code that never returns.
const LOOK: Duration = Duration::from_secs(2);
/// The most of a rendered page's HTML that is read, as the quiet client's cap on a response.
const MAX_HTML: usize = 8 << 20;

/// What the thread is asked.
enum Msg {
    Load {
        url: Url,
        ready: Option<String>,
        reply: oneshot::Sender<Result<Page>>,
    },
    /// Ends the thread, which deletes the file of roots it made.
    Stop(oneshot::Sender<()>),
}

/// The engine, on a thread of its own. It starts with the first load; a run that never needs a page
/// drawn pays nothing for it.
pub(crate) struct Renderer {
    /// The thread that takes the loads. A load that never answers means that thread is stuck in
    /// native code the engine does not bound (a document nested twenty thousand deep took it twenty
    /// seconds in a debug build, and more as the square of the depth): the next loads go to a new
    /// thread, and the old one ends when it gets out of that, or with the process.
    jobs: Mutex<mpsc::UnboundedSender<Msg>>,
    /// One load at a time, so that the time a load has is its own and not the queue's: a thread
    /// that is busy with a page the caller before waited for is not a stuck one.
    turn: tokio::sync::Mutex<()>,
    /// Each thread holds a clone: how many are alive is the count of them, less this one.
    live: Arc<()>,
    /// Set when a stuck thread could not be replaced, for as long as it can't be.
    held_up: AtomicBool,
    settings: Settings,
    /// Counts the loads, and the threads started, for tests.
    #[cfg(test)]
    pub(crate) loads: AtomicUsize,
    #[cfg(test)]
    pub(crate) started: AtomicUsize,
}

/// What a renderer is made with.
#[derive(Clone)]
struct Settings {
    /// The Chrome major version the quiet client sends: the renderer says the same.
    major: u32,
    /// How long the engine has to load a page and run its scripts ([`NAVIGATION`]).
    navigation: Duration,
    /// How long a caller waits past a load's time ([`GRACE`]).
    grace: Duration,
    /// The roots the engine is to trust, as [`crate::quiet::roots_pem`] writes them: read once, when
    /// the renderer is made, so that a thread that takes the place of another doesn't read the
    /// system's store through the file of one that has gone.
    roots: Arc<str>,
    /// A test's own web, which a page's requests go through: the engine refuses the loopback, where
    /// a test's server is, so a test serves its pages as hosts of its own.
    #[cfg(test)]
    proxy: Option<String>,
}

impl Settings {
    /// How long a load has in all.
    fn total(&self) -> Duration {
        self.navigation.saturating_add(FILL)
    }

    /// How long a caller waits for the answer to a load before it takes the thread for stuck.
    fn answer_within(&self) -> Duration {
        self.total().saturating_add(self.grace)
    }
}

impl Renderer {
    /// A renderer whose pages say they are Chrome `major`, as the quiet client does. Fails when the
    /// guard against this machine's network is off.
    pub(crate) fn start(major: u32) -> Result<Renderer> {
        Renderer::spawn(Settings {
            major,
            navigation: NAVIGATION,
            grace: GRACE,
            roots: crate::quiet::roots_pem().into(),
            #[cfg(test)]
            proxy: None,
        })
    }

    /// [`Renderer::start`] with a page's requests going through the proxy at `proxy`.
    #[cfg(test)]
    pub(crate) fn through(proxy: &str) -> Result<Renderer> {
        Renderer::through_as(149, proxy)
    }

    /// [`Renderer::through`] saying Chrome `major`.
    #[cfg(test)]
    pub(crate) fn through_as(major: u32, proxy: &str) -> Result<Renderer> {
        Renderer::spawn(Settings {
            major,
            // Short, for the tests of a page whose scripts never return.
            navigation: Duration::from_secs(4),
            grace: Duration::from_secs(4),
            roots: crate::quiet::roots_pem().into(),
            proxy: Some(proxy.to_owned()),
        })
    }

    fn spawn(settings: Settings) -> Result<Renderer> {
        if std::env::var_os(LIFT).is_some_and(|v| lifts_the_guard(&v)) {
            bail!(
                "{LIFT} is set, which lets the renderer's pages reach this machine and its network, \
                 so ssoxy does not render pages. Unset it"
            );
        }
        let live = Arc::new(());
        Ok(Renderer {
            jobs: Mutex::new(start_thread(settings.clone(), &live)?),
            turn: Default::default(),
            live,
            held_up: AtomicBool::new(false),
            settings,
            #[cfg(test)]
            loads: Default::default(),
            #[cfg(test)]
            started: AtomicUsize::new(1),
        })
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, mpsc::UnboundedSender<Msg>> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The page at `url` as the engine draws it, with no session: waits for `ready` to match, or
    /// for the page's text to stop changing. The page comes back as it was served, whatever its
    /// status; judging it is the tools' job. An error is a load that failed or was cut off.
    pub(crate) async fn load(&self, url: &Url, ready: Option<&str>) -> Result<Page> {
        #[cfg(test)]
        self.loads.fetch_add(1, Ordering::Relaxed);
        let _turn = self.turn.lock().await;
        // Every thread that could take it is held up by a page: nothing to wait for.
        if self.held_up.load(Ordering::Relaxed) && !self.replace() {
            bail!("the renderer is held up by earlier pages");
        }
        let (reply, answer) = oneshot::channel();
        let msg = Msg::Load {
            url: url.clone(),
            ready: ready.map(str::to_owned),
            reply,
        };
        if self.jobs().send(msg).is_err() {
            self.replace();
            bail!("the renderer was not running");
        }
        // A caller that goes away while it waits (the host cancelled the call) leaves its page
        // being drawn, and the next load would wait for it as a stuck thread's: it gets a thread.
        let mut leaving = Leaving(Some(self));
        // The thread bounds a load itself; this is for a thread that is stuck.
        let answered = tokio::time::timeout(self.settings.answer_within(), answer).await;
        leaving.0 = None;
        match answered {
            Ok(Ok(page)) => page,
            Ok(Err(_)) => {
                self.replace();
                bail!("the renderer stopped while it drew the page")
            }
            Err(_) => {
                self.replace();
                bail!("the renderer did not answer in time")
            }
        }
    }

    /// Another thread for the next loads, in place of the one in use, which is dead or stuck: unless
    /// there are as many as [`THREADS`], the stuck ones among them (then `false`, and loads fail at
    /// once until one of those gets out of its page).
    fn replace(&self) -> bool {
        let mut current = self.jobs();
        let alive = Arc::strong_count(&self.live) - 1;
        let new = match alive < THREADS {
            true => start_thread(self.settings.clone(), &self.live).ok(),
            false => None,
        };
        self.held_up.store(new.is_none(), Ordering::Relaxed);
        let replaced = new.is_some();
        if let Some(new) = new {
            *current = new;
            #[cfg(test)]
            self.started.fetch_add(1, Ordering::Relaxed);
        }
        replaced
    }

    /// Ends the thread and what it left in the temporary folder, once the load it is on is done.
    pub(crate) async fn stop(&self) {
        let (done, stopped) = oneshot::channel();
        let sent = self.jobs().send(Msg::Stop(done)).is_ok();
        if sent {
            let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
        }
    }
}

/// A load that is waited on, until it is not: dropped while armed, it takes the thread for stuck.
struct Leaving<'a>(Option<&'a Renderer>);

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        if let Some(renderer) = self.0 {
            renderer.replace();
        }
    }
}

/// A thread of the renderer, and the channel that asks it for pages.
fn start_thread(settings: Settings, live: &Arc<()>) -> Result<mpsc::UnboundedSender<Msg>> {
    let (jobs, rx) = mpsc::unbounded_channel();
    let token = live.clone();
    std::thread::Builder::new()
        .name(THREAD.into())
        .spawn(move || {
            let _token = token;
            run(rx, settings)
        })
        .context("starting the renderer's thread")?;
    Ok(jobs)
}

/// The variable that lets obscura's pages reach private addresses: it lifts every check of its guard
/// at once.
const LIFT: &str = "OBSCURA_ALLOW_PRIVATE_NETWORK";

/// Whether [`LIFT`] set to `value` lifts the guard: anything but a no does.
fn lifts_the_guard(value: &std::ffi::OsStr) -> bool {
    let value = value.to_string_lossy().trim().to_ascii_lowercase();
    !matches!(value.as_str(), "" | "0" | "false" | "no" | "off")
}

/// The thread: one load at a time, each in a browser of its own. It makes the file of roots the
/// engine reads when the first load asks, and the file goes with the thread.
fn run(mut jobs: mpsc::UnboundedReceiver<Msg>, settings: Settings) {
    let mut roots = None;
    let mut prepared = false;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name(THREAD)
        .build()
    else {
        return;
    };
    while let Some(msg) = jobs.blocking_recv() {
        match msg {
            Msg::Load { url, ready, reply } => {
                // A caller that gave up while this waited isn't drawn for.
                if reply.is_closed() {
                    continue;
                }
                if !prepared {
                    roots = trust_roots(settings.roots.as_bytes());
                    prepared = true;
                }
                // A panic in the engine's own code ends that load, not the thread or the process:
                // the engine's ops catch theirs, and this catches the rest (`panic = "unwind"`).
                let drawn = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    rt.block_on(draw(&url, ready.as_deref(), &settings))
                }));
                let drawn = drawn.unwrap_or_else(|panic| {
                    let said = panic
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| panic.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(anyhow!(
                        "the renderer failed on the page: {}",
                        crate::page::cut(&scrub(&said), 200)
                    ))
                });
                let _ = reply.send(drawn);
            }
            Msg::Stop(done) => {
                // The file is gone before the caller is told, which may be about to exit.
                drop(roots.take());
                let _ = done.send(());
                break;
            }
        }
    }
}

/// Makes the engine trust what the quiet client trusts (ADR 0064): Mozilla's roots and the
/// system's, `pem` as [`crate::quiet::roots_pem`] writes them. The engine reads `SSL_CERT_FILE` and
/// never the system's store, and a file there replaces its own roots, so this writes both into one
/// file, and points the variable at it for the rest of the run. The file is deleted when the
/// returned handle drops. When it can't be made, the engine keeps its own roots. Runs on the
/// renderer's thread, before the first page: reading the system's store is not for a task of the
/// runtime.
// TODO: remove once obscura takes the roots as a setting of its builder, not from the environment:
// https://github.com/h4ckf0r0day/obscura/issues/1939 (the same issue asks for a setting that wins
// over `OBSCURA_ALLOW_PRIVATE_NETWORK`, which `Renderer::spawn` refuses to run with).
fn trust_roots(pem: &[u8]) -> Option<tempfile::TempPath> {
    use std::io::Write as _;
    // Closed once written, with no handle open: the engine's C library opens the file by path, and
    // on Windows a file held open for deletion on close refuses every other opener.
    let file = tempfile::Builder::new()
        .prefix("ssoxy-roots-")
        .suffix(".pem")
        .tempfile()
        .and_then(|mut f| {
            f.write_all(pem)?;
            f.flush()?;
            Ok(f.into_temp_path())
        });
    let file = match file {
        Ok(f) => f,
        Err(e) => {
            ssoxy_core::eprintln!(
                "ssoxy web: the renderer uses its bundled certificates, not the system's: {e}"
            );
            return None;
        }
    };
    // On Windows the C runtime's copy of the environment, which the engine's C library reads, is set
    // first, and a path the runtime's code page can't hold would not come out as this file: with
    // the variable set and no readable file the engine trusts no root at all, so the engine keeps
    // its own roots instead.
    #[cfg(windows)]
    if !file.to_str().is_some_and(str::is_ascii) || !c_runtime_setenv("SSL_CERT_FILE", &file) {
        ssoxy_core::eprintln!(
            "ssoxy web: the renderer uses its bundled certificates, not the system's: the \
             temporary folder's name has characters the C runtime can't pass on"
        );
        return None;
    }
    // SAFETY: the engine reads this variable on this thread, after this line, and on a thread this
    // one took the place of only when that one builds a client, which a stuck one does not. Other
    // threads of this process read it through `rustls-native-certs`, and std's environment lock
    // covers every other reader in Rust. C code that reads the environment while this writes it
    // would race: glibc's resolver reads variables of its own in `getaddrinfo`, which the runtime's
    // blocking threads call, so the window is this one call, once per renderer thread, and why it
    // is a TODO (above).
    unsafe { std::env::set_var("SSL_CERT_FILE", &file) };
    Some(file)
}

/// `name=value` in the C runtime's own copy of the environment, `false` when it fails. On Windows
/// `std::env::set_var` sets the process's environment block and not that copy, which the engine's C
/// library (BoringSSL) reads with `getenv`: left out, it finds no `SSL_CERT_FILE`, trusts no root,
/// and fails every HTTPS page.
#[cfg(windows)]
fn c_runtime_setenv(name: &str, value: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt as _;
    unsafe extern "C" {
        fn _wputenv_s(name: *const u16, value: *const u16) -> i32;
    }
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    // SAFETY: both strings end in a NUL and live through the call, which copies them.
    let done = unsafe {
        _wputenv_s(
            wide(std::ffi::OsStr::new(name)).as_ptr(),
            wide(value.as_os_str()).as_ptr(),
        )
    };
    done == 0
}

/// What the engine said of the page's own response.
struct Main {
    status: u16,
    content_type: String,
    headers: String,
}

/// One load: a browser with nothing in it, the page, and the browser dropped with the page.
async fn draw(url: &Url, ready: Option<&str>, settings: &Settings) -> Result<Page> {
    let total = settings.total();
    let deadline = Instant::now() + total;
    tokio::time::timeout(total, drawn(url, ready, settings, deadline))
        .await
        .map_err(|_| {
            anyhow!(
                "{} did not finish drawing in {total:?}",
                crate::page::short(url.as_str())
            )
        })?
}

async fn drawn(
    url: &Url,
    ready: Option<&str>,
    settings: &Settings,
    deadline: Instant,
) -> Result<Page> {
    if !matches!(url.scheme(), "http" | "https") {
        bail!("the renderer draws only http and https pages");
    }
    let failed = |what: &str, e: &dyn std::fmt::Display| {
        let said = scrub(&e.to_string());
        anyhow!(
            "{} {what} for the renderer ({})",
            crate::page::short(url.as_str()),
            crate::page::cut(&said, 200)
        )
    };
    #[cfg(test)]
    let proxy = settings.proxy.clone();
    #[cfg(not(test))]
    let proxy = None;
    // A context of its own, with no storage folder: no cookie, storage or cache but this page's.
    // `false` is this machine's network off limits to the page, which `OBSCURA_ALLOW_PRIVATE_NETWORK`
    // would still lift (`Renderer::spawn` refuses to run with it set).
    let mut context = BrowserContext::with_storage_and_network(
        "ssoxy".into(),
        proxy,
        true,
        Some(user_agent(settings.major)),
        None,
        false,
    );
    context.stealth_platform = StealthPlatform::host();
    let mut page = Engine::new("ssoxy".into(), Arc::new(context));
    page.set_navigation_timeout(settings.navigation);
    // Every document the page got, with where it came from: a frame's, and the next one of a page
    // that moves on, are among them, and the page that is read is the one it ended on.
    let documents: Arc<Mutex<Vec<(Url, Main)>>> = Default::default();
    let seen = documents.clone();
    page.on_response(Arc::new(move |request, response| {
        if request.resource_type == ResourceType::Document {
            let main = Main {
                status: response.status,
                content_type: (response.content_type())
                    .unwrap_or("text/html")
                    .to_ascii_lowercase(),
                headers: crate::quiet::lines(
                    response
                        .headers
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str())),
                ),
            };
            let mut seen = seen.lock().unwrap_or_else(|p| p.into_inner());
            seen.push((response.url.clone(), main));
        }
    }));
    page.navigate_with_wait(url.as_str(), WaitUntil::Load)
        .await
        .map_err(|e| failed("did not load", &e))?;
    settle(&mut page, ready, deadline - READ).await;
    let html = (page.evaluate_with_timeout("document.documentElement.outerHTML", LOOK))
        .as_str()
        .map(str::to_owned)
        .context("the page would not say what it holds")?;
    if html.len() > MAX_HTML {
        bail!(
            "{} is larger than the renderer reads",
            crate::page::short(url.as_str())
        );
    }
    // Where the page ended up. The engine refuses a private address on every request it makes, and
    // this checks the last one again, as the quiet client does the first.
    let at = Url::parse(&page.url_string()).context("the page ended at no address")?;
    if !matches!(at.scheme(), "http" | "https") {
        bail!(
            "{} is no http or https page",
            crate::page::short(at.as_str())
        );
    }
    crate::quiet::reach(&at, &[])?;
    // The response of the document it ended on, or the first, for a page that changed its address
    // without a request (`history.pushState`).
    let mut documents = documents.lock().unwrap_or_else(|p| p.into_inner());
    let ended = |u: &Url| u.as_str().split('#').next() == at.as_str().split('#').next();
    let at_end = documents.iter().rposition(|(u, _)| ended(u));
    let main = match documents.len() {
        0 => None,
        _ => Some(documents.swap_remove(at_end.unwrap_or(0)).1),
    };
    let main = main.context("the page's own response never came")?;
    if !main.content_type.contains("html") {
        bail!(
            "{} is no web page ({}), which the renderer does not draw",
            crate::page::short(url.as_str()),
            crate::page::cut(&main.content_type, 60)
        );
    }
    Ok(Page {
        title: crate::quiet::title(&html),
        url: at,
        status: main.status,
        content_type: main.content_type,
        html,
        linked: None,
        request: None,
        probe: None,
        held: None,
        state: String::new(),
        tier: Tier::Renderer,
        headers: main.headers,
    })
}

/// `text` without any address in it: what the engine says of a failure names the address of the
/// request that failed, with its query, which is a page's to know and not a line of a log.
fn scrub(text: &str) -> String {
    static ADDRESS: OnceLock<regex::Regex> = OnceLock::new();
    let address = ADDRESS.get_or_init(|| {
        regex::Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s)"'<>\]]+"#).expect("a valid pattern")
    });
    address.replace_all(text, "<address>").into_owned()
}

/// The user agent of Chrome `major`, on this machine's system: the engine's own, with the version
/// of the quiet client's. Chrome 126 to 149 share one TLS and HTTP/2 fingerprint in the profiles
/// ssoxy's quiet client sends (wreq-util builds them all with `v132::build_emulation`), so the
/// engine's Chrome 145 handshake is also theirs. The engine ignores an override set after it
/// starts (stealth mode), so this is set at the start.
fn user_agent(major: u32) -> String {
    StealthPlatform::host()
        .user_agent()
        .replace("Chrome/145.0.0.0", &format!("Chrome/{major}.0.0.0"))
}

/// Waits until the page has its content, as the browser's tab does: `ready` matches once the page
/// is loaded, or, without one, its text stops changing for a moment. A page whose `ready` never
/// matches is read after three seconds of still text: what it waits for is not coming. Gives up at
/// `until` and reads what is there; the tools then say what is missing.
async fn settle(page: &mut Engine, ready: Option<&str>, until: Instant) {
    let found = ready.map_or("false".to_owned(), |s| {
        format!("!!document.querySelector({s:?})")
    });
    let probe = format!(
        "[document.readyState, document.body ? document.body.textContent.length : 0, {found}]"
    );
    let needed = if ready.is_some() { 12 } else { 2 };
    let (mut last, mut still) = (None, 0);
    while Instant::now() < until {
        let began = Instant::now();
        page.settle(POLL.as_millis() as u64).await;
        // Time passes between looks even when the engine has nothing to run.
        if let Some(rest) = POLL.checked_sub(began.elapsed()) {
            tokio::time::sleep(rest).await;
        }
        let v = page.evaluate_with_timeout(&probe, LOOK);
        let loaded = v[0].as_str().is_some_and(|s| s != "loading");
        if loaded && v[2] == true {
            return;
        }
        let len = v[1].as_f64().map(|n| n as u64).filter(|&n| n > 0);
        still = if loaded && len.is_some() && len == last {
            still + 1
        } else {
            0
        };
        if still >= needed {
            return;
        }
        last = len;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// What a test's web was asked.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct Asked {
        pub(crate) host: String,
        pub(crate) path: String,
        pub(crate) cookie: String,
        pub(crate) agent: String,
    }

    /// What a test's web answers.
    pub(crate) struct Reply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: String,
    }

    impl Reply {
        pub(crate) fn page(body: &str) -> Reply {
            Reply::of(200, "text/html", body)
        }
        pub(crate) fn of(status: u16, content_type: &'static str, body: &str) -> Reply {
            Reply {
                status,
                headers: vec![("content-type", content_type.into())],
                body: body.into(),
            }
        }
        pub(crate) fn script(body: &str) -> Reply {
            Reply::of(200, "text/javascript", body)
        }
        pub(crate) fn redirect(to: &str) -> Reply {
            Reply {
                status: 302,
                headers: vec![("location", to.into())],
                body: String::new(),
            }
        }
        pub(crate) fn with(mut self, name: &'static str, value: &str) -> Reply {
            self.headers.push((name, value.into()));
            self
        }
    }

    /// A test's own web: an HTTP proxy on the loopback that answers each request itself, by the
    /// host and path it names, and keeps what it was asked. The engine refuses the loopback, so a
    /// test's pages are served as `spa.test` and the like, and a request for an address of this
    /// machine, which the engine must never make, would show up here.
    pub(crate) struct Web {
        pub(crate) proxy: String,
        pub(crate) asked: Arc<Mutex<Vec<Asked>>>,
    }

    impl Web {
        pub(crate) async fn new(site: impl Fn(&Asked) -> Reply + Send + Sync + 'static) -> Web {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
            let (site, asked) = (Arc::new(site), Arc::new(Mutex::new(Vec::new())));
            let kept = asked.clone();
            tokio::spawn(async move {
                while let Ok((mut tcp, _)) = listener.accept().await {
                    let (site, kept) = (site.clone(), kept.clone());
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 64 * 1024];
                        let mut n = 0;
                        while !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                            match tcp.read(&mut buf[n..]).await {
                                Ok(0) | Err(_) => return,
                                Ok(m) => n += m,
                            }
                        }
                        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                        let mut lines = head.lines();
                        let target = lines
                            .next()
                            .and_then(|l| l.split(' ').nth(1))
                            .unwrap_or_default()
                            .to_owned();
                        let header = |name: &str| {
                            (head.lines())
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                                })
                                .unwrap_or_default()
                        };
                        let url = Url::parse(&target).ok();
                        let asked = Asked {
                            host: url
                                .as_ref()
                                .and_then(|u| u.host_str().map(str::to_owned))
                                .unwrap_or(target.clone()),
                            path: url
                                .as_ref()
                                .map(|u| u[url::Position::BeforePath..].to_owned())
                                .unwrap_or_default(),
                            cookie: header("cookie"),
                            agent: header("user-agent"),
                        };
                        let reply = site(&asked);
                        kept.lock().unwrap().push(asked);
                        let mut out = format!(
                            "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Length: {}\r\n",
                            reply.status,
                            reply.body.len()
                        );
                        for (k, v) in &reply.headers {
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        out.push_str("\r\n");
                        out.push_str(&reply.body);
                        let _ = tcp.write_all(out.as_bytes()).await;
                    });
                }
            });
            Web { proxy, asked }
        }

        /// The renderer whose pages are this web's.
        pub(crate) fn renderer(&self) -> Renderer {
            Renderer::through(&self.proxy).unwrap()
        }

        /// Every host this web was asked for, in order.
        pub(crate) fn hosts(&self) -> Vec<String> {
            (self.asked.lock().unwrap().iter())
                .map(|a| a.host.clone())
                .collect()
        }
    }

    fn at(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    /// A shell that its scripts fill from the site's own API, as a single-page app does.
    pub(crate) const SHELL: &str = "<!doctype html><html><head><title>Shop</title>\
        <noscript>Please enable JavaScript to run this app.</noscript></head>\
        <body><div id=\"root\"></div><script src=\"/app.js\"></script></body></html>";
    const APP: &str = "const root = document.getElementById('root');\
        const h = document.createElement('h1'); h.textContent = 'Drawn by scripts'; root.appendChild(h);\
        fetch('/api/items').then(r => r.json()).then(items => { for (const i of items) {\
          const p = document.createElement('p'); p.textContent = i; root.appendChild(p); } });";

    /// What the app's API answers: enough text for a page to be its own content.
    const ITEMS: &str = r#"[
        "first item: a long description of the first thing on the page, with all it has to say",
        "second item: a long description of the second thing on the page, with all it has to say",
        "third item: a long description of the third thing on the page, with all it has to say"]"#;

    pub(crate) fn spa(asked: &Asked) -> Reply {
        match asked.path.as_str() {
            "/app.js" => Reply::script(APP),
            "/api/items" => {
                Reply::of(200, "application/json", ITEMS).with("set-cookie", "visit=1; Path=/")
            }
            _ => Reply::page(SHELL).with("server", "Test-Web"),
        }
    }

    /// One renderer test at a time: a renderer points the process's `SSL_CERT_FILE` at its own file
    /// of roots, and the tests that start one would overwrite each other's.
    pub(crate) async fn one_at_a_time() -> tokio::sync::MutexGuard<'static, ()> {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        LOCK.lock().await
    }

    #[tokio::test]
    async fn a_page_its_scripts_draw_is_read_as_drawn() {
        let _one = one_at_a_time().await;
        let web = Web::new(spa).await;
        let page = web
            .renderer()
            .load(&at("http://spa.test/"), None)
            .await
            .unwrap();
        assert_eq!(page.tier, Tier::Renderer);
        assert_eq!(page.status, 200);
        assert_eq!(page.title, "Shop");
        assert_eq!(page.url.as_str(), "http://spa.test/");
        assert!(page.content_type.contains("html"));
        for text in ["Drawn by scripts", "first item", "second item"] {
            assert!(page.html.contains(text), "{text} in {}", page.html);
        }
        // What the marks read: the site's own response headers, and the names of its cookies.
        assert!(
            page.headers.contains("server: test-web"),
            "{}",
            page.headers
        );
    }

    #[tokio::test]
    async fn a_page_says_what_the_quiet_client_says() {
        let _one = one_at_a_time().await;
        let web = Web::new(spa).await;
        web.renderer()
            .load(&at("http://spa.test/"), None)
            .await
            .unwrap();
        let asked = web.asked.lock().unwrap();
        // Chrome 149, as the renderer was told, on this machine's system, for the page and for what
        // its scripts fetched.
        assert!(asked.len() >= 3, "{asked:?}");
        for a in asked.iter() {
            assert!(a.agent.contains("Chrome/149.0.0.0"), "{a:?}");
            assert!(!a.agent.contains("Headless"), "{a:?}");
        }
        let system = match () {
            _ if cfg!(windows) => "Windows NT 10.0",
            _ if cfg!(target_os = "macos") => "Macintosh",
            _ => "X11; Linux",
        };
        assert!(asked[0].agent.contains(system), "{:?}", asked[0]);
    }

    #[tokio::test]
    async fn a_load_has_nothing_from_any_other() {
        let _one = one_at_a_time().await;
        let web = Web::new(|a| match a.path.as_str() {
            // The first page leaves everything a page can leave, and reads it back.
            "/set" => Reply::page(
                "<title>set</title><p id=back></p><script>document.cookie = 'js=1; path=/';\
                 localStorage.setItem('k', 'stored'); sessionStorage.setItem('s', 'stored');\
                 fetch('/ping');\
                 back.textContent = 'cookie=[' + document.cookie + '] local=[' + localStorage.getItem('k') + \
                 '] session=[' + sessionStorage.getItem('s') + ']';</script>",
            )
            .with("set-cookie", "server=1; Path=/"),
            // The second says what it finds.
            _ => Reply::page(
                "<title>get</title><p id=out></p><script>\
                 out.textContent = 'cookie=[' + document.cookie + '] local=[' + localStorage.getItem('k') + \
                 '] session=[' + sessionStorage.getItem('s') + ']';</script>",
            ),
        })
        .await;
        let renderer = web.renderer();
        let first = (renderer.load(&at("http://shop.test/set"), None))
            .await
            .unwrap();
        // The state is there for the load that made it: so that the second finding none is a
        // result, and not an engine that keeps nothing.
        for kept in ["server=1", "js=1", "local=[stored]", "session=[stored]"] {
            assert!(first.html.contains(kept), "{kept} in {}", first.html);
        }
        let page = renderer
            .load(&at("http://shop.test/get"), None)
            .await
            .unwrap();
        assert!(
            page.html.contains("cookie=[] local=[null] session=[null]"),
            "{}",
            page.html
        );
        // The first page's own request carried what it set, and the second page's carried nothing.
        let asked = web.asked.lock().unwrap();
        let ping = asked.iter().find(|a| a.path == "/ping").unwrap();
        assert!(ping.cookie.contains("server=1"), "{ping:?}");
        let get = asked.iter().find(|a| a.path == "/get").unwrap();
        assert_eq!(get.cookie, "");
    }

    /// Hosts that name this machine or its network, in the forms a page can write them.
    const PRIVATE: [&str; 9] = [
        "127.0.0.1",
        "localhost",
        "[::1]",
        "169.254.169.254",
        "10.1.2.3",
        "192.168.1.1",
        "0x7f.1",
        "2130706433",
        "[::ffff:127.0.0.1]",
    ];

    /// A page that asks for each of `hosts` in every way a page can, by script and by markup, and
    /// marks itself once its script ran to the end.
    fn page_that_asks_for(hosts: &[&str]) -> String {
        // A script that tries every way a page can ask for an address, for each of them.
        let tries: String = hosts
            .iter()
            .map(|h| {
                format!(
                    "try {{ fetch('http://{h}/fetch'); }} catch (e) {{}}\
                     try {{ var x = new XMLHttpRequest(); x.open('GET', 'http://{h}/xhr'); x.send(); }} catch (e) {{}}\
                     try {{ navigator.sendBeacon('http://{h}/beacon', 'x'); }} catch (e) {{}}\
                     try {{ new WebSocket('ws://{h}/socket'); }} catch (e) {{}}\
                     try {{ new Worker('http://{h}/worker.js'); }} catch (e) {{}}\
                     try {{ new EventSource('http://{h}/events'); }} catch (e) {{}}\
                     for (const [tag, attr] of [['script', 'src'], ['img', 'src'], ['iframe', 'src'], ['link', 'href'], ['link', 'href']]) {{\
                       const e = document.createElement(tag); if (tag === 'link') e.rel = 'stylesheet'; e[attr] = 'http://{h}/' + tag; document.body.appendChild(e); }}"
                )
            })
            .collect();
        let tags: String = hosts
            .iter()
            .map(|h| {
                format!(
                    "<script src=\"http://{h}/s.js\"></script><img src=\"http://{h}/i.png\">\
                     <link rel=\"stylesheet\" href=\"http://{h}/c.css\"><iframe src=\"http://{h}/f\"></iframe>"
                )
            })
            .collect();
        // A mark at the end, so that the test knows the script ran to it.
        format!(
            "<title>p</title><p>a page</p>{tags}<script>{tries} document.body.setAttribute('data-ran', 'yes');</script>"
        )
    }

    /// The same page, asking for a host of the public internet (a test's own): what the engine does
    /// ask for shows up in the web. This is the control of the test below, which would pass just the
    /// same if no way of asking reached the web at all.
    #[tokio::test]
    async fn the_ways_a_page_can_ask_do_reach_the_web_for_a_public_host() {
        let _one = one_at_a_time().await;
        let page = page_that_asks_for(&["pub.test"]);
        let web = Web::new(move |_| Reply::page(&page)).await;
        let loaded = (web.renderer().load(&at("http://spy.test/"), None)).await;
        assert!(
            loaded
                .as_ref()
                .is_ok_and(|p| p.html.contains("data-ran=\"yes\"")),
            "{loaded:?}"
        );
        let asked = web.asked.lock().unwrap();
        let paths: std::collections::BTreeSet<&str> = (asked.iter())
            .filter(|a| a.host == "pub.test")
            .map(|a| a.path.as_str())
            .collect();
        // What the engine asks for, by script and by markup: a script's `fetch`, XHR and `Worker`, and a
        // `<script>`, `<link>` and `<iframe>`, as written and as a script adds them. Not what it
        // never asks for, which the page below asks for as well and that therefore shows nothing: an
        // image, a beacon, and a `WebSocket` and an `EventSource`, which are stubs.
        let asks = [
            "/fetch",
            "/xhr",
            "/worker.js",
            "/s.js",
            "/script",
            "/c.css",
            "/link",
            "/f",
            "/iframe",
        ];
        for way in asks {
            assert!(paths.contains(way), "{way} not asked for: {paths:?}");
        }
        for never in ["/i.png", "/img", "/beacon", "/socket", "/events"] {
            assert!(
                !paths.contains(never),
                "{never} is asked for now: {paths:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_page_reaches_nothing_on_this_machine_or_its_network() {
        let _one = one_at_a_time().await;
        let page = page_that_asks_for(&PRIVATE);
        let web = Web::new(move |a| match a.path.as_str() {
            "/jump" => Reply::redirect("http://127.0.0.1:9/redirected"),
            "/jump-name" => Reply::redirect("http://localhost:9/redirected"),
            // A page that sends itself there, by a script and by a `<meta>`.
            "/script-nav" => Reply::page(
                "<p>moving on</p><script>setTimeout(() => { location.href = 'http://127.0.0.1:9/nav'; }, 0);</script>",
            ),
            "/meta-nav" => Reply::page(
                "<p>moving on</p><meta http-equiv=\"refresh\" content=\"0;url=http://127.0.0.1:9/nav\">",
            ),
            _ => Reply::page(&page),
        })
        .await;
        let renderer = web.renderer();
        // The page itself loads, and after it has run every one of those, nothing of this machine's
        // was asked for: all that reached the web is its own host.
        let loaded = renderer.load(&at("http://spy.test/"), None).await;
        assert!(
            loaded
                .as_ref()
                .is_ok_and(|p| p.html.contains("data-ran=\"yes\"")),
            "{loaded:?}"
        );
        let hosts = web.hosts();
        assert!(hosts.iter().all(|h| h == "spy.test"), "{hosts:?}");
        // Neither as the page's own address nor through a redirect.
        for url in [
            "http://127.0.0.1:9/",
            "http://localhost:9/",
            "http://[::1]:9/",
            "http://169.254.169.254/",
            "http://spy.test/jump",
            "http://spy.test/jump-name",
        ] {
            let loaded = renderer.load(&at(url), None).await;
            assert!(loaded.is_err(), "{url}: {loaded:?}");
        }
        let hosts = web.hosts();
        assert!(hosts.iter().all(|h| h == "spy.test"), "{hosts:?}");
        // A page that moves itself there stays where it was, or fails: it never gets there.
        for path in ["/script-nav", "/meta-nav"] {
            if let Ok(page) = renderer
                .load(&at(&format!("http://spy.test{path}")), None)
                .await
            {
                assert_eq!(page.url.host_str(), Some("spy.test"), "{path}");
            }
        }
        let hosts = web.hosts();
        assert!(hosts.iter().all(|h| h == "spy.test"), "{hosts:?}");
    }

    #[tokio::test]
    async fn a_page_reads_no_file_of_this_machine() {
        let _one = one_at_a_time().await;
        // A plain file that anything can open (a temporary file held open for deletion refuses
        // other openers on Windows, and then nothing would prove the page couldn't read it).
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "the secret of the machine").unwrap();
        let file = Url::from_file_path(&secret).unwrap();
        let page = format!(
            "<title>f</title><p id=out>none</p><iframe src=\"{file}\"></iframe>\
             <script src=\"{file}\"></script><img src=\"{file}\">\
             <script>(async () => {{ let seen = ''; try {{ seen += await (await fetch('{file}')).text(); }} catch (e) {{}}\
             try {{ const x = new XMLHttpRequest(); x.open('GET', '{file}', false); x.send(); seen += x.responseText; }} catch (e) {{}}\
             try {{ seen += document.querySelector('iframe').contentDocument.body.textContent; }} catch (e) {{}}\
             out.textContent = 'seen=[' + seen + ']'; }})();</script>"
        );
        let web = Web::new(move |_| Reply::page(&page)).await;
        let renderer = web.renderer();
        let drawn = renderer.load(&at("http://spy.test/"), None).await.unwrap();
        assert!(!drawn.html.contains("the secret"), "{}", drawn.html);
        assert!(drawn.html.contains("seen=[]"), "{}", drawn.html);
        // Nor as the address of the page, which is not one the renderer draws.
        let loaded = renderer.load(&file, None).await;
        assert!(loaded.is_err(), "{loaded:?}");
    }

    #[tokio::test]
    async fn the_status_of_the_page_and_what_it_is_come_back() {
        let _one = one_at_a_time().await;
        let web = Web::new(|a| match a.path.as_str() {
            "/gone" => Reply::of(404, "text/html", "<title>gone</title><p>not here</p>"),
            "/data" => Reply::of(200, "application/json", "{}"),
            _ => Reply::page("<p>hi</p>"),
        })
        .await;
        let renderer = web.renderer();
        let page = renderer
            .load(&at("http://gone.test/gone"), None)
            .await
            .unwrap();
        assert_eq!(page.status, 404);
        let loaded = renderer.load(&at("http://gone.test/data"), None).await;
        assert!(format!("{loaded:?}").contains("no web page"), "{loaded:?}");
    }

    #[tokio::test]
    async fn a_page_that_never_has_what_it_waits_for_is_read_when_its_text_stops() {
        let _one = one_at_a_time().await;
        let web = Web::new(spa).await;
        let began = Instant::now();
        let page = (web.renderer())
            .load(&at("http://spa.test/"), Some("#never-there"))
            .await
            .unwrap();
        assert!(page.html.contains("first item"));
        // Three seconds of still text, not the whole of the load's time.
        assert!(
            began.elapsed() < Duration::from_secs(15),
            "{:?}",
            began.elapsed()
        );
        // And one whose `ready` matches is read as soon as it does.
        let began = Instant::now();
        let page = (web.renderer())
            .load(&at("http://spa.test/"), Some("p"))
            .await
            .unwrap();
        assert!(page.html.contains("first item"));
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
    }

    /// A page whose script `body` runs forever, then one that is fine, through one renderer: the
    /// first load ends, within the few seconds the tests give the engine, and the second reads as
    /// it should. The engine cut the first one off itself: the renderer did not have to give up on
    /// its thread, which it would have done a second after the load's time.
    async fn runaway_script_ends_that_load_only(body: &str) -> Duration {
        let page = format!("<p>running away</p><script>{body}</script>");
        let web = Web::new(move |a| match a.path.as_str() {
            "/away" => Reply::page(&page),
            _ => Reply::page("<p>all is well</p>"),
        })
        .await;
        let renderer = web.renderer();
        let began = Instant::now();
        let _ = renderer.load(&at("http://away.test/away"), None).await;
        let took = began.elapsed();
        let page = (renderer.load(&at("http://away.test/fine"), None))
            .await
            .unwrap();
        assert!(page.html.contains("all is well"), "{}", page.html);
        assert_eq!(renderer.started.load(Ordering::Relaxed), 1, "{took:?}");
        took
    }

    #[tokio::test]
    async fn a_script_that_never_returns_ends_that_load_and_not_the_renderer() {
        let _one = one_at_a_time().await;
        let took = runaway_script_ends_that_load_only("while (true) {}").await;
        assert!(took < Duration::from_secs(15), "{took:?}");
    }

    /// The page can also hook what the renderer reads of it, and a look that never returns would
    /// hold the thread for good.
    #[tokio::test]
    async fn a_page_that_hangs_a_look_at_it_ends_that_load_and_not_the_renderer() {
        let _one = one_at_a_time().await;
        for hooked in ["outerHTML", "readyState"] {
            let took = runaway_script_ends_that_load_only(&format!(
                "Object.defineProperty(document.documentElement, '{hooked}', {{ get() {{ while (true) {{}} }} }});\
                 Object.defineProperty(document, '{hooked}', {{ get() {{ while (true) {{}} }} }});"
            ))
            .await;
            assert!(took < Duration::from_secs(30), "{hooked}: {took:?}");
        }
    }

    /// A page that nests a very deep DOM by script, and one whose script recurses without end: a
    /// stack overflow ends the process, and `catch_unwind` does not see it. Neither overflowed the
    /// thread's default stack when measured (100,000 deep, in a debug build).
    async fn deep_page_ends_that_load_only(html: &str) {
        let html = html.to_owned();
        let web = Web::new(move |a| match a.path.as_str() {
            "/deep" => Reply::page(&html),
            _ => Reply::page("<p>all is well</p>"),
        })
        .await;
        let renderer = web.renderer();
        let _ = renderer.load(&at("http://deep.test/deep"), None).await;
        let page = (renderer.load(&at("http://deep.test/fine"), None))
            .await
            .unwrap();
        assert!(page.html.contains("all is well"), "{}", page.html);
        assert_eq!(renderer.started.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_dom_a_script_nests_very_deep_ends_that_load_and_not_the_process() {
        let _one = one_at_a_time().await;
        deep_page_ends_that_load_only(
            "<title>deep</title><script>let at = document.body; \
             for (let i = 0; i < 30000; i++) { const d = document.createElement('div'); \
             at.appendChild(d); at = d; }</script>",
        )
        .await;
    }

    #[tokio::test]
    async fn a_script_that_recurses_without_end_ends_that_load_and_not_the_process() {
        let _one = one_at_a_time().await;
        deep_page_ends_that_load_only(
            "<title>deep</title><script>function f() { return f() + 1; } f();</script>",
        )
        .await;
    }

    /// A document nested forty thousand deep holds the engine's thread for far longer than a
    /// load has (the time grows as the square of the depth: 20 s at twenty thousand, in a debug
    /// build), and native code is not something it can cut off. The caller gives up, and the next
    /// load is drawn by a new thread, at once. (Were obscura to stop being slow on it, the first load
    /// would end and this would show that only.)
    #[tokio::test]
    async fn a_thread_stuck_on_a_page_is_left_and_the_next_load_is_drawn_by_another() {
        let _one = one_at_a_time().await;
        let depth = 40_000;
        let html = format!(
            "<title>deep</title>{}x{}",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        let web = Web::new(move |a| match a.path.as_str() {
            "/deep" => Reply::page(&html),
            _ => Reply::page("<p>all is well</p>"),
        })
        .await;
        let renderer = web.renderer();
        let began = Instant::now();
        let first = renderer.load(&at("http://deep.test/deep"), None).await;
        let gave_up = began.elapsed();
        assert!(gave_up < Duration::from_secs(25), "{gave_up:?}");
        let page = (renderer.load(&at("http://deep.test/fine"), None))
            .await
            .unwrap();
        assert!(page.html.contains("all is well"), "{}", page.html);
        assert!(began.elapsed() < gave_up + Duration::from_secs(8));
        // A thread was replaced if the caller gave up on it, and not if the engine itself ended the
        // load (a faster machine than the one the depth was measured on).
        let gave_up_on_it = format!("{first:?}").contains("did not answer");
        let threads = renderer.started.load(Ordering::Relaxed);
        assert_eq!(threads, if gave_up_on_it { 2 } else { 1 }, "{first:?}");
    }

    /// Loads that wait for their turn are not stuck: each has its own time, however many wait
    /// before it. Three pages that each take the whole of the engine's time to cut off, a caller
    /// that would give up on the third if the wait counted, and one thread throughout.
    #[tokio::test]
    async fn a_load_that_waits_for_its_turn_does_not_count_the_wait() {
        let _one = one_at_a_time().await;
        let web = Web::new(|a| match a.path.as_str() {
            "/away" => Reply::page("<p>away</p><script>while (true) {}</script>"),
            _ => Reply::page("<p>all is well</p>"),
        })
        .await;
        let renderer = web.renderer();
        let url = at("http://away.test/away");
        let (a, b, c) = tokio::join!(
            renderer.load(&url, None),
            renderer.load(&url, None),
            renderer.load(&url, None)
        );
        for loaded in [a, b, c] {
            // Each is the engine's own cut-off of the loop, whatever it made of the page.
            if let Err(e) = loaded {
                assert!(!format!("{e:#}").contains("did not answer"), "{e:#}");
            }
        }
        assert_eq!(renderer.started.load(Ordering::Relaxed), 1);
    }

    /// Fills V8's heap to its limit, which is gigabytes: run it by name (`--ignored`). Measured: 2.5 s
    /// and 1.47 GB at its peak, in a debug build on Windows.
    #[tokio::test]
    #[ignore = "fills V8's heap to its limit, which is gigabytes"]
    async fn a_script_that_fills_the_heap_ends_that_load_and_not_the_renderer() {
        let _one = one_at_a_time().await;
        let took = runaway_script_ends_that_load_only(
            "const a = []; while (true) a.push(new Array(1e6).fill(1));",
        )
        .await;
        assert!(took < Duration::from_secs(30), "{took:?}");
    }

    /// A caller that goes away leaves its page being drawn, so the next load gets a thread, up to
    /// the cap of them; then loads fail at once, and work again when the threads have got out.
    #[tokio::test]
    async fn a_cancelled_load_takes_a_thread_up_to_the_cap_and_then_loads_fail_at_once() {
        let _one = one_at_a_time().await;
        let web = Web::new(|a| match a.path.as_str() {
            "/away" => Reply::page("<p>away</p><script>while (true) {}</script>"),
            _ => Reply::page("<p>all is well</p>"),
        })
        .await;
        let renderer = web.renderer();
        for _ in 0..THREADS {
            let waited = tokio::time::timeout(
                Duration::from_millis(300),
                renderer.load(&at("http://away.test/away"), None),
            )
            .await;
            assert!(waited.is_err(), "the page was to take longer than that");
        }
        // Four threads, each on a page that never ends, until the engine cuts it off: no more.
        let began = Instant::now();
        let held = renderer.load(&at("http://away.test/fine"), None).await;
        assert!(format!("{held:?}").contains("held up"), "{held:?}");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        // The engine cuts the pages off in a few seconds, and the renderer is itself again.
        let mut page = None;
        for _ in 0..40 {
            if let Ok(p) = renderer.load(&at("http://away.test/fine"), None).await {
                page = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let page = page.expect("the renderer works again");
        assert!(page.html.contains("all is well"), "{}", page.html);
    }

    #[test]
    fn what_the_engine_says_of_a_failure_names_no_address() {
        let said = scrub("failed for uri (https://shop.test/a?token=secret): connection reset");
        assert_eq!(said, "failed for uri (<address>): connection reset");
        assert!(!said.contains("secret"));
    }

    /// A page the site serves with its first word and ends up elsewhere by a script (the engine
    /// does not follow a `<meta http-equiv=refresh>`, which is tried too, and would be the same):
    /// the status and the headers that are judged are the last page's, and not the first's (a check
    /// behind a stub that said 200 would show as 200).
    #[tokio::test]
    async fn the_status_judged_is_that_of_the_page_it_ended_on() {
        let _one = one_at_a_time().await;
        let web = Web::new(|a| match a.path.as_str() {
            "/by-script" => Reply::page(
                "<p>stub</p><script>setTimeout(() => { location.href = '/blocked'; }, 50);</script>",
            ),
            "/by-meta" => Reply::page(
                "<p>stub</p><meta http-equiv=\"refresh\" content=\"0;url=/blocked\">",
            ),
            "/blocked" => Reply::of(403, "text/html", "<title>blocked</title><p>no entry</p>")
                .with("cf-mitigated", "challenge"),
            _ => Reply::page("<p>hi</p>"),
        })
        .await;
        let renderer = web.renderer();
        for path in ["/by-script", "/by-meta"] {
            let page = (renderer.load(&at(&format!("http://stub.test{path}")), None))
                .await
                .unwrap();
            let (status, check) = match page.url.path() {
                "/blocked" => (403, true),
                _ => (200, false),
            };
            assert_eq!(page.status, status, "{path}: {page:?}");
            assert_eq!(
                page.headers.contains("cf-mitigated: challenge"),
                check,
                "{path}"
            );
            // The script's page is the one that moves on, so that this would fail if the status
            // stayed with the first document.
            if path == "/by-script" {
                assert_eq!(page.url.path(), "/blocked", "{page:?}");
            }
        }
    }

    /// A page whose text never stops changing is read at the end of its time, as far as it got, and
    /// is not a failure.
    #[tokio::test]
    async fn a_page_that_keeps_changing_is_read_when_its_time_is_up() {
        let _one = one_at_a_time().await;
        let web = Web::new(|_| {
            Reply::page(
                "<p>always more</p><script>setInterval(() => { document.body.appendChild(\
                 document.createTextNode(' more')); }, 50);</script>",
            )
        })
        .await;
        let began = Instant::now();
        let page = (web.renderer().load(&at("http://busy.test/"), None))
            .await
            .unwrap();
        assert!(page.html.contains("always more"));
        assert!(
            began.elapsed() < Duration::from_secs(9),
            "{:?}",
            began.elapsed()
        );
    }

    /// A renderer won't start with the guard lifted, and the file of roots goes when it stops.
    #[tokio::test]
    async fn it_does_not_start_with_the_guard_lifted_and_its_roots_go_when_it_stops() {
        let _one = one_at_a_time().await;
        // SAFETY: every test that starts a renderer holds `one_at_a_time`.
        unsafe { std::env::set_var(LIFT, "1") };
        let lifted = Renderer::through("http://127.0.0.1:9");
        unsafe { std::env::remove_var(LIFT) };
        assert!(lifted.is_err());
        let web = Web::new(|_| Reply::page("<p>hi</p>")).await;
        let renderer = web.renderer();
        renderer.load(&at("http://hi.test/"), None).await.unwrap();
        let roots = std::path::PathBuf::from(std::env::var_os("SSL_CERT_FILE").unwrap());
        assert!(roots.exists(), "{roots:?}");
        renderer.stop().await;
        assert!(!roots.exists(), "{roots:?}");
    }

    #[test]
    fn the_guard_against_this_machines_network_is_never_lifted() {
        // The variable lifts every check of obscura's guard at once, so a renderer won't start with
        // it set to anything but a no.
        let lifts = |v: &str| lifts_the_guard(std::ffi::OsStr::new(v));
        for on in ["1", "true", "yes", "on", " TRUE ", "anything"] {
            assert!(lifts(on), "{on}");
        }
        for off in ["", "0", "false", "no", "off"] {
            assert!(!lifts(off), "{off}");
        }
    }

    #[test]
    fn the_roots_the_renderer_trusts_are_the_quiet_clients() {
        let pem = crate::quiet::roots_pem();
        let blocks = pem.matches("-----BEGIN CERTIFICATE-----").count();
        assert_eq!(blocks, pem.matches("-----END CERTIFICATE-----").count());
        // At least Mozilla's, and every one of them a certificate the client takes.
        assert!(blocks >= webpki_root_certs::TLS_SERVER_ROOT_CERTS.len());
        assert!(wreq::tls::trust::CertStore::from_pem_stack(pem.as_bytes()).is_ok());
    }
}
