//! `ssoxy --browser firefox` against a real headless Firefox on a throwaway profile, driven
//! over WebDriver BiDi, against the fake upstream from core's test harness. Firefox logs in to the
//! upstream in a normal tab, in a container tab, and in a frame under another site; ssoxy must send
//! only what the normal tab would: the persistent cookie from `cookies.sqlite` and the session-only
//! one from the session store, read while Firefox runs. It needs Firefox, and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI), so a routine `mise run check` never launches a
//! browser on the developer's machine. Which profile ssoxy reads is also tested without Firefox,
//! on cookie databases written here.
use serde_json::{Value, json};
use ssoxy_core::config::Browser;
use ssoxy_core::testkit as common;
use std::mem::DropGuard;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

fn firefox() -> Option<PathBuf> {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return None;
    }
    let exe = ssoxy_core::browser::executable(Browser::Firefox);
    Some(exe.unwrap_or_else(|e| panic!("{e:#}")))
}

/// Points `cmd` at the home directory `home`, where Firefox's profiles are on this OS: rookie finds
/// them from `HOME`, or `APPDATA` on Windows.
fn at_home<'a>(cmd: &'a mut Command, home: &Path) -> &'a mut Command {
    if cfg!(windows) {
        cmd.env("APPDATA", home.join(r"AppData\Roaming"))
            .env("LOCALAPPDATA", home.join(r"AppData\Local"))
    } else {
        cmd.env("HOME", home)
    }
}

/// Firefox's profile root in `home`.
fn profiles_root(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join(r"AppData\Roaming\Mozilla\Firefox")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Firefox")
    } else {
        home.join(".mozilla/firefox")
    }
}

/// `ssoxy <args>` with its own state, reading the profiles in `home`.
fn ssoxy(home: &Path, args: &[&str]) -> Output {
    let state = tempfile::tempdir().unwrap();
    at_home(&mut Command::new(BIN), home)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env("SSOXY_HOME", state.path())
        // The hosts these cases read cookies for: the fake upstream (by address and by name) and a
        // made-up one in a profile written for the case.
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(state.path(), &["127.0.0.1", "localhost", "app.example.org"]),
        )
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

/// The cookie names `ssoxy cookies` reads for `target`, sorted, or its error.
fn names(home: &Path, target: &str) -> Result<Vec<String>, String> {
    let out = ssoxy(
        home,
        &[
            "cookies",
            target,
            "--method",
            "cookies",
            "--browser",
            "firefox",
        ],
    );
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    if !out.status.success() {
        return Err(text(&out.stderr));
    }
    let mut names: Vec<_> = text(&out.stdout).lines().map(str::to_owned).collect();
    names.sort();
    Ok(names)
}

/// Calls `f` every half second until it returns `Some`, for up to a minute.
fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// A WebDriver BiDi session with Firefox.
struct Bidi {
    ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    next: u64,
}

impl Bidi {
    /// Connects to the BiDi server Firefox started for `profile`, and opens a session.
    fn connect(profile: &Path) -> Self {
        // Firefox names the port it picked here.
        let server = until("Firefox's BiDi server", || {
            let file = std::fs::read(profile.join("WebDriverBiDiServer.json")).ok()?;
            serde_json::from_slice::<Value>(&file).ok()
        });
        let url = format!("ws://{}:{}/session", server["ws_host"], server["ws_port"]);
        let url = url.replace('"', "");
        let (ws, _) = tungstenite::connect(url).expect("connect to Firefox's BiDi server");
        let mut bidi = Self { ws, next: 0 };
        bidi.call("session.new", json!({"capabilities": {}}));
        bidi
    }

    /// One command; returns its result, skipping the events in between.
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let command = json!({"id": id, "method": method, "params": params});
        self.ws.send(command.to_string().into()).unwrap();
        loop {
            let msg = self.ws.read().unwrap();
            let Ok(v) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else {
                continue;
            };
            if v["id"] == id {
                assert_ne!(v["type"], "error", "{method}: {v}");
                return v["result"].clone();
            }
        }
    }

    fn navigate(&mut self, context: &Value, url: &str) {
        let params = json!({"context": context, "url": url, "wait": "complete"});
        self.call("browsingContext.navigate", params);
    }
}

