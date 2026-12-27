//! `screenshot` in ssoxy's own browser: a real headless Chrome over its pipe, on its throwaway
//! profile, never a window, against a local page (ADR 0069). It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). `SSOXY_TEST_BROWSER` names another Chromium-based
//! browser to run it in (`brave`).
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, SHOT_SIDE, Shoot, Theme, Via};
use ssoxy_webtools::failure::{Code, Failure};
use ssoxy_webtools::page::{Page, Picture};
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
        "/red.svg" => "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>\
             <rect width='100' height='100' fill='#f00'/></svg>"
            .to_owned(),
        // A page that moves on to `/dark` once it has loaded.
        "/hop" => "<title>hop</title><script>location.replace('/dark')</script>".to_owned(),
        _ => "<title>none</title>".to_owned(),
    };
    let kind = if path.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "text/html"
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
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
    assert_eq!((got.width, got.height, got.left_out), (1280, 3080, None));
    let px = pixels(&got.data);
    assert_eq!((at(&px, 250, 3030), at(&px, 450, 3030)), (red, red));

    // Two panes: neither is the page, so the picture is the window's, and says why. One of them,
    // named, is taken whole.
    let page = take("/panes", whole(None)).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height), (1280, 800));
    assert!(got.left_out.is_some_and(|l| l.contains("`selector`")));
    let page = take("/panes", whole(Some("#left"))).await;
    let got = shot(&page);
    assert_eq!((got.width, got.height, got.left_out), (640, 2000, None));
    assert_eq!(at(&pixels(&got.data), 300, 1950), green);

    // A box that stays as it is in a taller window leaves the window as asked for, not a picture
    // that is mostly blank, and says so.
    for path in ["/fixed", "/capped"] {
        let page = take(path, whole(None)).await;
        let got = shot(&page);
        assert_eq!((got.width, got.height), (1280, 800), "{path}");
        assert!(got.left_out.is_some(), "{path}");
    }

    // Lists that never end stop, in a box of the page or in its document, and say so.
    let page = take("/feed", whole(None)).await;
    let got = shot(&page);
    assert!(got.height > 2000 && got.height <= SHOT_SIDE, "{got:?}");
    assert!(got.left_out.is_some(), "{got:?}");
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
            jpeg: true,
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

    browser.shutdown().await;
}
