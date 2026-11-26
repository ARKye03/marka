use std::path::PathBuf;
use std::process::ExitCode;

#[derive(clap::Args, Debug, PartialEq, Eq)]
pub struct DaemonArgs {
    /// Images to show instead of the saved playlist
    pub images: Vec<PathBuf>,
}

pub fn run(_args: &DaemonArgs) -> ExitCode {
    env_logger::init();
    log::error!("not built yet");
    ExitCode::FAILURE
}