/// The cookies in `profile`'s `cookies.sqlite` named `name`, as `<name> [originAttributes]`: what
/// Firefox stored, read straight from the file, isolation and all.
fn stored(profile: &Path, name: &str) -> Vec<String> {
    let request = rookie_cookies::FromPathRequest::new(profile.join("cookies.sqlite"));
    let Ok(snapshot) = rookie_cookies::from_path(request) else {
        return Vec::new();
    };
    let cookies = snapshot.detailed_cookies().iter();
    let ours = cookies.filter(|c| c.cookie.name == name);
    let attrs = ours.map(|c| c.context.origin_attributes.clone().unwrap_or_default());
    attrs.map(|a| format!("{name} [{a}]")).collect()
}

/// A `cookies.sqlite` in `profile` with one persistent cookie `name` for `host`, in the columns
/// rookie reads (schema 15: expiry in seconds).
fn seed(profile: &Path, host: &str, name: &str) {
    std::fs::create_dir_all(profile).unwrap();
    let db = rusqlite::Connection::open(profile.join("cookies.sqlite")).unwrap();
    db.execute_batch(&format!(
        "PRAGMA user_version = 15;
         CREATE TABLE moz_cookies (host TEXT, path TEXT, isSecure INTEGER, expiry INTEGER,
           name TEXT, value TEXT, isHttpOnly INTEGER, sameSite INTEGER);
         INSERT INTO moz_cookies VALUES ('{host}', '/', 0, 4102444800, '{name}', 'v', 0, 0);"
    ))
    .unwrap();
}

#[test]
fn with_two_firefox_installs_reads_the_one_profile_with_cookies() {
    let home = tempfile::tempdir().unwrap();
    let root = profiles_root(home.path());
    std::fs::create_dir_all(root.join("Profiles/dev")).unwrap();
    // Firefox and Developer Edition share profiles.ini, each opening its own profile. rookie takes
    // the first [Install...] section's profile as the default, which says nothing about which
    // Firefox you use. Firefox may start the file with a byte order mark.
    std::fs::write(
        root.join("profiles.ini"),
        "\u{feff}[Install1111111111111111]\nDefault=Profiles/dev\nLocked=1\n\n\
         [Install2222222222222222]\nDefault=Profiles/release\nLocked=1\n\n\
         [Profile1]\nName=dev-edition-default\nIsRelative=1\nPath=Profiles/dev\n\n\
         [Profile0]\nName=default-release\nIsRelative=1\nPath=Profiles/release\n\n\
         [General]\nStartWithLastProfile=1\nVersion=2\n",
    )
    .unwrap();
    let target = "https://app.example.org";
    seed(&root.join("Profiles/release"), "app.example.org", "release");
    assert_eq!(names(home.path(), target).unwrap(), ["release"]);

    seed(&root.join("Profiles/dev"), "app.example.org", "dev");
    let err = names(home.path(), target).unwrap_err();
    assert!(err.contains("Pick one with --profile"), "{err}");
}

#[test]
fn a_default_profile_with_no_cookies_yet_says_to_log_in() {
    let home = tempfile::tempdir().unwrap();
    let root = profiles_root(home.path());
    // Firefox opens a new profile that has no cookie store yet, beside an old one that has.
    std::fs::create_dir_all(root.join("Profiles/new")).unwrap();
    std::fs::write(
        root.join("profiles.ini"),
        "[Install1111111111111111]\nDefault=Profiles/new\nLocked=1\n\n\
         [Profile1]\nName=old\nIsRelative=1\nPath=Profiles/old\nDefault=1\n\n\
         [Profile0]\nName=new\nIsRelative=1\nPath=Profiles/new\n\n\
         [General]\nStartWithLastProfile=1\nVersion=2\n",
    )
    .unwrap();
    seed(&root.join("Profiles/old"), "app.example.org", "old");
    let err = names(home.path(), "https://app.example.org").unwrap_err();
    assert!(err.contains("has no cookies yet. Log in"), "{err}");
    // An answer quotes the first line only, and the profile's path is not for it.
    let first = err.lines().next().unwrap();
    assert!(!first.contains("Profiles"), "{err}");
    assert!(err.contains("Profiles"), "{err}");
}

