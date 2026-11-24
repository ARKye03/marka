use marka_bar::open_bar;
use marka_ui::assets::Assets;

fn main() {
    env_logger::init();
    gpui_platform::application().with_assets(Assets).run(|cx| {
        open_bar(cx).expect("open bar");
    });
}
