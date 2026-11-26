use gpui::{App, MouseMoveEvent, Pixels, PlatformInput, Point, Window, point, px};

/// Where `clear_stale_pointer` parks the mouse: outside every element.
pub const OUTSIDE: Point<Pixels> = point(px(-1.), px(-1.));

/// On Wayland GPUI keeps a stale mouse position for a surface the pointer is not
/// over (after leave, on a new or resized surface), so repaints hit-test it again:
/// hover flips on and tooltips stick. A move outside the window clears all of it.
pub fn clear_stale_pointer(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        let modifiers = window.modifiers();
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: OUTSIDE,
                pressed_button: None,
                modifiers,
            }),
            cx,
        );
    });
}
