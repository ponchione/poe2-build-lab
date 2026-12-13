use std::process::ExitCode;

use clap::Parser;
use tracing::{error, info};

fn main() -> ExitCode {
    let cli = poe2lab::cli::Cli::parse();
    let command = cli.command.command_name();
    let store =
        poe2lab::logging::init_logging(command, cli.root.as_deref(), cli.app_log_file.as_deref());
    info!(
        target: "poe2lab::lifecycle",
        command = command,
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        session_id = %store.session_id(),
        log_file = store.log_file_string().as_deref().unwrap_or("disabled"),
        "session started"
    );

    match poe2lab::cli::execute(cli) {
        Ok(code) => {
            info!(
                target: "poe2lab::lifecycle",
                command = command,
                success = code == ExitCode::SUCCESS,
                "session exited"
            );
            code
        }
        Err(err) => {
            error!(
                target: "poe2lab::lifecycle",
                command = command,
                error = %format!("{err:#}"),
                "command failed"
            );
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
