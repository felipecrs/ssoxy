//! The `ssoxy web` commands that read no page run on a small stack.
//!
//! A debug build gives every `.await` of a `serve` arm its own slot in one stack frame, and a
//! Windows main thread has 1 MiB: `actions list` took about 1.4 MiB, `catalog list` 450 KiB.
//! The link flags in `.cargo/config.toml` give ssoxy's own binary 8 MiB, which hides a command
//! that grows again, but not in a build that sets `RUSTFLAGS`, which replaces them. A stack
//! overflow aborts the whole process, so this fails as a crash, with the command it ran last.
use clap::Parser;
use ssoxy_webtools::cli::{Command, run};

/// A quarter of a Windows main thread's, a third of the 1.4 MiB `actions list` took before.
const STACK: usize = 512 * 1024;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[test]
fn listing_commands_fit_in_a_small_stack() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this test binary has one test, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("SSOXY_HOME", home.path());
        std::env::set_var("SSOXY_NO_OPEN", "1");
    }
    for args in [
        "actions list --json --ask never --notify never",
        "actions list --ask never --notify never",
        "catalog list --json",
        "catalog list",
    ] {
        let line = format!("ssoxy {args}");
        // Parsed here: clap's own frames are not what is measured.
        let command = Cli::try_parse_from(line.split_whitespace())
            .unwrap()
            .command;
        eprintln!("running `{args}` on a {} KiB stack", STACK / 1024);
        let code = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || run(command).unwrap())
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(code, 0, "`{args}`");
    }
}
