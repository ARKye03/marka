use std::sync::Arc;
use std::time::Instant;

use smithay_client_toolkit::compositor::{CompositorState, FrameCallbackData, Region};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::subcompositor::SubcompositorState;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1;
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_v1::WpAlphaModifierV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::ScaleMode;
use super::app::App;
use crate::render::{FADE, Frame, Scale, fade_alpha, pixel_size};

/// User data of a `wp_fractional_scale_v1`: the output its surface belongs to.
pub(super) struct ScaleData(pub String);

/// Everything surfaces need from the app, kept apart from the surface map so both can be borrowed.
pub(super) struct Gfx {
    pub qh: QueueHandle<App>,
    pub pool: SlotPool,
    pub compositor: CompositorState,
    pub subcompositor: SubcompositorState,
    pub layer_shell: LayerShell,
    pub viewporter: Option<WpViewporter>,
    pub fractional: Option<WpFractionalScaleManagerV1>,
    pub alpha: Option<WpAlphaModifierV1>,
    pub mode: ScaleMode,
}

pub(super) fn pick_scale(mode: ScaleMode, preferred: Option<u32>, integer: u32) -> Scale {
    match (mode, preferred) {
        (ScaleMode::Fractional, Some(p)) => Scale::Fractional(p),
        _ => Scale::Integer(integer),
    }
}

struct Shown {
    frame: Arc<Frame>,
    buffer: Buffer,
    buffer_scale: i32,
}

struct Fade {
    sub: WlSubsurface,
    surface: WlSurface,
    viewport: Option<WpViewport>,
    alpha: WpAlphaModifierSurfaceV1,
    incoming: Shown,
    start: Instant,
}

pub(super) struct OutputSurface {
    layer: LayerSurface,
    // Present exactly in fractional mode.
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    pub preferred: Option<u32>,
    integer: u32,
    logical: (u32, u32),
    configured: bool,
    pending: Option<Arc<Frame>>,
    shown: Option<Shown>,
    fade: Option<Fade>,
}

fn attach(surface: &WlSurface, buffer: &Buffer) {
    // Already active when the same buffer is committed again.
    let _ = buffer.activate();
    surface.attach(Some(buffer.wl_buffer()), 0, 0);
}

fn set_geometry(surface: &WlSurface, viewport: Option<&WpViewport>, logical: (u32, u32), n: i32) {
    match viewport {
        Some(v) => v.set_destination(logical.0 as i32, logical.1 as i32),
        None => surface.set_buffer_scale(n),
    }
}

impl OutputSurface {
    pub fn new(
        g: &Gfx,
        name: &str,
        output: &WlOutput,
        logical: (u32, u32),
        integer: u32,
    ) -> OutputSurface {
        let surface = g.compositor.create_surface(&g.qh);
        let fractional_mode = g.mode == ScaleMode::Fractional;
        let fractional = g
            .fractional
            .as_ref()
            .filter(|_| fractional_mode)
            .map(|m| m.get_fractional_scale(&surface, &g.qh, ScaleData(name.to_owned())));
        let viewport = g
            .viewporter
            .as_ref()
            .filter(|_| fractional_mode)
            .map(|v| v.get_viewport(&surface, &g.qh, ()));
        let layer = g.layer_shell.create_layer_surface(
            &g.qh,
            surface,
            Layer::Background,
            Some("wallpaper"),
            Some(output),
        );
        layer.set_anchor(Anchor::all());
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        layer.commit();
        OutputSurface {
            layer,
            viewport,
            fractional,
            preferred: None,
            integer,
            logical,
            configured: false,
            pending: None,
            shown: None,
            fade: None,
        }
    }

    pub fn is_layer(&self, layer: &LayerSurface) -> bool {
        &self.layer == layer
    }

    pub fn is_fading_on(&self, surface: &WlSurface) -> bool {
        self.fade.as_ref().is_some_and(|f| &f.surface == surface)
    }

    pub fn hint(&mut self, logical: (u32, u32), integer: u32) {
        self.integer = integer;
        if !self.configured {
            self.logical = logical;
        }
    }

    fn target(&self, g: &Gfx) -> (u32, u32) {
        pixel_size(
            self.logical,
            pick_scale(g.mode, self.preferred, self.integer),
        )
    }

    pub fn paint(&mut self, frame: Arc<Frame>, g: &mut Gfx) {
        self.pending = Some(frame);
        self.attach_pending(g);
    }

    pub fn configure(&mut self, size: (u32, u32), g: &mut Gfx) {
        if size.0 > 0 && size.1 > 0 {
            self.logical = size;
        }
        self.configured = true;
        if !self.attach_pending(g) {
            self.commit_main(g);
        }
    }

