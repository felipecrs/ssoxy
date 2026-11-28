use clap::Parser;
use ssoxy::config::Cli;

fn main() -> std::process::ExitCode {
    // The browser starts a native messaging host as `<path> chrome-extension://<id>/ [...]`.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        ssoxy::extension::host::main();
    }
    let cli = Cli::parse();
    match ssoxy::run::main(cli) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::ExitCode::from(70)
        }
    }
}
