use std::fmt;
use std::time::Duration;

use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{self, Channel, Sender};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalError, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::{
    ConnectError, Connection, DispatchError, QueueHandle,
};
use smithay_client_toolkit::reexports::protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
};
use smithay_client_toolkit::reexports::protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};

use crate::engine::Step;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleEvent {
    Idled(Step),
    Resumed(Step),
}

#[derive(Debug)]
pub enum IdleError {
    Connect(ConnectError),
    Registry(GlobalError),
    Roundtrip(DispatchError),
    NoNotifier,
}

impl fmt::Display for IdleError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Connect(e) => write!(f, "cannot connect to the compositor: {e}"),
            Self::Registry(e) => write!(f, "cannot read the registry: {e}"),
            Self::Roundtrip(e) => write!(f, "wayland roundtrip: {e}"),
            Self::NoNotifier => write!(f, "compositor lacks ext-idle-notify-v1"),
        }
    }
}

impl std::error::Error for IdleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(e) => Some(e),
            Self::Registry(e) => Some(e),
            Self::Roundtrip(e) => Some(e),
            Self::NoNotifier => None,
        }
    }
}

/// Idle notifications and output power on one Wayland connection.
pub struct Idle {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    notifier: ExtIdleNotifierV1,
    power: Option<ZwlrOutputPowerManagerV1>,
    notifications: Vec<ExtIdleNotificationV1>,
    steps: Vec<(Step, Duration)>,
    qh: QueueHandle<Idle>,
    events: Sender<IdleEvent>,
}

impl Idle {
    /// Insert the source into the daemon loop, dispatching its queue into this `Idle`; events arrive on the channel.
    pub fn connect() -> Result<(Idle, WaylandSource<Idle>, Channel<IdleEvent>), IdleError> {
        let conn = Connection::connect_to_env().map_err(IdleError::Connect)?;
        let (globals, mut queue) =
            registry_queue_init::<Idle>(&conn).map_err(IdleError::Registry)?;
        let qh = queue.handle();
        let notifier = globals
            .bind(&qh, 1..=1, Global)
            .map_err(|_| IdleError::NoNotifier)?;
        let power = globals.bind(&qh, 1..=1, Global).ok();
        if power.is_none() {
            log::warn!("idle: compositor lacks wlr-output-power-management, screen off disabled");
        }
        let (events, rx) = channel::channel();
        let mut idle = Idle {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            seats: SeatState::new(&globals, &qh),
            notifier,
            power,
            notifications: Vec::new(),
            steps: Vec::new(),
            qh,
            events,
        };
        queue.roundtrip(&mut idle).map_err(IdleError::Roundtrip)?;
        Ok((idle, WaylandSource::new(conn, queue), rx))
    }

    pub fn set_steps(&mut self, steps: &[(Step, Duration)]) {
        for n in self.notifications.drain(..) {
            n.destroy();
        }
        self.steps = steps.to_vec();
        let Some(seat) = self.seats.seats().next() else {
            return log::warn!("idle: no seat, idle notifications disabled");
        };
        self.notifications = steps
            .iter()
            .map(|&(step, after)| {
                let ms = u32::try_from(after.as_millis()).unwrap_or(u32::MAX);
                self.notifier
                    .get_idle_notification(ms, &seat, &self.qh, step)
            })
            .collect();
    }

    pub fn screens(&mut self, on: bool) {
        let Some(power) = &self.power else { return };
        let mode = if on { Mode::On } else { Mode::Off };
        for output in self.outputs.outputs() {
            let control = power.get_output_power(&output, &self.qh, Global);
            control.set_mode(mode);
            control.destroy();
        }
    }
}

struct Global;

impl Dispatch2<ExtIdleNotifierV1, Idle> for Global {
    fn event(
        &self,
        _: &mut Idle,
        _: &ExtIdleNotifierV1,
        _: ext_idle_notifier_v1::Event,
        _: &Connection,
        _: &QueueHandle<Idle>,
    ) {
    }
}

impl Dispatch2<ZwlrOutputPowerManagerV1, Idle> for Global {
    fn event(
        &self,
        _: &mut Idle,
        _: &ZwlrOutputPowerManagerV1,
        _: zwlr_output_power_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<Idle>,
    ) {
    }
}

impl Dispatch2<ZwlrOutputPowerV1, Idle> for Global {
    fn event(
        &self,
        _: &mut Idle,
        _: &ZwlrOutputPowerV1,
        _: zwlr_output_power_v1::Event,
        _: &Connection,
        _: &QueueHandle<Idle>,
    ) {
    }
}

impl Dispatch2<ExtIdleNotificationV1, Idle> for Step {
    fn event(
        &self,
        idle: &mut Idle,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &Connection,
        _: &QueueHandle<Idle>,
    ) {
        let event = match event {
            ext_idle_notification_v1::Event::Idled => IdleEvent::Idled(*self),
            ext_idle_notification_v1::Event::Resumed => IdleEvent::Resumed(*self),
            _ => return,
        };
        if idle.events.send(event).is_err() {
            log::warn!("idle: event channel closed");
        }
    }
}

impl SeatHandler for Idle {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {
        // set_steps found no seat earlier; arm now that one exists.
        if self.notifications.is_empty() && !self.steps.is_empty() {
            let steps = std::mem::take(&mut self.steps);
            self.set_steps(&steps);
        }
    }

    fn new_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat, _: Capability) {}

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        _: Capability,
    ) {
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl OutputHandler for Idle {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl ProvidesRegistryState for Idle {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Idle);
delegate_dispatch2!(Idle);