#[test]
#[ignore = "needs Firefox; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn sends_what_a_normal_firefox_tab_sends_while_firefox_runs() {
    let Some(exe) = firefox() else { return };
    let up = common::start();
    let target = up.origin();
    let home = tempfile::tempdir().unwrap();
    let root = profiles_root(home.path());
    let profile = root.join("Profiles/ssoxy-test");
    std::fs::create_dir_all(&profile).unwrap();
    // A profile left behind by an older install, still marked Default=1 and logged in, and the one
    // Firefox opens, which the [Install...] section names: ssoxy must read only the second, as
    // Firefox would, or it finds two profiles logged in and stops.
    std::fs::write(
        root.join("profiles.ini"),
        "[Install4F96D1932A9F858E]\nDefault=Profiles/ssoxy-test\nLocked=1\n\n\
         [Profile1]\nName=old\nIsRelative=1\nPath=Profiles/old\nDefault=1\n\n\
         [Profile0]\nName=ssoxy-test\nIsRelative=1\nPath=Profiles/ssoxy-test\n\n\
         [General]\nStartWithLastProfile=1\nVersion=2\n",
    )
    .unwrap();
    let host = url::Url::parse(&target)
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned();
    seed(&root.join("Profiles/old"), &host, "keep");

    let firefox = at_home(&mut Command::new(&exe), home.path())
        .args(["--headless", "--no-remote", "--remote-debugging-port", "0"])
        .arg("--profile")
        .arg(&profile)
        .env("MOZ_CRASHREPORTER_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start Firefox");
    let mut firefox = DropGuard::new(firefox, |mut f| {
        let _ = f.kill();
        let _ = f.wait();
    });
    let mut bidi = Bidi::connect(&profile);
    let tree = bidi.call("browsingContext.getTree", json!({}));
    let tab = tree["contexts"][0]["context"].clone();

    // Signs in in a normal tab: `sid` is session-only, `keep` persistent.
    bidi.navigate(&tab, &format!("{target}/login"));
    let signed_in = Instant::now();
    let (mut keep, mut sid) = (None, None);
    until("both cookies to reach the disk", || {
        let names = names(home.path(), &target).unwrap_or_default();
        let at = signed_in.elapsed().as_secs_f32();
        let has = |n: &str| names.iter().any(|x| x == n);
        keep = keep.or(has("keep").then_some(at));
        sid = sid.or(has("sid").then_some(at));
        (keep.is_some() && sid.is_some()).then_some(())
    });
    let (keep, sid) = (keep.unwrap(), sid.unwrap());
    eprintln!("while Firefox runs: keep readable after {keep:.1}s, sid after {sid:.1}s");

    // The same sign-in in a container tab, and in a frame under another site (localhost against
    // 127.0.0.1), which Firefox keeps in that site's partition.
    let user_context = bidi.call("browser.createUserContext", json!({}))["userContext"].clone();
    let params = json!({"type": "tab", "userContext": user_context});
    let container = bidi.call("browsingContext.create", params)["context"].clone();
    bidi.navigate(&container, &format!("{target}/login"));
    bidi.navigate(&tab, &format!("http://localhost:{}/setcookie", up.port));
    let frame = format!(
        "new Promise(done => {{ const f = document.createElement('iframe'); f.onload = done; \
         f.src = '{target}/login'; document.body.append(f); }})"
    );
    let params = json!({"expression": frame, "target": {"context": tab}, "awaitPromise": true});
    bidi.call("script.evaluate", params);
    let isolated = until(
        "the container's and the frame's keep in cookies.sqlite",
        || {
            let keeps = stored(&profile, "keep");
            (keeps.len() == 3).then_some(keeps)
        },
    );
    eprintln!("stored by Firefox: {isolated:?}");
    // A change after now has Firefox write its session store again, with the isolated `sid`s.
    let changed = SystemTime::now();
    bidi.navigate(&container, &format!("{target}/echo"));
    let store = profile.join("sessionstore-backups/recovery.jsonlz4");
    until("Firefox to write its session store", || {
        let written = std::fs::metadata(&store).and_then(|m| m.modified()).ok()?;
        (written > changed).then_some(())
    });
    let sent = names(home.path(), &target).unwrap();
    assert_eq!(sent, ["keep", "sid"], "only the normal tab's cookies");

    // And through the proxy, while Firefox still runs.
    let env = "SSOXY_PROBE_URL={url}";
    #[rustfmt::skip]
    let run = [
        "run", &target, "--method", "cookies", "--browser", "firefox", "--env", "SSOXY_TOKEN={token}", "--no-open",
        "--env", env, "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN", "--path", "/echo",
    ];
    let out = ssoxy(home.path(), &run);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "stderr: {stderr}");
    let body = stdout.split_once("\n\n").map_or("", |(_, b)| b);
    let echoed: Value = serde_json::from_str(body.trim()).expect(&stdout);
    let cookie = echoed["cookie"].as_str().unwrap_or_default();
    for (name, value) in [
        ("sid", common::SESSION_VALUE),
        ("keep", common::PERSISTENT_VALUE),
    ] {
        let sent = cookie
            .split("; ")
            .filter(|c| c.starts_with(&format!("{name}=")));
        assert_eq!(sent.collect::<Vec<_>>(), [format!("{name}={value}")]);
        assert!(!stderr.contains(value), "a cookie value reached stderr");
    }

    // After Firefox quits the way a user quits it. It may close the connection before it answers.
    let close = json!({"id": 0, "method": "browser.close", "params": {}});
    bidi.ws.send(close.to_string().into()).unwrap();
    let quit = until("Firefox to quit", || firefox.try_wait().unwrap());
    let after = names(home.path(), &target);
    eprintln!("after Firefox quit ({quit}): {after:?}");
    assert!(after.unwrap().contains(&"keep".to_owned()));
}

