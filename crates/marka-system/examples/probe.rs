use marka_system::{Backlight, Battery, Logind, PowerProfiles, battery_line};

fn main() {
    smol::block_on(async {
        let battery = Battery::connect().await.unwrap().get().await;
        println!("battery: {battery:?}");
        if let Ok(b) = &battery {
            println!("line: {}", battery_line(b));
        }
        let profiles = PowerProfiles::connect().await.unwrap().get().await;
        println!("profiles: {profiles:?}");
        let hib = Logind::connect().await.unwrap().can_hibernate().await;
        println!("can_hibernate: {hib:?}");
        println!(
            "backlight: {:?}",
            Backlight::find(std::path::Path::new("/sys/class/backlight"))
        );
    });
}
