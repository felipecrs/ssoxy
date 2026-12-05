//! `--no-open` and `SSOXY_NO_OPEN` hold back the same login pages, and read a value alike. A test
//! binary of its own, as it changes the environment and holds pages back for the whole process.
use anyhow::Result;
use clap::Parser;
use ssoxy_core::browser::{NO_OPEN_ENV, no_open};
use ssoxy_core::config::RunArgs;
use ssoxy_core::cookie::{CookieSource, Found};
use std::sync::Arc;
use url::Url;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    run: RunArgs,
}

struct Unread;

impl CookieSource for Unread {
    fn load(&self, _: &Url) -> Result<Found> {
        unreachable!("the run stops before it reads")
    }
}

#[tokio::test]
async fn the_flag_holds_pages_back_as_the_variable_does() {
    // SAFETY: the only test in this binary, so no other thread reads the environment.
    let set = |v: Option<&str>| unsafe {
        match v {
            Some(v) => std::env::set_var(NO_OPEN_ENV, v),
            None => std::env::remove_var(NO_OPEN_ENV),
        }
    };
    set(None);
    assert!(!no_open());
    for v in ["", "0", "false", "Off", "no"] {
        set(Some(v));
        assert!(!no_open(), "{v:?}");
    }
    for v in ["1", "true", "yes", "anything"] {
        set(Some(v));
        assert!(no_open(), "{v:?}");
    }
    set(None);

    // A run with `--no-open` holds pages back from its start: this one stops there, as its command
    // has no {url}.
    let args = Cli::parse_from(["ssoxy", "https://app.test", "--no-open", "--", "x"]).run;
    let run = ssoxy_core::run::run_with_cookie_source(args, Arc::new(Unread)).await;
    assert!(format!("{:#}", run.unwrap_err()).contains("{url}"));
    assert!(no_open());
}
