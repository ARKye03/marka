use marka_hyprland::Hypr;

#[test]
#[ignore = "needs a running Hyprland session"]
fn snapshot_matches_hyprctl() {
    let out = std::process::Command::new("hyprctl")
        .args(["-j", "activeworkspace"])
        .output()
        .unwrap();
    let expected =
        marka_hyprland::parse_active_workspace(&String::from_utf8(out.stdout).unwrap()).unwrap();
    let state = smol::block_on(async { Hypr::from_env()?.snapshot().await }).unwrap();
    assert_eq!(state.focused_ws, expected);
}