/// `serve`'s sign-in page in a Firefox tab, signed in: Allow sends the host its code. The browser
/// crate has the same test for Chrome; the form's POST must pass the page's Origin check in both.
#[test]
#[ignore = "needs Firefox; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn serve_s_allow_button_works_in_a_firefox_tab() {
    let Some(exe) = firefox() else { return };
    let up = common::start();
    let (redirect, arrived) = common::redirect_listener();
    let state = tempfile::tempdir().unwrap();
    let sign_in = common::serve_sign_in_page(&up.origin(), state.path(), &redirect);
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let firefox = at_home(&mut Command::new(&exe), home.path())
        .args(["--headless", "--no-remote", "--remote-debugging-port", "0"])
        .arg("--profile")
        .arg(&profile)
        .env("MOZ_CRASHREPORTER_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start Firefox");
    let _firefox = DropGuard::new(firefox, |mut f| {
        let _ = f.kill();
        let _ = f.wait();
    });
    let mut bidi = Bidi::connect(&profile);
    let tree = bidi.call("browsingContext.getTree", json!({}));
    let tab = tree["contexts"][0]["context"].clone();
    bidi.navigate(&tab, &sign_in);
    let mut eval = |js: &str| {
        let params = json!({"expression": js, "target": {"context": &tab}, "awaitPromise": false});
        bidi.call("script.evaluate", params)["result"]["value"].clone()
    };
    // The page shows Allow once its check finds the session.
    until("the page to show Allow", || {
        (eval(r#"document.getElementById("in").hidden"#) == json!(false)).then_some(())
    });
    eval(r#"document.querySelector("button[value=allow]").click()"#);
    let line = arrived
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| {
            let body = eval("document.body.innerText");
            panic!("Allow never reached the host; the page says: {body}")
        });
    assert!(
        line.starts_with("GET /callback?code=") && line.contains("state=st-1"),
        "{line}"
    );
}
