use clap::Parser;
use ssoxy::config::Cli;

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match ssoxy::run::main(cli) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::ExitCode::from(70)
        }
    }
}
