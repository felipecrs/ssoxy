//! The login page opens in the browser `--browser` names, not the system's default one: logging in
//! to another browser would leave the session ssoxy reads expired. A test binary of its own, since
//! it points `SSOXY_BROWSER_PATH` at a fake browser for the whole process.
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::CookieSource;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use url::Url;

/// The pages the stand-in browser was asked to open, one a line. Rust quotes a batch file's
/// argument that has a character outside its safe set (std's `append_bat_arg`), as `=` and `%`
/// are, so the quotes are trimmed.
fn opened(file: &Path) -> Vec<String> {
    let s = std::fs::read_to_string(file).unwrap_or_default();
    s.lines()
        .map(|l| l.trim().trim_matches('"').to_owned())
        .collect()
}

#[test]
fn the_login_page_opens_in_the_named_browser() {
    // In the build's folder rather than TEMP, which may not let a script run.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = dir.path().join("opened.txt");
    // A "browser" that writes down each page it was asked to open.
    let browser = if cfg!(windows) {
        let path = dir.path().join("browser.cmd");
        std::fs::write(&path, "@echo %*>> \"%~dp0opened.txt\"\r\n").unwrap();
        path
    } else {
        let path = dir.path().join("browser.sh");
        std::fs::write(
            &path,
            "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/opened.txt\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    };
    // ssoxy opens the page in the default browser when the named one does not start, so the
    // stand-in must start here first: the test stops before ssoxy could fall back.
    let ran = Command::new(&browser).arg("probe").status();
    assert!(
        ran.as_ref().is_ok_and(|s| s.success()) && opened(&file) == ["probe"],
        "the stand-in browser does not run: {ran:?}"
    );
    std::fs::remove_file(&file).unwrap();

    let source = RookieSource::new(SourceArgs {
        target: Url::parse("https://app.test/").unwrap(),
        browser: BrowserKind::Chrome.into(),
        profile: None,
    });
    // SAFETY: the only test in this binary, so no other thread reads the environment.
    unsafe {
        std::env::set_var(ssoxy_core::browser::BROWSER_PATH_ENV, &browser);
        // Asked to open nothing, ssoxy does not start the browser.
        std::env::set_var(ssoxy_core::browser::NO_OPEN_ENV, "1");
    }
    source.open_login(&Url::parse("https://app.test/held").unwrap());
    // SAFETY: as above.
    unsafe { std::env::remove_var(ssoxy_core::browser::NO_OPEN_ENV) };

    let login = Url::parse("https://app.test/login?next=%2F").unwrap();
    source.open_login(&login);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !opened(&file).iter().any(|l| l == login.as_str()) {
        assert!(
            Instant::now() < deadline,
            "the named browser did not open the login page: {:?}",
            opened(&file)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The held page, started first, would be there too.
    assert_eq!(opened(&file), [login.as_str()]);
}
