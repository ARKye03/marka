use std::collections::HashMap;
use std::fmt::Display;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::channel::{Channel, Event as ChannelEvent};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::wlr_layer::{
    LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::subcompositor::SubcompositorState;
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1;
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_v1::WpAlphaModifierV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::surface::{Gfx, OutputSurface, ScaleData, pick_scale};
use super::{
    Command, Emitter, Event, OutputInfo, Status, Unavailable, missing_required, scale_mode,
    unavailable_for,
};

pub(super) struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    gfx: Gfx,
    emitter: Emitter,
    names: HashMap<WlOutput, String>,
    surfaces: HashMap<String, OutputSurface>,
}

struct Geometry {
    output: WlOutput,
    description: String,
    logical: (u32, u32),
    integer: u32,
}

fn lost(what: &str, e: impl Display) -> Unavailable {
    log::error!("wall: {what}: {e}");
    Unavailable::Lost
}

pub(super) fn run(commands: Channel<Command>, emitter: Emitter) {
    if let Err(u) = session(commands, &emitter) {
        emitter.emit(Event::Status(Status::Unavailable(u)));
    }
}

fn session(commands: Channel<Command>, emitter: &Emitter) -> Result<(), Unavailable> {
    let conn = Connection::connect_to_env().map_err(|e| {
        log::error!("wall: cannot connect to the compositor: {e}");
        unavailable_for(&e)
    })?;
    let (globals, queue) =
        registry_queue_init::<App>(&conn).map_err(|e| lost("cannot read the registry", e))?;
    let qh = queue.handle();

    let interfaces: Vec<String> = globals
        .contents()
        .with_list(|l| l.iter().map(|g| g.interface.clone()).collect());
    let interfaces: Vec<&str> = interfaces.iter().map(String::as_str).collect();
    if let Some(missing) = missing_required(&interfaces) {
        log::error!("wall: the compositor lacks {missing}");
        return Err(Unavailable::NoProtocol);
    }

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| lost("wl_compositor", e))?;
    let subcompositor = SubcompositorState::bind(compositor.wl_compositor().clone(), &globals, &qh)
        .map_err(|e| lost("wl_subcompositor", e))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| lost("wl_shm", e))?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).map_err(|e| lost("zwlr_layer_shell_v1", e))?;
    let pool = SlotPool::new(4096, &shm).map_err(|e| lost("cannot create a buffer pool", e))?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let fractional = globals
        .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
        .ok();
    let alpha = globals.bind::<WpAlphaModifierV1, _, _>(&qh, 1..=1, ()).ok();
    for (name, present) in [
        ("wp_viewporter", viewporter.is_some()),
        ("wp_fractional_scale_manager_v1", fractional.is_some()),
        ("wp_alpha_modifier_v1", alpha.is_some()),
    ] {
        if !present {
            log::info!("wall: {name} is missing");
        }
    }
    let mode = scale_mode(fractional.is_some(), viewporter.is_some());

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        gfx: Gfx {
            qh,
            pool,
            compositor,
            subcompositor,
            layer_shell,
            viewporter,
            fractional,
            alpha,
            mode,
        },
        emitter: emitter.clone(),
        names: HashMap::new(),
        surfaces: HashMap::new(),
    };

    let mut event_loop =
        EventLoop::<App>::try_new().map_err(|e| lost("cannot create the event loop", e))?;
    let handle = event_loop.handle();
    let signal = event_loop.get_signal();
    WaylandSource::new(conn, queue)
        .insert(handle.clone())
        .map_err(|e| lost("cannot watch the wayland socket", e))?;
    handle
        .insert_source(commands, move |event, _, app| match event {
            ChannelEvent::Msg(cmd) => app.command(cmd),
            ChannelEvent::Closed => signal.stop(),
        })
        .map_err(|e| lost("cannot watch the command channel", e))?;

    emitter.emit(Event::Status(Status::Ready));
    event_loop
        .run(None, &mut app, |_| {})
        .map_err(|e| lost("wayland dispatch failed", e))
}

impl App {
    fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Paint { output, frame } => {
                let Some(geo) = self.geometry(&output) else {
                    log::debug!("wall: paint for unknown output {output}");
                    return;
                };
                let gfx = &mut self.gfx;
                self.surfaces
                    .entry(output.clone())
                    .or_insert_with(|| {
                        OutputSurface::new(gfx, &output, &geo.output, geo.logical, geo.integer)
                    })
                    .paint(frame, gfx);
            }
            Command::Clear { output } => {
                self.surfaces.remove(&output);
            }
        }
    }

    fn geometry(&self, name: &str) -> Option<Geometry> {
        let output = self.names.iter().find(|(_, n)| *n == name)?.0.clone();
        let info = self.output_state.info(&output)?;
        let (w, h) = info.logical_size?;
        Some(Geometry {
            description: info.description.unwrap_or_default(),
            logical: (u32::try_from(w).ok()?, u32::try_from(h).ok()?),
            integer: u32::try_from(info.scale_factor).ok()?.max(1),
            output,
        })
    }

    fn emit_output(&self, name: &str) {
        let Some(geo) = self.geometry(name) else {
            return;
        };
        let preferred = self.surfaces.get(name).and_then(|s| s.preferred);
        self.emitter.emit(Event::Output(OutputInfo {
            name: name.to_owned(),
            description: geo.description,
            logical: geo.logical,
            scale: pick_scale(self.gfx.mode, preferred, geo.integer),
        }));
    }

    fn output_changed(&mut self, output: WlOutput) {
        let Some(info) = self.output_state.info(&output) else {
            return;
        };
        let (Some(name), Some((w, h))) = (info.name, info.logical_size) else {
            return;
        };
        if w <= 0 || h <= 0 {
            return;
        }
        self.names.insert(output, name.clone());
        if let Some(geo) = self.geometry(&name)
            && let Some(surface) = self.surfaces.get_mut(&name)
        {
            surface.hint(geo.logical, geo.integer);
            surface.attach_pending(&mut self.gfx);
        }
        self.emit_output(&name);
    }

    fn preferred_scale(&mut self, name: &str, scale: u32) {
        let Some(surface) = self.surfaces.get_mut(name) else {
            return;
        };
        surface.preferred = Some(scale);
        surface.attach_pending(&mut self.gfx);
        self.emit_output(name);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(s) = self.surfaces.values_mut().find(|s| s.is_fading_on(surface)) {
            s.tick(&mut self.gfx);
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.output_changed(output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.output_changed(output);
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        if let Some(name) = self.names.remove(&output) {
            self.surfaces.remove(&name);
            self.emitter.emit(Event::OutputGone(name));
        }
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfaces.retain(|_, s| !s.is_layer(layer));
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(s) = self.surfaces.values_mut().find(|s| s.is_layer(layer)) {
            s.configure(configure.new_size, &mut self.gfx);
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

impl Dispatch<WpFractionalScaleV1, ScaleData> for App {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        data: &ScaleData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        state.preferred_scale(&data.0, scale);
    }
}

delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: WpFractionalScaleManagerV1);
delegate_noop!(App: WpAlphaModifierV1);
delegate_noop!(App: WpAlphaModifierSurfaceV1);
delegate_registry!(App);
delegate_dispatch2!(App);
