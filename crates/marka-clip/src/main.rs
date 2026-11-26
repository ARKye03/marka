use std::process::ExitCode;

use clap::{Parser, Subcommand};
use marka_clip::cli::{self, ClientCommand};
use marka_clip::daemon::{self, DaemonArgs};

#[derive(Parser, Debug)]
#[command(version, about = "Marka clipboard history")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the clipboard daemon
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
    use marka_clip::Limits;

    use super::*;

    fn parse(args: &[&str]) -> Result<DaemonArgs, clap::Error> {
        let argv = ["marka-clip", "daemon"].iter().chain(args);
        Cli::try_parse_from(argv).map(|cli| match cli.command {
            Command::Daemon(a) => a,
            Command::Client(_) => panic!("not the daemon command"),
        })
    }

    #[test]
    fn daemon_args_parse() {
        let a = parse(&["--max-entries", "50", "--max-total-mib", "64"]).unwrap();
        assert_eq!((a.max_entries, a.max_total_mib), (50, 64));
        assert!(parse(&["--max-entries", "x"]).is_err());
        assert!(parse(&["--max-entry-mib", "5"]).is_err());
        assert!(Cli::try_parse_from(["marka-clip"]).is_err());
    }

    #[test]
    fn limits_from_flags_and_defaults() {
        assert_eq!(daemon::limits_from(&parse(&[]).unwrap()), Limits::DEFAULT);
        let l =
            daemon::limits_from(&parse(&["--max-entries", "7", "--max-total-mib", "10"]).unwrap());
        assert_eq!(l.max_entries, 7);
        assert_eq!(l.max_total_bytes, 10 * 1024 * 1024);
    }

    #[test]
    fn limits_reject_too_small() {
        assert!(parse(&["--max-entries", "0"]).is_err());
        assert!(parse(&["--max-entries", "1"]).is_ok());
        assert!(parse(&["--max-total-mib", "9"]).is_err());
        assert!(parse(&["--max-total-mib", "10"]).is_ok());
    }
}
