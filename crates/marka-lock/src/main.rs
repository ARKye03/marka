use marka_lock::app;
use marka_lock::look::Look;
use marka_settings::{Settings, default_path, theme};
use std::process::ExitCode;

fn main() -> ExitCode {
    env_logger::init();
    let s = Settings::load(&default_path());
    let def = theme::find_in(&theme::discover(), &s.theme);
    let look = Look::from_theme(&def, s.mode);
    let Some(user) = std::env::var("USER").ok().filter(|u| !u.is_empty()) else {
        log::error!("lock: $USER is not set; refusing to lock");
        return ExitCode::FAILURE;
    };
    app::run(look, s.lock, user)
}
