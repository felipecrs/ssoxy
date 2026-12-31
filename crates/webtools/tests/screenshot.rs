//! `screenshot` in ssoxy's own browser: a real headless Chrome over its pipe, on its throwaway
//! profile, never a window, against a local page (ADR 0069, and ADR 0097 for SVG). It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). `SSOXY_TEST_BROWSER` names another Chromium-based
//! browser to run it in (`brave`).
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, SHOT_SIDE, Shoot, ShotFormat, Theme, Via};
use ssoxy_webtools::failure::{Code, Failure};
use ssoxy_webtools::page::{Page, Picture};
use ssoxy_webtools::sites::Sites;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use url::Url;

/// `/page` is 1280 wide and 3000 tall: a red box at 100,50 of 600 by 300, with a blue one of 200
/// by 100 at 0,400 that a script adds after 1.2 s. `/screen` writes what the page sees of its
/// window and its screen. `/huge` is a box of 7000 by 7000. `/dark` has a style for each colour
/// scheme and says what a script asked for the scheme in `<head>`, once the page was parsed and
/// when it loaded. `/plain` has only `color-scheme: light dark`. `/hop` goes to `/dark`, and
/// `/frame` frames it from another site. `/app`, `/panes` and `/feed` scroll inside elements of
/// their own, `/lazy` and `/endless` load more as they are scrolled, and `/red.svg` is a red
/// square.
fn lab() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || answer(conn));
        }
    });
    port
}

