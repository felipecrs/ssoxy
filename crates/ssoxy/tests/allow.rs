//! `allow` is the one list of hosts that may use the user's session (docs/adr/0040-one-allow-list.md):
//! `run`, `mcp`, `request` and `cookies` stop at it for every method, before they read a session. The gate
//! comes before a browser, an extension or a capture is touched, so nothing here starts one: a host
//! on the list gets past it and fails further on, for want of a profile or an extension.
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// A home of its own: a config file, no browser profile, no extension host listening.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Home {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn config(&self) -> std::path::PathBuf {
        self.dir.path().join("config.jsonc")
    }

    fn ssoxy(&self, args: &[&str]) -> Output {
        let endpoint = match cfg!(windows) {
            true => format!(
                r"\\.\pipe\ssoxy-test-{}",
                self.dir.path().file_name().unwrap().to_string_lossy()
            ),
            false => self.dir.path().join("host.sock").display().to_string(),
        };
        Command::new(BIN)
            .args(args)
            .env("SSOXY_HOME", self.dir.path().join("home"))
            .env("SSOXY_CONFIG", self.config())
            .env("SSOXY_ENDPOINT", endpoint)
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            .stdin(Stdio::null())
            .output()
            .expect("spawn ssoxy")
    }
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

const SITE: &str = "https://app.allow-test.example/";

/// What each method is asked to do for `SITE`, as `ssoxy run`: a command that never runs.
fn run(method: &[&str]) -> Vec<String> {
    let mut args = vec!["run".to_owned(), SITE.to_owned()];
    args.extend(method.iter().map(|s| (*s).to_owned()));
    args.extend(["--no-open", "--", "ssoxy", "--version"].map(String::from));
    args
}

