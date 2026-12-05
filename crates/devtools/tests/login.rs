//! `login_at` (`ssoxy-webtools login`) opens no browser while ssoxy opens no login page. A test binary of its own,
//! as it sets the environment for the whole process.
use ssoxy_core::config::BrowserKind;
use url::Url;

#[test]
fn login_opens_nothing_under_no_open() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    // SAFETY: the only test in this binary, so no other thread reads the environment.
    unsafe {
        std::env::set_var(ssoxy_core::browser::NO_OPEN_ENV, "1");
        // Were the check gone, no browser could start either.
        std::env::set_var(ssoxy_devtools::BROWSER_PATH_ENV, dir.path().join("none"));
    }
    let url = Url::parse("https://app.test/login").unwrap();
    let e = ssoxy_devtools::login_at(BrowserKind::Chrome, &profile, &url).unwrap_err();
    assert!(format!("{e:#}").contains("not opening"), "{e:#}");
    assert!(!profile.exists(), "it made the profile");
}
