use std::process::ExitCode;

fn main() -> ExitCode {
    // Default to info: the systemd unit sets no RUST_LOG.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    marka_caffeined::daemon::run()
}
