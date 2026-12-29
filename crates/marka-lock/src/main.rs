use marka_lock::app;
use marka_lock::look::Look;
use marka_lock::user;
use marka_settings::{Settings, default_path, theme};
use std::alloc::System;
use std::process::ExitCode;
use zeroizing_alloc::ZeroAlloc;

/// `pam-client` copies the password into strings it frees without wiping.
#[global_allocator]
static WIPE_ON_FREE: ZeroAlloc<System> = ZeroAlloc(System);

fn main() -> ExitCode {
    env_logger::init();
    marka_settings::apply_language(&default_path());
    let s = Settings::load(&default_path());
    let def = theme::find_in(&theme::discover(), &s.theme);
    let look = Look::from_theme(&def, s.mode);
    let uid_name = user::uid_name();
    if uid_name.is_none() {
        log::warn!("lock: cannot resolve the uid's user, falling back to $USER");
    }
    let Some(user) = user::pick(uid_name, std::env::var("USER").ok()) else {
        log::error!("lock: cannot determine the user; refusing to lock");
        return ExitCode::FAILURE;
    };
    app::run(look, s.lock, user)
}