fn call(home: &Home, args: &[String]) -> Output {
    home.ssoxy(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_host_outside_allow_is_refused_by_every_method_before_any_session_is_read() {
    let home = Home::new();
    for method in [
        &["--method", "cookies", "--browser", "chrome"][..],
        &["--method", "extension", "--browser", "chrome"],
        &["--method", "capture", "--browser", "chrome"],
    ] {
        let o = call(&home, &run(method));
        let e = err(&o);
        // The user's to fix, as a sign-in is: exit 1, not 70 (ADR 0038).
        assert_eq!(o.status.code(), Some(1), "{method:?}: {e}");
        assert!(e.contains("is not in `allow`"), "{method:?}: {e}");
        assert!(
            e.contains("ssoxy allow add app.allow-test.example"),
            "the error says the fix, for {method:?}: {e}"
        );
    }
    // `cookies`, `request` and `mcp --port` stop at it too.
    for args in [
        &[
            "cookies",
            SITE,
            "--method",
            "cookies",
            "--browser",
            "chrome",
        ][..],
        &[
            "cookies",
            SITE,
            "--method",
            "extension",
            "--browser",
            "chrome",
        ],
        &[
            "request",
            SITE,
            "--method",
            "cookies",
            "--browser",
            "chrome",
        ],
        &[
            "request",
            SITE,
            "--method",
            "extension",
            "--browser",
            "chrome",
        ],
        &[
            "mcp",
            SITE,
            "--port",
            "0",
            "--method",
            "cookies",
            "--browser",
            "chrome",
        ],
        &["mcp", SITE, "--method", "cookies", "--browser", "chrome"],
    ] {
        let o = home.ssoxy(args);
        assert!(
            err(&o).contains("is not in `allow`"),
            "{args:?}: {}",
            err(&o)
        );
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", err(&o));
    }
}

/// With `--json` the refusal is the contract's error: code `site_not_allowed`, the host, and what
/// to ask the user, on stdout, and the exit code is 1 (ADR 0038).
#[test]
fn the_refusal_is_the_contracts_site_not_allowed() {
    let home = Home::new();
    let o = home.ssoxy(&[
        "cookies",
        SITE,
        "--method",
        "extension",
        "--browser",
        "chrome",
        "--json",
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let said: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(said["error"]["code"], "site_not_allowed", "{said}");
    assert_eq!(said["error"]["host"], "app.allow-test.example", "{said}");
    let user = said["error"]["user"].as_str().unwrap();
    assert!(
        user.contains("ssoxy allow add app.allow-test.example"),
        "{said}"
    );
}

#[test]
fn a_host_in_allow_gets_past_the_gate() {
    let home = Home::new();
    let added = home.ssoxy(&["allow", "add", "app.allow-test.example"]);
    assert!(added.status.success(), "{}", err(&added));
    // The extension method only: the cookies method would open the machine's own browser profile.
    // It fails for want of an extension to ask, not for the list.
    let o = call(
        &home,
        &run(&["--method", "extension", "--browser", "chrome"]),
    );
    let e = err(&o);
    assert!(!o.status.success(), "{e}");
    assert!(!e.contains("is not in `allow`"), "{e}");
}

#[test]
fn a_wildcard_and_a_seeded_cookie_need_no_entry_of_their_own() {
    let home = Home::new();
    home.ssoxy(&["allow", "add", "*.allow-test.example"]);
    let o = call(
        &home,
        &run(&["--method", "extension", "--browser", "chrome"]),
    );
    assert!(!err(&o).contains("is not in `allow`"), "{}", err(&o));

    // A cookie the caller gives is no browser's session: no list to ask.
    let seeded = Home::new();
    let o = call(
        &seeded,
        &run(&[
            "--method",
            "cookies",
            "--browser",
            "chrome",
            "--seed-cookie",
            "s=1",
        ]),
    );
    assert!(!err(&o).contains("is not in `allow`"), "{}", err(&o));
}

#[test]
fn allow_add_remove_and_list_keep_the_file_as_the_user_wrote_it() {
    let home = Home::new();
    std::fs::write(
        home.config(),
        "// my notes\n{\n  // kept\n  \"method\": \"cookies\",\n  \"allow\": [\"a.example\"], // trailing\n}\n",
    )
    .unwrap();
    let o = home.ssoxy(&["allow", "add", "https://b.example/path", "*.c.example"]);
    assert!(o.status.success(), "{}", err(&o));
    let text = std::fs::read_to_string(home.config()).unwrap();
    for kept in [
        "// my notes",
        "// kept",
        "// trailing",
        "\"method\": \"cookies\"",
    ] {
        assert!(text.contains(kept), "{kept} stays: {text}");
    }
    let listed = out(&home.ssoxy(&["allow", "list"]));
    assert_eq!(
        listed.split_whitespace().collect::<Vec<_>>(),
        ["a.example", "b.example", "*.c.example"],
        "a URL gives its host: {listed}"
    );
    // Removing takes the forms `add` does, and a capital letter; the others are removed even when
    // one wasn't there, and the exit code says so.
    let o = home.ssoxy(&["allow", "remove", "https://B.example/"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("Removed b.example"), "{}", out(&o));
    let o = home.ssoxy(&["allow", "remove", "A.example", "nope.example"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(out(&o).contains("Removed a.example"), "{}", out(&o));
    assert!(
        err(&o).contains("nope.example was not in `allow`"),
        "{}",
        err(&o)
    );
    let listed = out(&home.ssoxy(&["allow", "list"]));
    assert_eq!(
        listed.split_whitespace().collect::<Vec<_>>(),
        ["*.c.example"]
    );
    // `*` is the user's to write: no command adds it, and the list says loudly when it is there.
    let o = home.ssoxy(&["allow", "add", "*"]);
    assert!(!o.status.success());
    assert!(err(&o).contains("write"), "{}", err(&o));
    std::fs::write(home.config(), r#"{ "allow": ["*"] }"#).unwrap();
    let o = home.ssoxy(&["allow", "list"]);
    assert!(
        err(&o).contains("every site may use your session"),
        "{}",
        err(&o)
    );
    let o = home.ssoxy(&["allow", "remove", "*"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(
        out(&home.ssoxy(&["allow", "list"])).trim(),
        "",
        "`*` is gone"
    );
    // What matches nothing, or too much, is refused with the form that works.
    for (bad, says) in [
        ("*.com", "public suffix"),
        (".example.org", "*.example.org"),
        ("host:8080", "port"),
    ] {
        let o = home.ssoxy(&["allow", "add", bad]);
        assert!(!o.status.success(), "{bad}");
        assert!(err(&o).contains(says), "{bad}: {}", err(&o));
    }
}
