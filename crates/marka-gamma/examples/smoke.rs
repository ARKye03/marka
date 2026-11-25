use std::thread::sleep;
use std::time::Duration;

use marka_gamma::Gamma;

fn main() {
    let gamma = Gamma::spawn(|s| eprintln!("{s:?}"));
    gamma.set(true, 3000);
    sleep(Duration::from_secs(3));
    gamma.set(false, 3000);
    sleep(Duration::from_secs(1));
}
