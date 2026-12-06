use marka_compositor::{Compositor, Kind};

#[test]
#[ignore = "needs a running fht-compositor"]
fn bar_state_and_windows() {
    let comp = Compositor::detect().expect("no compositor detected");
    assert_eq!(comp.kind(), Kind::Fht);
    smol::block_on(async {
        let bar = comp.bar_state().await.unwrap();
        assert!((1..=9).contains(&bar.focused_ws));
        comp.windows().await.unwrap();
    });
}
