#[path = "build/gen.rs"]
mod catalog;

use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=build");
    let en = fs::read_to_string("locales/en.toml").expect("locales/en.toml");
    let es = fs::read_to_string("locales/es.toml").expect("locales/es.toml");
    let out = catalog::generate(&en, &es).unwrap_or_else(|e| panic!("{e}"));
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("msg.rs"), out).unwrap();
}
