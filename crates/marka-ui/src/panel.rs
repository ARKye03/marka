use gpui::{App, Global};

type Close = fn(&mut App);

#[derive(Default)]
struct Panels(Vec<(&'static str, Close)>);

impl Global for Panels {}

pub fn register_panel(cx: &mut App, name: &'static str, close: Close) {
    let panels = &mut cx.default_global::<Panels>().0;
    match panels.iter_mut().find(|(n, _)| *n == name) {
        Some(entry) => entry.1 = close,
        None => panels.push((name, close)),
    }
}

pub fn opening(cx: &mut App, name: &'static str) {
    let others: Vec<_> = cx
        .default_global::<Panels>()
        .0
        .iter()
        .filter(|(n, _)| *n != name)
        .map(|(_, close)| *close)
        .collect();
    for close in others {
        close(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gpui::TestAppContext;

    use super::*;

    #[derive(Default)]
    struct Closed(HashMap<&'static str, u32>);

    impl Global for Closed {}

    fn bump(cx: &mut App, key: &'static str) {
        *cx.default_global::<Closed>().0.entry(key).or_default() += 1;
    }

    fn closed(cx: &mut App, key: &'static str) -> u32 {
        cx.default_global::<Closed>()
            .0
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    fn close_a(cx: &mut App) {
        bump(cx, "a");
    }
    fn close_a2(cx: &mut App) {
        bump(cx, "a2");
    }
    fn close_b(cx: &mut App) {
        bump(cx, "b");
    }
    fn close_c(cx: &mut App) {
        bump(cx, "c");
    }

    #[gpui::test]
    fn opening_closes_the_others(cx: &mut TestAppContext) {
        cx.update(|cx| {
            register_panel(cx, "a", close_a);
            register_panel(cx, "b", close_b);
            register_panel(cx, "c", close_c);
            opening(cx, "b");
            assert_eq!(closed(cx, "a"), 1);
            assert_eq!(closed(cx, "b"), 0);
            assert_eq!(closed(cx, "c"), 1);
        });
    }

    #[gpui::test]
    fn second_panel_closes_first(cx: &mut TestAppContext) {
        cx.update(|cx| {
            register_panel(cx, "a", close_a);
            opening(cx, "a");
            register_panel(cx, "b", close_b);
            opening(cx, "b");
            assert_eq!(closed(cx, "a"), 1);
            assert_eq!(closed(cx, "b"), 0);
        });
    }

    #[gpui::test]
    fn reregister_replaces(cx: &mut TestAppContext) {
        cx.update(|cx| {
            register_panel(cx, "a", close_a);
            register_panel(cx, "a", close_a2);
            opening(cx, "x");
            assert_eq!(closed(cx, "a"), 0);
            assert_eq!(closed(cx, "a2"), 1);
        });
    }
}