fn answer(mut conn: TcpStream) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut port = "";
    let mut host = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(h) = line.strip_prefix("Host: ") {
            host = h.trim().to_owned();
        }
    }
    if let Some((_, p)) = host.rsplit_once(':') {
        port = p;
    }
    // What a picture of an SVG must never ask for.
    if path.starts_with("/evil") {
        HITS.lock().unwrap().push(path.clone());
    }
    if path == "/inter.ttf" {
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../overlay/assets/Inter-Regular-subset.ttf"
        ))
        .expect("the overlay's font");
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: font/ttf\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            font.len()
        );
        let _ = conn.write_all(head.as_bytes());
        let _ = conn.write_all(&font);
        return;
    }
    let style = "<style>body{margin:0;background:#fff}div{position:absolute}</style>";
    let body = match path.as_str() {
        "/page" => format!(
            "<title>shot</title>{style}<main>A page with a box.</main>\
             <div id=box style='left:100px;top:50px;width:600px;height:300px;background:#f00'></div>\
             <div style='top:2990px;height:10px;width:10px'></div>\
             <script>setTimeout(() => {{ const d = document.createElement('div'); d.id = 'late'; \
             d.style.cssText = 'left:0;top:400px;width:200px;height:100px;background:#00f'; \
             document.body.append(d) }}, 1200)</script>"
        ),
        // 4000 tall, with a blue box of 300 by 200 at 0,2000 that `#far` scrolls the window to, and
        // a hidden one.
        "/far" => format!(
            "<title>far</title>{style}<main>A far box.</main>\
             <div id=far style='left:0;top:2000px;width:300px;height:200px;background:#00f'></div>\
             <div id=hidden style='display:none'></div>\
             <div style='top:3990px;height:10px;width:10px'></div>"
        ),
        // A script that adds an element every 0.6 s, the fifth a blue box of 200 by 100 at 0,400:
        // the page's text stands still from the start, so only the wait for a quiet page takes
        // the picture with the last one.
        "/slow" => format!(
            "<title>slow</title>{style}<main>A slow box.</main>\
             <script>let n = 0; const t = setInterval(() => {{ const d = document.createElement('div'); \
             d.style.cssText = ++n == 5 ? 'left:0;top:400px;width:200px;height:100px;background:#00f' \
             : 'width:1px;height:1px'; document.body.append(d); if (n == 5) clearInterval(t) }}, 600)</script>"
        ),
        "/screen" => format!(
            "<title>screen</title>{style}<main id=m></main><script>m.textContent = [screen.width, \
             screen.height, innerWidth, innerHeight, devicePixelRatio]\
             .join(',')</script>"
        ),
        "/huge" => format!(
            "<title>huge</title>{style}<main>big</main>\
             <div id=huge style='width:7000px;height:7000px;background:#0a0'></div>"
        ),
        // A page that has a dark style of its own: a white body that is #123456 in the dark, and a
        // box of 600 by 300 that is red in the light and green in the dark. The scheme a script
        // reads in `<head>` is the one the page's first paint is made with.
        "/dark" => "<title>dark</title><meta name=color-scheme content='light dark'>\
             <style>body{margin:0;background:#fff}div{position:absolute;left:100px;top:50px;\
             width:600px;height:300px;background:#f00}div+div{top:2990px;left:0;width:10px;height:10px}\
             @media (prefers-color-scheme: dark){body{background:#123456}div{background:#0f0}}</style>\
             <script>const q = matchMedia('(prefers-color-scheme: dark)'); const seen = [q.matches]; \
             q.onchange = () => seen.push(q.matches); \
             addEventListener('load', () => { seen.push(q.matches); m.textContent = seen.join() })</script>\
             <main id=m></main><div id=box></div><div></div>"
            .to_owned(),
        // The page's own `color-scheme` and nothing else: the canvas and a text area change.
        "/plain" => "<title>plain</title><meta name=color-scheme content='light dark'>\
             <main>Plain.</main>\
             <textarea style='position:absolute;left:600px;top:100px;width:200px;height:100px'>\
             </textarea>"
            .to_owned(),
        // `/dark` in a frame of another site (`localhost` for `127.0.0.1`), which has a process of
        // its own.
        "/frame" => format!(
            "<title>frame</title>{style}\
             <iframe src='http://localhost:{port}/dark' style='position:absolute;left:0;top:0;\
             width:900px;height:400px;border:0'></iframe>"
        ),
        // An app: its document is the window's height, and a box under the header scrolls 3000
        // pixels, with a red square and a lazy image at their bottom. The narrow menu beside it
        // scrolls too, and so does a closed drawer over all of it, which shows nothing.
        "/app" => "<title>app</title><style>body{margin:0;height:100vh;overflow:hidden}\
             header{height:80px}nav,#main{position:absolute;top:80px;bottom:0;overflow:auto}\
             nav{left:0;width:200px}#main{left:200px;right:0}#tall{position:relative;height:3000px}\
             #tall>*{position:absolute;top:2900px;width:100px;height:100px}</style>\
             <header>An app.</header><nav><div style='height:2000px'>Menu</div></nav>\
             <div id=main><div id=tall><div style='left:0;background:#f00'></div>\
             <img loading=lazy src=/red.svg style='left:200px'></div></div>\
             <div style='position:fixed;inset:0;overflow:auto;visibility:hidden'>\
             <div style='height:9000px'></div></div>"
            .to_owned(),
        // Two panes, each with 2000 pixels in a window's height, green at the bottom.
        "/panes" => "<title>panes</title><style>body{margin:0}\
             section{float:left;width:640px;height:100vh;overflow:auto}\
             section>div{height:1900px}section>p{margin:0;height:100px;background:#0f0}</style>\
             <section id=left><div>List</div><p></section><section><div>Reader</div><p></section>"
            .to_owned(),
        // A box that holds 5000 pixels and doesn't grow with the window: of a fixed height, or
        // one the window's up to 900.
        "/fixed" | "/capped" => format!(
            "<title>fixed</title><style>body{{margin:0}}main{{overflow:auto;{}}}</style>\
             <main><div style='height:5000px'>Fixed.</div></main>",
            if path == "/fixed" {
                "height:600px"
            } else {
                "height:100vh;max-height:900px"
            }
        ),
        // An app whose box adds 1000 pixels each time its end is seen, without end.
        "/feed" => "<title>feed</title><style>body{margin:0}#main{height:100vh;overflow:auto}\
             .more{height:1000px}</style><div id=main><div class=more>Feed</div>\
             <div class=more></div><i id=end>.</i></div>\
             <script>new IntersectionObserver((seen) => { if (seen[0].isIntersecting) { \
             const d = document.createElement('div'); d.className = 'more'; end.before(d) } })\
             .observe(end)</script>"
            .to_owned(),
        // A document with a box of a window's height, a box that a script paints red once it is
        // seen, and a lazy image far below both. At `/locked` it can't be scrolled by hand, under
        // a dialog that scrolls.
        "/lazy" | "/locked" => "<title>lazy</title><style>body{margin:0;height:5500px}\
             div,img{position:absolute;left:0;width:100px;height:100px}</style>\
             <main>Lazy.</main><div style='top:100px;height:100vh;background:#0f0'></div>\
             <div id=seen style='top:2500px'></div><img loading=lazy src=/red.svg style='top:5000px'>\
             <script>new IntersectionObserver((e) => { if (e[0].isIntersecting) \
             seen.style.background = '#f00' }).observe(seen)</script>"
            .to_owned()
            + if path == "/locked" {
                "<style>body{overflow:hidden}</style>\
                 <section style='position:fixed;top:0;left:0;right:0;height:600px;overflow:auto'>\
                 <p style='height:2000px'>A dialog.</section>"
            } else {
                ""
            },
        // A document that adds 1000 pixels whenever it is scrolled near its end, without end.
        "/endless" => "<title>endless</title><style>body{margin:0}div{height:1000px}</style>\
             <div>Endless.</div><script>addEventListener('scroll', () => { \
             if (scrollY + 2 * innerHeight > document.body.scrollHeight) \
             document.body.append(document.createElement('div')) })</script>"
            .to_owned(),
        // A chart that only this page's styles draw: a variable, `currentColor`, classes, a
        // gradient that an outside style sheet names, a `<symbol>` and a sprite file from
        // elsewhere, a web font and HTML in a `foreignObject`, on a dark page.
        "/svg" => "<title>svg</title><meta name=color-scheme content=dark>\
             <link rel=stylesheet href=/svg.css><style>:root{--accent:#00f}\
             body{margin:0;background:#123456}</style>\
             <svg width=0 height=0 style=position:absolute><linearGradient id=grad><stop offset=0 stop-color='#f00'/>\
             <stop offset=1 stop-color='#0f0'/></linearGradient><symbol id=ico viewBox='0 0 10 10'>\
             <rect width=10 height=10 /></symbol></svg>\
             <div><svg id=chart width=300 height=200>\
             <rect x=10 y=10 width=50 height=50 fill='var(--accent)'/>\
             <rect class=paint x=70 y=10 width=50 height=50 />\
             <rect x=130 y=10 width=50 height=50 fill=currentColor />\
             <rect class=grad x=190 y=10 width=100 height=50 />\
             <use class=used href='#ico' x=10 y=70 width=40 height=40 />\
             <use href='/sprite.svg#s' x=70 y=70 width=40 height=40 />\
             <text class=label x=10 y=140>Revenue 1234</text>\
             <foreignObject x=10 y=150 width=200 height=40><div class=tag>Label</div>\
             </foreignObject></svg></div>"
            .to_owned(),
        "/svg.css" => "#chart{color:#0ff}.paint{fill:#ff0;stroke:#fff;stroke-width:4px}\
             .grad{fill:url(#grad)}.used{fill:#f0f}@font-face{font-family:'Lab Inter';\
             src:url(/inter.ttf)}.label{font:24px 'Lab Inter';fill:#fff}\
             .tag{background:#800;color:#fff;font:14px sans-serif;width:80px;padding:4px}"
            .to_owned(),
        "/sprite.svg" => "<svg xmlns='http://www.w3.org/2000/svg'><symbol id='s' \
             viewBox='0 0 10 10'><circle cx='5' cy='5' r='5' fill='url(#dot) #fa0'/></symbol>\
             <linearGradient id='dot'><stop stop-color='#fa0'/></linearGradient></svg>"
            .to_owned(),
        "/out.svg" => OUT.lock().unwrap().clone(),
        // Everything that would run or load from outside, and elements that are no `<svg>`.
        "/hostile" => r##"<title>hostile</title>
             <svg id=evil width=100 height=100 onload="window.x=1">
             <script>window.ran=1</script>
             <style>rect{stroke:url(//evil.invalid/s.svg#s)}</style>
             <rect width=100 height=100 onclick="window.x=1" style="fill:url(http://evil.invalid/p.svg#p)"/>
             <a href="javascript:alert(2)" xlink:href="javascript:alert(3)"><text y=20>link</text></a>
             <image href="http://evil.invalid/i.png" width=10 height=10></image>
             <image href="data:image/svg+xml,<svg onload=alert(4)/>"></image>
             <animate attributeName=href to="javascript:alert(5)"></animate>
             <set attributeName=onmouseover to="alert(6)"></set>
             <path fill="u\72l(http://evil.invalid/e.svg#e)" d="M0 0h1"/>
             <circle filter="url(http://evil.invalid/f.svg#f)" r=1 />
             <use href="data:image/svg+xml;base64,PHN2Zy8+#x"></use>
             <use href="http://evil.invalid/sprite.svg#s"></use>
             <foreignObject width=100 height=50><div onmouseover="window.x=7">
             <img src="http://evil.invalid/j.png" onerror="window.x=8">
             <iframe src="http://evil.invalid/"></iframe>
             <table background="http://evil.invalid/bg.png"><tr><td>cell</td></tr></table>
             </div></foreignObject></svg>
             <canvas id=cv width=10 height=10></canvas>
             <div id=wrap><svg width=10 height=10><g id=inner><rect width=1 height=1 /></g></svg></div>"##
            .to_owned(),
        // What an author wrote in a form that hides its address from a search for `url(`, on
        // what is brought along from the page and from a sprite file, with attributes of HTML,
        // an element of HTML that a reference names, and text that only a `<symbol>` has.
        "/leak" => "<title>leak</title><style>.t{font:30px monospace}</style>\
             <div id=account><span>balance 9999</span></div>\
             <svg width=0 height=0 style=position:absolute><symbol id=s viewBox='0 0 10 10'>\
             <rect width=10 height=10 style='mask-image: v\\61r(--n, u\\72l(/evil1.png))'/>\
             <rect width=10 height=10 style='mask-image: image-set(\"/evil2.png\" 1x)'/></symbol>\
             <symbol id=word overflow=visible><text class=t y=30>Hello</text></symbol></svg>\
             <svg id=chart width=200 height=100><use href='#s' width=50 height=50 />\
             <use href='/leak.svg#t' x=50 width=50 height=50 /><use href='#word' y=50 />\
             <rect width=10 height=10 fill='url(#account) red' ping='javascript:alert(1)' \
             srcset='/evil3.png' formaction='javascript:alert(2)'/></svg>"
            .to_owned(),
        "/leak.svg" => "<svg xmlns='http://www.w3.org/2000/svg'><symbol id='t' viewBox='0 0 10 10'>\
             <rect width='10' height='10' mask='var(--n, u\\72l(/evil4.png))'/>\
             <rect width='10' height='10' style='mask-image: env(nope, u\\72l(/evil5.png))'/>\
             <rect width='10' height='10' mask='v\\61r(--n, u\\72l(/evil6.png))'/>\
             <rect width='10' height='10' mask='var(--n, image\\2dset(\"/evil7.png\" 1x))'/>\
             <rect width='10' height='10' mask='var(--n, url(/evil8.png))'/>\
             <rect width='10' height='10' style='--n: url(/evil9.png); mask-image: var(--n)'/>\
             </symbol></svg>"
            .to_owned(),
        // Centred by moving itself back half its size, in a style sheet and in an attribute.
        "/centred" => "<title>centred</title><style>body{margin:0}div{position:relative;\
             width:200px;height:200px}svg{position:absolute;left:50%;top:50%}\
             #css{transform:translate(-50%,-50%) rotate(180deg)}\
             #turn{translate:-50% -50%;rotate:180deg}#flip{translate:-50% -50%;scale:1 -1}</style>\
             <div><svg id=turn width=100 height=100><rect width=100 height=50 fill='#f00'/></svg></div>\
             <div><svg id=flip width=100 height=100><rect width=100 height=50 fill='#f00'/></svg></div>\
             <div><svg id=css width=100 height=100><rect width=100 height=50 fill='#f00'/></svg></div>\
             <div><svg id=attr width=100 height=100 transform='translate(-50 -50)'>\
             <rect width=100 height=50 fill='#f00'/></svg></div>"
            .to_owned(),
        // A sprite file that takes its colours from a variable, with a colour to fall back to.
        "/vars" => "<title>vars</title><style>body{margin:0}</style><svg id=v width=100 height=100>\
             <use href='/vars.svg#i' width=100 height=100 /></svg>"
            .to_owned(),
        "/vars.svg" => "<svg xmlns='http://www.w3.org/2000/svg'><symbol id='i' viewBox='0 0 10 10'>\
             <rect width='10' height='5' fill='var(--one, #f00)'/>\
             <rect y='5' width='10' height='5' style='fill: var(--two, #0a0)'/></symbol></svg>"
            .to_owned(),
        // A page that is itself an SVG file.
        "/doc.svg" => "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>\
             <style>rect{fill:#0a0}</style><rect width='50' height='50'/></svg>"
            .to_owned(),
        "/red.svg" => "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>\
             <rect width='100' height='100' fill='#f00'/></svg>"
            .to_owned(),
        // An account menu (red, its name fixed outside it), one in a shadow tree (blue) that the
        // page's own `!important` shows, and a box that is not private (green), under a policy that
        // allows no inline style.
        "/private" => "<title>private</title><link rel=stylesheet href=/private.css>\
             <main>A page with an account menu.</main><div id=who><span></span></div>\
             <div id=host></div><div id=kept></div><script src=/private.js></script>"
            .to_owned(),
        "/private.css" => "body{margin:0;background:#fff}div{position:absolute;top:0;width:200px;\
             height:100px}#who{left:0;background:#f00}#who span{position:fixed;left:0;top:300px;\
             width:200px;height:100px;background:#f00;visibility:visible;opacity:1}\
             #host{left:300px}#kept{left:600px;background:#0f0}"
            .to_owned(),
        "/private.js" => "const root = document.getElementById('host').attachShadow({mode: 'open'}); \
             const sheet = new CSSStyleSheet(); sheet.replaceSync('.city{width:200px;height:100px;\
             background:#00f;opacity:1!important}'); root.adoptedStyleSheets = [sheet]; \
             const d = document.createElement('div'); d.className = 'city'; root.append(d);"
            .to_owned(),
        // A page that moves on to `/dark` once it has loaded.
        "/hop" => "<title>hop</title><script>location.replace('/dark')</script>".to_owned(),
        _ => "<title>none</title>".to_owned(),
    };
    let kind = if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".css") {
        "text/css"
    } else if path.ends_with(".js") {
        "text/javascript"
    } else {
        "text/html"
    };
    let csp = match path.as_str() {
        "/private" => "Content-Security-Policy: style-src 'self'; script-src 'self'\r\n",
        _ => "",
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{csp}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(reply.as_bytes());
}

fn kind() -> BrowserKind {
    let named = std::env::var("SSOXY_TEST_BROWSER").unwrap_or_else(|_| "chrome".into());
    <BrowserKind as clap::ValueEnum>::from_str(&named, true).expect("a browser's name")
}

/// The pixels of a PNG, as RGBA rows: (width, height, bytes).
fn pixels(data: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .expect("a PNG");
    let mut buf = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut buf).expect("its pixels");
    let (w, h) = (info.width, info.height);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()]
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        other => panic!("a picture of colour type {other:?}"),
    };
    (w, h, rgba)
}

