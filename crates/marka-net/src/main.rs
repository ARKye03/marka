use std::process::ExitCode;

use clap::Parser;
use marka_net::cli::{self, Command};

#[derive(Parser, Debug)]
#[command(version, about = "Marka network control")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

fn main() -> ExitCode {
    env_logger::init();
    cli::execute(Cli::parse().command)
}
