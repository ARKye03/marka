use std::process::ExitCode;

use clap::{Parser, Subcommand};
use marka_wall::cli::{self, ClientCommand};
use marka_wall::daemon::{self, DaemonArgs};

#[derive(Parser, Debug)]
#[command(version, about = "Marka wallpaper")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the wallpaper daemon
    Daemon(DaemonArgs),
    #[command(flatten)]
    Client(ClientCommand),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Daemon(args) => daemon::run(&args),
        Command::Client(cmd) => cli::execute(cmd),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn parse(args: &[&str]) -> Result<DaemonArgs, clap::Error> {
        let argv = ["marka-wall", "daemon"].iter().chain(args);
        Cli::try_parse_from(argv).map(|cli| match cli.command {
            Command::Daemon(a) => a,
            Command::Client(_) => panic!("not the daemon command"),
        })
    }

    #[test]
    fn daemon_args_parse() {
        assert!(parse(&[]).unwrap().images.is_empty());
        let a = parse(&["a.png", "b.png"]).unwrap();
        assert_eq!(a.images, [PathBuf::from("a.png"), PathBuf::from("b.png")]);
        assert!(Cli::try_parse_from(["marka-wall"]).is_err());
    }
}