    /// Attaches the pending frame if it is exactly the size the surface needs right now.
    pub fn attach_pending(&mut self, g: &mut Gfx) -> bool {
        if !self.configured {
            return false;
        }
        let want = self.target(g);
        let Some(frame) = self.pending.take_if(|f| (f.width, f.height) == want) else {
            return false;
        };
        let buffer_scale = match pick_scale(g.mode, self.preferred, self.integer) {
            Scale::Integer(n) if self.viewport.is_none() => n as i32,
            _ => 1,
        };
        if self
            .shown
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(&s.frame, &frame))
        {
            self.finish_fade(g);
            self.commit_main(g);
            return true;
        }
        let Some(buffer) = copy_to_buffer(g, &frame) else {
            return false;
        };
        let incoming = Shown {
            frame,
            buffer,
            buffer_scale,
        };
        self.finish_fade(g);
        if self.shown.is_some() && g.alpha.is_some() {
            self.start_fade(incoming, g);
        } else {
            self.shown = Some(incoming);
            self.commit_main(g);
        }
        true
    }

    fn commit_main(&self, g: &Gfx) {
        let Some(shown) = &self.shown else { return };
        let surface = self.layer.wl_surface();
        set_geometry(
            surface,
            self.viewport.as_ref(),
            self.logical,
            shown.buffer_scale,
        );
        if let Ok(region) = Region::new(&g.compositor) {
            region.add(0, 0, self.logical.0 as i32, self.logical.1 as i32);
            surface.set_opaque_region(Some(region.wl_region()));
        }
        attach(surface, &shown.buffer);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.commit();
    }

    fn start_fade(&mut self, incoming: Shown, g: &Gfx) {
        let Some(alpha_manager) = &g.alpha else {
            return;
        };
        let (sub, surface) = g
            .subcompositor
            .create_subsurface(self.layer.wl_surface().clone(), &g.qh);
        sub.set_desync();
        let viewport = self
            .viewport
            .as_ref()
            .and(g.viewporter.as_ref())
            .map(|v| v.get_viewport(&surface, &g.qh, ()));
        let alpha = alpha_manager.get_surface(&surface, &g.qh, ());
        alpha.set_multiplier(0);
        set_geometry(
            &surface,
            viewport.as_ref(),
            self.logical,
            incoming.buffer_scale,
        );
        attach(&surface, &incoming.buffer);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.frame(&g.qh, FrameCallbackData(surface.clone()));
        surface.commit();
        // Applies the new subsurface's placement.
        self.layer.wl_surface().commit();
        self.fade = Some(Fade {
            sub,
            surface,
            viewport,
            alpha,
            incoming,
            start: Instant::now(),
        });
    }

    pub fn tick(&mut self, g: &mut Gfx) {
        let Some(fade) = &self.fade else { return };
        let elapsed = fade.start.elapsed();
        if elapsed >= FADE {
            self.finish_fade(g);
            return;
        }
        fade.alpha.set_multiplier(fade_alpha(elapsed));
        fade.surface
            .frame(&g.qh, FrameCallbackData(fade.surface.clone()));
        fade.surface.commit();
    }

    /// The incoming buffer moves to the main surface; the subsurface and the old buffer go.
    fn finish_fade(&mut self, g: &Gfx) {
        let Some(fade) = self.fade.take() else { return };
        let old = self.shown.replace(fade.incoming);
        self.commit_main(g);
        drop(old);
        fade.alpha.destroy();
        if let Some(v) = &fade.viewport {
            v.destroy();
        }
        fade.sub.destroy();
        fade.surface.destroy();
    }
}

impl Drop for OutputSurface {
    fn drop(&mut self) {
        if let Some(fade) = self.fade.take() {
            fade.alpha.destroy();
            if let Some(v) = &fade.viewport {
                v.destroy();
            }
            fade.sub.destroy();
            fade.surface.destroy();
        }
        if let Some(v) = &self.viewport {
            v.destroy();
        }
        if let Some(f) = &self.fractional {
            f.destroy();
        }
    }
}

fn copy_to_buffer(g: &mut Gfx, frame: &Frame) -> Option<Buffer> {
    let stride = frame.width as i32 * 4;
    match g.pool.create_buffer(
        frame.width as i32,
        frame.height as i32,
        stride,
        wl_shm::Format::Xrgb8888,
    ) {
        Ok((buffer, canvas)) if canvas.len() == frame.pixels.len() => {
            canvas.copy_from_slice(&frame.pixels);
            Some(buffer)
        }
        Ok(_) => {
            log::warn!("wall: frame size does not match its buffer");
            None
        }
        Err(e) => {
            log::warn!("wall: cannot create a buffer: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_scale_by_mode() {
        use ScaleMode::*;
        assert_eq!(pick_scale(Fractional, Some(150), 2), Scale::Fractional(150));
        assert_eq!(pick_scale(Fractional, None, 2), Scale::Integer(2));
        assert_eq!(pick_scale(Integer, Some(150), 2), Scale::Integer(2));
    }
}
