//! The login page opens in the browser `--browser` names, not the system's default one: logging in
//! to another browser would leave the session ssoxy reads expired. A test binary of its own, since
//! it points `SSOXY_BROWSER_PATH` at a fake browser for the whole process.
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::CookieSource;
use std::time::{Duration, Instant};
use url::Url;

#[test]
fn the_login_page_opens_in_the_named_browser() {
    let dir = tempfile::tempdir().unwrap();
    let opened = dir.path().join("opened.txt");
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
    let got = loop {
        if let Ok(s) = std::fs::read_to_string(&opened)
            && !s.is_empty()
        {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "the named browser was not started"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    // The held page would have started its browser first. On Windows each URL comes quoted.
    assert!(
        got.contains("https://app.test/login") && !got.contains("/held"),
        "opened: {got:?}"
    );
}
