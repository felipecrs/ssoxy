//! What a panic does to the process (ADR 0067): it ends it, as `panic = "abort"` did, except on the
//! one thread that has to survive one.
//!
//! The release profile unwinds, because obscura (the renderer's engine) catches the panics of its V8
//! ops so that one never unwinds into V8's frames, and Cargo takes `panic` from the workspace's
//! profile as a whole. Left at that, every other thread and task would survive a panic too: a
//! thread of the proxy or of the extension's host would die alone with its work half done, a std
//! lock it held would stay poisoned for every request after it, and `Drop` would run on the way
//! out. None of that was ever reachable under `abort`, and none of it was looked at. So the hook
//! below puts it back: any panic, anywhere, prints what the default hook prints (and what the hooks
//! that wrap it do, such as the ones that put the terminal and the clipboard back) and aborts, before
//! anything unwinds. The renderer's thread is the exception, and what unwinds there is the
//! renderer's own: one page's load.

/// Installs the hook: a panic on a thread that is not named `unwinds` aborts the process once the
/// hooks installed before this one (the default, which prints the message) have run. Call it first
/// thing in `main`, before a thread exists and before another hook is installed on top of it. On the
/// thread named `unwinds`, a page's text may be in the message, so only where it happened is said.
pub fn abort_on_panic(unwinds: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(unwinds) {
            let at = info
                .location()
                .map_or(String::new(), |l| format!(" at {l}"));
            crate::eprintln!("ssoxy: a thread of {unwinds} panicked{at}; its load ends");
        } else {
            previous(info);
            std::process::abort();
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests below run this binary again, as a child that installs the hook and panics, so that
    /// what the process does is what is looked at.
    const CHILD: &str = "SSOXY_TEST_PANIC_CHILD";

    fn child(test: &str, what: &str) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, what)
            .output()
            .unwrap()
    }

    /// What the child does: installs the hook for a thread named `survivor`, and panics on a
    /// thread named by the child's argument, catching it where the engine would.
    fn run_child(what: &str) {
        abort_on_panic("survivor");
        let named = std::thread::Builder::new().name(what.to_owned()).spawn(|| {
            let caught = std::panic::catch_unwind(|| panic!("a secret of the page"));
            // Only the thread that unwinds gets here.
            println!("caught={}", caught.is_err());
        });
        named.unwrap().join().unwrap();
        println!("alive");
    }

    #[test]
    fn a_panic_on_any_thread_but_the_renderers_ends_the_process() {
        if let Ok(what) = std::env::var(CHILD) {
            return run_child(&what);
        }
        let out = child(
            "panic::tests::a_panic_on_any_thread_but_the_renderers_ends_the_process",
            "other",
        );
        let said = String::from_utf8_lossy(&out.stdout);
        // Not an exit, 0 or 101: the process was aborted, and nothing after the panic ran.
        assert!(!out.status.success(), "{said}");
        assert_ne!(out.status.code(), Some(101), "{said}");
        assert!(
            !said.contains("caught=") && !said.contains("alive"),
            "{said}"
        );
        // The default hook said what happened first.
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("a secret of the page"), "{err}");
    }

    #[test]
    fn a_panic_on_the_renderers_thread_unwinds_and_says_only_where() {
        if let Ok(what) = std::env::var(CHILD) {
            return run_child(&what);
        }
        let out = child(
            "panic::tests::a_panic_on_the_renderers_thread_unwinds_and_says_only_where",
            "survivor",
        );
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{said} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            said.contains("caught=true") && said.contains("alive"),
            "{said}"
        );
        // What a page may have put in the message is not said.
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("a secret of the page"), "{err}");
        assert!(err.contains("a thread of survivor panicked at"), "{err}");
    }
}