fn at(px: &(u32, u32, Vec<u8>), x: u32, y: u32) -> [u8; 3] {
    let i = ((y * px.0 + x) * 4) as usize;
    [px.2[i], px.2[i + 1], px.2[i + 2]]
}

fn shot(page: &Page) -> &Picture {
    page.shot.as_deref().expect("a picture")
}

/// One test: the browser is slow to start, and each start would pay it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_of_the_window_an_element_and_the_whole_page() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let port = lab();
    let url = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
    let browser = Browser::new(kind(), None, Via::Own);
    let take = async |path: &str, shoot: Shoot| {
        let load = Load {
            ready: shoot.selector.clone(),
            shoot: Some(Box::new(shoot)),
            isolated: true,
            ..Load::default()
        };
        browser.open(&url(path), load).await.unwrap()
    };

    let by = |selector: &str| Shoot {
        selector: Some(selector.into()),
        ..Shoot::default()
    };

    // The window, 1280 by 800 as asked for: the red box is where the page put it.
    let page = take("/page", Shoot::default()).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height, got.mime), (1280, 800, "image/png"));
    let px = pixels(&got.data);
    assert_eq!((px.0, px.1), (1280, 800));
    assert_eq!(at(&px, 300, 200), [255, 0, 0]);
    assert_eq!(at(&px, 50, 200), [255, 255, 255]);

    // A page that is still drawing itself is waited for, and then pictured.
    let page = take("/slow", Shoot::default()).await;
    assert_eq!(at(&pixels(&shot(&page).data), 100, 450), [0, 0, 255]);

    // A window that the address scrolled (`#far`) is pictured as it shows, not as the page's top;
    // and an element in it, and one past it, come out at their own size.
    let page = take("/far#far", Shoot::default()).await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1), (1280, 800));
    assert_eq!(at(&px, 10, 10), [0, 0, 255]);
    assert_eq!(at(&px, 600, 10), [255, 255, 255]);
    for path in ["/far#far", "/far"] {
        let page = take(path, by("#far")).await;
        let px = pixels(&shot(&page).data);
        assert_eq!((px.0, px.1), (300, 200), "{path}");
        assert_eq!(at(&px, 0, 0), [0, 0, 255], "{path}");
        assert_eq!(at(&px, 299, 199), [0, 0, 255], "{path}");
    }

    // A selector the browser can't parse fails at once, as the agent's mistake.
    let load = Load {
        ready: Some("a[".into()),
        shoot: Some(Box::new(by("a["))),
        isolated: true,
        ..Load::default()
    };
    let started = std::time::Instant::now();
    let e = browser.open(&url("/far"), load).await.unwrap_err();
    assert_eq!(Failure::of(&e).code, Code::InvalidInput, "{e:#}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));

    // An element with no size shows nothing, so it is no picture.
    let page = take("/far", by("#hidden")).await;
    assert!(page.shot.is_none());

    // The page sees the window it has, and the desktop's screen it always shows (ADR 0026).
    let page = take("/screen", Shoot::default()).await;
    assert!(page.html.contains("1920,1080,1280,800,1"), "{}", page.html);
    let page = take(
        "/screen",
        Shoot {
            width: 375,
            height: 667,
            ..Shoot::default()
        },
    )
    .await;
    assert!(page.html.contains("1920,1080,375,667,1"), "{}", page.html);
    assert_eq!((shot(&page).width, shot(&page).height), (375, 667));

    // An element, cut out of the page at its own size.
    let page = take("/page", by("#box")).await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1), (600, 300));
    assert_eq!(at(&px, 0, 0), [255, 0, 0]);
    assert_eq!(at(&px, 599, 299), [255, 0, 0]);

    // One that a script adds later is waited for.
    let page = take("/page", by("#late")).await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1), (200, 100));
    assert_eq!(at(&px, 100, 50), [0, 0, 255]);

    // One that is not there is no picture, and the page is still read.
    let page = take("/page", by("#nothing-here")).await;
    assert!(page.shot.is_none());
    assert!(page.html.contains("A page with a box"));

    // The whole page, past the window.
    let page = take(
        "/page",
        Shoot {
            full_page: true,
            ..Shoot::default()
        },
    )
    .await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1), (1280, 3000));
    assert!(!shot(&page).cut);

    let whole = |selector: Option<&str>| Shoot {
        selector: selector.map(Into::into),
        full_page: true,
        ..Shoot::default()
    };
    let (red, green) = ([255, 0, 0], [0, 255, 0]);

    // A page that scrolls in one box of its own is pictured with all the box holds, the header
    // with it, and the lazy image at its end.
    let page = take("/app", whole(None)).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height), (1280, 3080));
    assert!(got.left_out.is_empty());
    let px = pixels(&got.data);
    assert_eq!((at(&px, 250, 3030), at(&px, 450, 3030)), (red, red));

    // Two panes: neither is the page, so the picture is the window's, and says why. One of them,
    // named, is taken whole.
    let page = take("/panes", whole(None)).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height), (1280, 800));
    assert!(got.left_out.iter().any(|l| l.contains("`selector`")));
    let page = take("/panes", whole(Some("#left"))).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height), (640, 2000));
    assert!(got.left_out.is_empty());
    assert_eq!(at(&pixels(&got.data), 300, 1950), green);

    // A box that stays as it is in a taller window leaves the window as asked for, not a picture
    // that is mostly blank, and says so.
    for path in ["/fixed", "/capped"] {
        let page = take(path, whole(None)).await;
        let got = shot(&page);
        assert_eq!((got.width, got.height), (1280, 800), "{path}");
        assert!(!got.left_out.is_empty(), "{path}");
    }

    // Lists that never end stop, in a box of the page or in its document, and say so.
    let page = take("/feed", whole(None)).await;
    let got = shot(&page);
    assert!(got.height > 2000 && got.height <= SHOT_SIDE, "{got:?}");
    assert!(!got.left_out.is_empty(), "{got:?}");
    let page = take("/endless", whole(None)).await;
    let got = shot(&page);
    assert_eq!((got.height, got.cut), (SHOT_SIDE, true));

    // A document that scrolls is scrolled once, so what loads when seen is there, and its window
    // stays as asked for: the box of a window's height is still 800. The same when a dialog locks
    // it, however much of the window the dialog's own box takes.
    for path in ["/lazy", "/locked"] {
        let page = take(path, whole(None)).await;
        let got = shot(&page);
        assert_eq!((got.width, got.height), (1280, 5500), "{path}");
        let px = pixels(&got.data);
        let loaded = (at(&px, 50, 2550), at(&px, 50, 5050));
        assert_eq!(loaded, (red, red), "{path}");
        let banner = (at(&px, 50, 850), at(&px, 50, 950));
        assert_eq!(banner, (green, [255; 3]), "{path}");
    }

    // JPEG is the other format.
    let page = take(
        "/page",
        Shoot {
            format: ShotFormat::Jpeg,
            ..Shoot::default()
        },
    )
    .await;
    assert_eq!(shot(&page).mime, "image/jpeg");
    assert_eq!(shot(&page).data[..2], [0xff, 0xd8]);

    // An element larger than the most a picture takes is cut at its top left.
    let page = take("/huge", by("#huge")).await;
    let got = shot(&page);
    assert_eq!(
        (got.width, got.height, got.cut),
        (SHOT_SIDE, SHOT_SIDE, true)
    );

    // The colour scheme the page is asked for is the one its first script and its first paint
    // see (ADR 0069). Measured in Chrome 159 on Windows 11 with its apps theme set to dark: the
    // page's background is #123456 in the dark and white in the light, and with none asked for, the
    // browser's own, which there is dark.
    let themed = |theme| Shoot {
        theme,
        ..Shoot::default()
    };
    let (light, dark) = (Some(Theme::Light), Some(Theme::Dark));
    let (white, navy) = ([255; 3], [18, 52, 86]);
    // The browser's own, taken before any scheme is asked for in this browser, and again after
    // each: a scheme that stayed behind would show. What the page's script read, and what it drew.
    let unset = async || {
        let page = take("/dark", themed(None)).await;
        let read = page.html.contains("id=\"m\">true,true<");
        (read, at(&pixels(&shot(&page).data), 900, 600))
    };
    let own = unset().await;
    assert_eq!(own.1, if own.0 { navy } else { white });
    // What the page's script saw, in `<head>` and once loaded: one answer, never a switch.
    for (theme, seen, bg, box_) in [
        (light, "false,false", white, red),
        (dark, "true,true", navy, green),
    ] {
        let page = take("/dark", themed(theme)).await;
        assert!(
            page.html.contains(&format!("id=\"m\">{seen}<")),
            "{}",
            page.html
        );
        let px = pixels(&shot(&page).data);
        assert_eq!(at(&px, 900, 600), bg, "{theme:?}");
        assert_eq!(at(&px, 300, 200), box_, "{theme:?}");
        assert_eq!(unset().await, own, "after {theme:?}");
    }
    // A page that moves on to another keeps it, and one element of it and the whole page do too.
    let page = take("/hop", themed(dark)).await;
    assert!(page.html.contains("id=\"m\">true,true<"), "{}", page.html);
    let page = take(
        "/dark",
        Shoot {
            selector: Some("#box".into()),
            ..themed(dark)
        },
    )
    .await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1, at(&px, 300, 150)), (600, 300, green));
    let page = take(
        "/dark",
        Shoot {
            full_page: true,
            ..themed(dark)
        },
    )
    .await;
    let px = pixels(&shot(&page).data);
    assert_eq!((px.0, px.1), (1280, 3000));
    assert_eq!((at(&px, 900, 2900), at(&px, 300, 200)), (navy, green));
    // A page that only says it can be drawn in either has the browser's canvas and controls, whose
    // greys are the browser's to choose: close to what Chrome 159 drew, not exact.
    let near = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2);
    for (theme, canvas, control) in [(light, white, white), (dark, [18; 3], [59; 3])] {
        let page = take("/plain", themed(theme)).await;
        let px = pixels(&shot(&page).data);
        let (got_canvas, got_control) = (at(&px, 900, 600), at(&px, 700, 150));
        assert!(near(got_canvas, canvas), "{theme:?}: canvas {got_canvas:?}");
        assert!(near(got_control, control), "{theme:?}: {got_control:?}");
    }
    // One with no style for the dark stays as it is: `dark` asks the page, it doesn't darken it.
    let page = take("/page", themed(dark)).await;
    assert_eq!(at(&pixels(&shot(&page).data), 900, 600), white);
    // A frame of another site, in a process of its own, is asked too.
    for (theme, box_) in [(light, red), (dark, green)] {
        let page = take("/frame", themed(theme)).await;
        let got = at(&pixels(&shot(&page).data), 300, 200);
        assert_eq!(got, box_, "{theme:?}: the frame's box");
    }

    // What a site file marks `private` is blank, in the document and in a shadow tree, what is
    // fixed outside it too; everything else stays where it was. Not so with `show_private`.
    let file = r##"{"entries": [{"id": "lab", "name": "Lab", "kind": "shop",
        "url": "http://127.0.0.1/{query}", "each": "li", "private": ["#who", ".city"]}]}"##;
    let private = std::sync::Arc::new(Sites::parse(file).unwrap().private());
    for (private, show) in [(private.clone(), false), (Default::default(), true)] {
        let load = Load {
            shoot: Some(Box::new(Shoot::default())),
            private,
            isolated: true,
            ..Load::default()
        };
        let page = browser.open(&url("/private"), load).await.unwrap();
        let px = pixels(&shot(&page).data);
        let (account, fixed, city, kept) = (
            at(&px, 100, 50),
            at(&px, 100, 350),
            at(&px, 400, 50),
            at(&px, 700, 50),
        );
        let blue = [0, 0, 255];
        let want = match show {
            true => (red, red, blue, green),
            false => (white, white, white, green),
        };
        assert_eq!((account, fixed, city, kept), want, "show: {show}");
    }

    browser.shutdown().await;
}

