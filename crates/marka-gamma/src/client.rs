use std::collections::HashMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_manager_v1::{
    self, ZwlrGammaControlManagerV1,
};
use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_v1::{
    self, ZwlrGammaControlV1,
};

use crate::Status;
use crate::ramp::{neutral_ramp, ramp};

/// Output bookkeeping keyed by `wl_output` global name, kept apart from the proxies.
pub(crate) struct OutputSet {
    has_manager: bool,
    failed: bool,
    sizes: HashMap<u32, Option<u32>>,
}

impl OutputSet {
    pub(crate) fn new(has_manager: bool) -> Self {
        Self {
            has_manager,
            failed: false,
            sizes: HashMap::new(),
        }
    }

    pub(crate) fn set_manager(&mut self, has_manager: bool) {
        self.has_manager = has_manager;
    }

    pub(crate) fn add(&mut self, name: u32) {
        self.sizes.insert(name, None);
    }

    pub(crate) fn remove(&mut self, name: u32) {
        self.sizes.remove(&name);
    }

    pub(crate) fn set_size(&mut self, name: u32, size: Option<u32>) {
        if let Some(s) = self.sizes.get_mut(&name) {
            *s = size;
        }
    }

    pub(crate) fn size(&self, name: u32) -> Option<u32> {
        self.sizes.get(&name).copied().flatten()
    }

    pub(crate) fn on_failed(&mut self, name: u32) {
        self.failed = true;
        self.set_size(name, None);
    }

    pub(crate) fn clear_failed(&mut self) {
        self.failed = false;
    }

    /// A size event means the compositor granted a control, so any earlier failure is over.
    /// Clearing here rather than on every `set` keeps the status from blinking `Ready` while
    /// another client still holds gamma.
    pub(crate) fn on_gamma_size(&mut self, name: u32, size: u32) {
        self.set_size(name, Some(size));
        self.clear_failed();
    }

    pub(crate) fn status(&self) -> Status {
        if self.has_manager && !self.failed {
            Status::Ready
        } else {
            Status::Unavailable
        }
    }
}

struct Output {
    wl: WlOutput,
    control: Option<ZwlrGammaControlV1>,
}

pub(crate) struct State {
    pub(crate) set: OutputSet,
    conn: Connection,
    manager: Option<ZwlrGammaControlManagerV1>,
    outputs: HashMap<u32, Output>,
    on: bool,
    temp: u16,
}

impl State {
    pub(crate) fn new(conn: Connection) -> Self {
        Self {
            set: OutputSet::new(false),
            conn,
            manager: None,
            outputs: HashMap::new(),
            on: false,
            temp: 6500,
        }
    }

    pub(crate) fn apply(&mut self, on: bool, temp: u16, qh: &QueueHandle<Self>) {
        self.on = on;
        self.temp = temp;
        if !on {
            for (name, out) in &mut self.outputs {
                if let Some(control) = out.control.take() {
                    // Destroying should restore the original gamma, but some compositors
                    // (fht-compositor) leave the last ramp in place.
                    if let Some(size) = self.set.size(*name) {
                        upload(&self.conn, &control, &neutral_ramp(size));
                    }
                    control.destroy();
                }
                self.set.set_size(*name, None);
            }
            // With every control released nothing can be failing; the next `set(true)` retries.
            self.set.clear_failed();
            return;
        }
        let Some(manager) = &self.manager else {
            return;
        };
        for (name, out) in &mut self.outputs {
            match &out.control {
                Some(control) => {
                    if let Some(size) = self.set.size(*name) {
                        upload(&self.conn, control, &ramp(size, temp));
                    }
                }
                None => out.control = Some(manager.get_gamma_control(&out.wl, qh, *name)),
            }
        }
    }

    fn add_output(&mut self, name: u32, wl: WlOutput, qh: &QueueHandle<Self>) {
        self.set.add(name);
        let control = match (&self.manager, self.on) {
            (Some(manager), true) => Some(manager.get_gamma_control(&wl, qh, name)),
            _ => None,
        };
        self.outputs.insert(name, Output { wl, control });
    }

    fn remove_output(&mut self, name: u32) {
        self.set.remove(name);
        if let Some(out) = self.outputs.remove(&name) {
            if let Some(control) = out.control {
                control.destroy();
            }
            if out.wl.version() >= 3 {
                out.wl.release();
            }
        }
    }
}

// Runs inside dispatch: only flushes, never roundtrips. The fd closes once flushed.
fn upload(conn: &Connection, control: &ZwlrGammaControlV1, ramp: &[u16]) {
    let bytes: Vec<u8> = ramp.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let result = memfd_create("marka-gamma", MemfdFlags::CLOEXEC)
        .map_err(std::io::Error::from)
        .and_then(|fd| {
            let mut file = File::from(fd);
            file.write_all(&bytes)?;
            file.seek(SeekFrom::Start(0))?;
            Ok(file)
        });
    match result {
        Ok(file) => {
            control.set_gamma(file.as_fd());
            if let Err(e) = conn.flush() {
                log::warn!("gamma: flush failed: {e}");
            }
        }
        Err(e) => log::warn!("gamma: ramp memfd failed: {e}"),
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == WlOutput::interface().name {
                    let wl = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                    state.add_output(name, wl, qh);
                } else if interface == ZwlrGammaControlManagerV1::interface().name {
                    state.manager = Some(registry.bind(name, 1, qh, ()));
                    state.set.set_manager(true);
                }
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: wl_output::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrGammaControlManagerV1,
        _: zwlr_gamma_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for State {
    fn event(
        state: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        name: &u32,
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                state.set.on_gamma_size(*name, size);
                if state.on {
                    upload(conn, control, &ramp(size, state.temp));
                }
            }
            zwlr_gamma_control_v1::Event::Failed => {
                log::warn!("gamma: control failed for output {name}");
                state.set.on_failed(*name);
                control.destroy();
                if let Some(out) = state.outputs.get_mut(name) {
                    out.control = None;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_output_marks_unavailable() {
        let mut set = OutputSet::new(true);
        set.add(7);
        assert_eq!(set.status(), Status::Ready);
        set.on_failed(7);
        assert_eq!(set.status(), Status::Unavailable);
    }

    #[test]
    fn size_event_clears_failure() {
        let mut set = OutputSet::new(true);
        set.add(7);
        set.on_failed(7);
        set.on_gamma_size(7, 256);
        assert_eq!(set.status(), Status::Ready);
        assert_eq!(set.size(7), Some(256));
    }

    #[test]
    fn no_manager_is_unavailable() {
        assert_eq!(OutputSet::new(false).status(), Status::Unavailable);
    }
}
