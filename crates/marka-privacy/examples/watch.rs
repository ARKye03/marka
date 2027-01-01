//! Prints who uses the camera and the screen. `RUST_LOG=debug` adds the PipeWire properties.

fn main() {
    env_logger::init();
    let users = marka_privacy::watch();
    while let Ok(list) = users.recv_blocking() {
        println!("{list:?}");
    }
}
