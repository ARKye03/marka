use std::process::ExitCode;

use clap::Parser;
use marka_bluez::cli::{self, Cli};

fn main() -> ExitCode {
    env_logger::init();
    cli::execute(Cli::parse().command)
}
