pub fn focus_workspace(n: i32) -> String {
    format!("hl.dsp.focus({{workspace={n}}})")
}

pub fn move_window(n: i32, follow: bool) -> String {
    format!("hl.dsp.window.move({{workspace={n}, follow={follow}}})")
}

pub fn focus_relative(up: bool) -> String {
    let dir = if up { "e+1" } else { "e-1" };
    format!(r#"hl.dsp.focus({{workspace="{dir}"}})"#)
}

pub fn focus_window(addr: &str) -> String {
    format!(r#"hl.dsp.focus({{window="address:0x{addr}"}})"#)
}

pub fn move_window_to(addr: &str, n: i32) -> String {
    format!(r#"hl.dsp.window.move({{workspace={n}, follow=false, window="address:0x{addr}"}})"#)
}

pub fn close_window(addr: &str) -> String {
    format!(r#"hl.dsp.window.close({{window="address:0x{addr}"}})"#)
}

pub fn fullscreen_window(addr: &str, on: bool) -> String {
    let action = if on { "set" } else { "unset" };
    format!(
        r#"hl.dsp.window.fullscreen({{mode="fullscreen", action="{action}", window="address:0x{addr}"}})"#
    )
}

pub fn float_window(addr: &str, on: bool) -> String {
    let action = if on { "enable" } else { "disable" };
    format!(r#"hl.dsp.window.float({{action="{action}", window="address:0x{addr}"}})"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_strings() {
        assert_eq!(focus_workspace(3), "hl.dsp.focus({workspace=3})");
        assert_eq!(
            move_window(4, false),
            "hl.dsp.window.move({workspace=4, follow=false})"
        );
        assert_eq!(
            move_window(4, true),
            "hl.dsp.window.move({workspace=4, follow=true})"
        );
        assert_eq!(focus_relative(true), r#"hl.dsp.focus({workspace="e+1"})"#);
        assert_eq!(focus_relative(false), r#"hl.dsp.focus({workspace="e-1"})"#);
        assert_eq!(
            focus_window("5654eb146620"),
            r#"hl.dsp.focus({window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            close_window("5654eb146620"),
            r#"hl.dsp.window.close({window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            fullscreen_window("5654eb146620", true),
            r#"hl.dsp.window.fullscreen({mode="fullscreen", action="set", window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            fullscreen_window("5654eb146620", false),
            r#"hl.dsp.window.fullscreen({mode="fullscreen", action="unset", window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            float_window("5654eb146620", true),
            r#"hl.dsp.window.float({action="enable", window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            float_window("5654eb146620", false),
            r#"hl.dsp.window.float({action="disable", window="address:0x5654eb146620"})"#
        );
        assert_eq!(
            move_window_to("5654eb146620", 4),
            r#"hl.dsp.window.move({workspace=4, follow=false, window="address:0x5654eb146620"})"#
        );
    }
}