/// The requests for `/evil…`, which only a load from outside makes.
static HITS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The SVG that `/out.svg` serves.
static OUT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The share of pixels that differ by more than the edge of a letter would.
fn differing(a: &[u8], b: &[u8]) -> f64 {
    let (a, b) = (pixels(a), pixels(b));
    assert_eq!((a.0, a.1), (b.0, b.1));
    let far = (a.2.chunks(4).zip(b.2.chunks(4)))
        .filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 48))
        .count();
    far as f64 / f64::from(a.0 * a.1)
}

/// ADR 0097: an `<svg>` element comes back as a file that draws the same on its own, with nothing
/// in it that runs or loads.
#[tokio::test(flavor = "multi_thread")]
async fn an_svg_element_stands_alone() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let port = lab();
    let browser = Browser::new(kind(), None, Via::Own);
    let take = async |path: &str, selector: &str, format: ShotFormat, file: bool| {
        let url = Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        let shoot = Shoot {
            selector: Some(selector.into()),
            format,
            file,
            ..Shoot::default()
        };
        let load = Load {
            ready: shoot.selector.clone(),
            shoot: Some(Box::new(shoot)),
            isolated: true,
            ..Load::default()
        };
        let page = browser.open(&url, load).await.unwrap();
        shot(&page).clone()
    };
    let text = |p: &Picture| String::from_utf8(p.data.clone()).unwrap();

    let original = take("/svg", "#chart", ShotFormat::Png, false).await;
    // A file carries the font; an answer pins the text's width instead, and names the font.
    let saved = take("/svg", "#chart", ShotFormat::Svg, true).await;
    assert_eq!(
        (saved.width, saved.height, saved.mime, &saved.no_svg),
        (300, 200, "image/svg+xml", &None)
    );
    assert!(saved.left_out.is_empty(), "{:?}", saved.left_out);
    let file = text(&saved);
    for has in [
        r#"@font-face{font-family:"Lab Inter""#,
        "src:url(data:font/ttf;base64,",
        r#"<linearGradient id="grad">"#,
        r#"<symbol id="ico""#,
        r#"<symbol id="s""#,
        // What the sprite file itself names.
        r#"<linearGradient id="dot">"#,
        r##"href="#s""##,
        "url(&quot;#grad&quot;)",
    ] {
        assert!(
            file.contains(has),
            "{has}: {}",
            &file[..file.len().min(3000)]
        );
    }
    assert!(
        !file.contains("var(") && !file.contains("127.0.0.1"),
        "{file:.3000}"
    );
    let answered = take("/svg", "#chart", ShotFormat::Svg, false).await;
    let answer = text(&answered);
    assert!(
        !answer.contains("base64") && answer.contains("textLength=\""),
        "{answer}"
    );
    assert!(
        answered.left_out.iter().any(|w| w.contains("Lab Inter")),
        "{answered:?}"
    );

    // Alone, it draws what the page drew.
    for svg in [file, answer] {
        let fonts = svg.contains("base64");
        *OUT.lock().unwrap() = svg;
        let alone = take("/out.svg", "svg", ShotFormat::Png, false).await;
        let far = differing(&original.data, &alone.data);
        // Without the font, the letters' shapes differ.
        assert!(
            far < if fonts { 0.01 } else { 0.05 },
            "fonts {fonts}: {far}"
        );
    }

    // Nothing that runs or loads comes along.
    let got = take("/hostile", "#evil", ShotFormat::Svg, true).await;
    let svg = text(&got);
    assert!(svg.starts_with("<svg") && svg.contains(">cell<"), "{svg}");
    for bad in [
        "<script",
        "<style",
        "onload",
        "onclick",
        "onmouseover",
        "onerror",
        "javascript:",
        "evil.invalid",
        "<iframe",
        "<img",
        "<animate",
        "<set",
        "background=",
        "data:image/svg",
    ] {
        assert!(!svg.contains(bad), "{bad}: {svg}");
    }
    for said in ["can't be copied", "outside the SVG", "links were taken off"] {
        assert!(
            got.left_out.iter().any(|w| w.contains(said)),
            "{said}: {:?}",
            got.left_out
        );
    }

    // What has no SVG says why.
    for (selector, why) in [
        ("#cv", "<canvas>, which holds only pixels"),
        ("#wrap", "with 1 <svg> inside"),
        ("#inner", "inside an <svg>"),
    ] {
        let got = take("/hostile", selector, ShotFormat::Svg, false).await;
        assert!(got.data.is_empty());
        let said = got.no_svg.expect("a reason");
        assert!(said.contains(why), "{selector}: {said}");
    }

    // However an address is written, opening the SVG asks for nothing.
    let svg = text(&take("/leak", "#chart", ShotFormat::Svg, true).await);
    // Time for what a style asks for after the load.
    let settle = || tokio::time::sleep(std::time::Duration::from_secs(1));
    settle().await;
    assert!(!HITS.lock().unwrap().is_empty(), "the page itself asks");
    *OUT.lock().unwrap() = svg.clone();
    HITS.lock().unwrap().clear();
    take("/out.svg", "svg", ShotFormat::Png, false).await;
    settle().await;
    assert_eq!(*HITS.lock().unwrap(), Vec::<String>::new(), "{svg}");
    for bad in ["javascript:", "ping=", "srcset", "formaction", "balance"] {
        assert!(!svg.contains(bad), "{bad}: {svg}");
    }
    // The text that came with the `<symbol>` keeps its font.
    assert!(svg.contains("monospace"), "{svg}");

    // Where the page put the `<svg>` is not part of it, and a page that is an SVG is one too.
    for (path, selector) in [
        ("/centred", "#css"),
        ("/centred", "#attr"),
        ("/centred", "#turn"),
        ("/centred", "#flip"),
        ("/vars", "#v"),
        ("/doc.svg", "svg"),
    ] {
        let page = take(path, selector, ShotFormat::Png, false).await;
        let got = take(path, selector, ShotFormat::Svg, false).await;
        assert_eq!(got.no_svg, None, "{path} {selector}");
        *OUT.lock().unwrap() = text(&got);
        let alone = take("/out.svg", "svg", ShotFormat::Png, false).await;
        let far = differing(&page.data, &alone.data);
        assert!(far < 0.01, "{path} {selector}: {far} {}", text(&got));
    }

    browser.shutdown().await;
}
