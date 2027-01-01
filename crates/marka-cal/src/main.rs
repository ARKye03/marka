use clap::{Parser, Subcommand};
use marka_cal::cli::{self, ClientCommand};
use marka_cal::daemon;
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(version, about = "Marka calendar")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the calendar daemon
    Daemon,
    #[command(flatten)]
    Client(ClientCommand),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Daemon => daemon::run(),
        Command::Client(command) => cli::execute(command),
    }
}
