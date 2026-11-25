use std::sync::Arc;

use wayland_client::QueueHandle;
use wayland_client::backend::ObjectId;

use super::State;
use crate::Snapshot;

/// A bound manager and its data device, for whichever protocol was picked.
pub(super) trait Control {
    /// Offers `snapshot` as the selection and returns the new source's id.
    fn set_selection(&self, snapshot: Arc<Snapshot>, qh: &QueueHandle<State>) -> ObjectId;
}

/// Glue for one data-control protocol. The calling module aliases the protocol's modules
/// as `manager`/`device`/`offer`/`source` and its interfaces as `Manager`/`Device`/`Offer`/`Source`;
/// ext and wlr share the same requests and events, so only the names differ.
macro_rules! data_control {
    () => {
        use std::os::fd::AsFd;
        use std::sync::Arc;

        use wayland_client::backend::ObjectId;
        use wayland_client::protocol::wl_registry::WlRegistry;
        use wayland_client::protocol::wl_seat::WlSeat;
        use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};

        use crate::wayland::{Event, OfferMimes, Selection, State, capture, proto, serve};
        use crate::{OWN_MIME, Snapshot};

        pub(in crate::wayland) fn interface() -> &'static str {
            Manager::interface().name
        }

        pub(in crate::wayland) fn bind(
            registry: &WlRegistry,
            name: u32,
            seat: &WlSeat,
            qh: &QueueHandle<State>,
        ) -> Box<dyn proto::Control> {
            let manager: Manager = registry.bind(name, 1, qh, ());
            let device = manager.get_data_device(seat, qh, ());
            Box::new(Control { manager, device })
        }

        struct Control {
            manager: Manager,
            device: Device,
        }

        impl proto::Control for Control {
            fn set_selection(&self, snapshot: Arc<Snapshot>, qh: &QueueHandle<State>) -> ObjectId {
                let source = self.manager.create_data_source(qh, snapshot.clone());
                for item in &snapshot.items {
                    source.offer(item.mime.clone());
                }
                source.offer(OWN_MIME.into());
                self.device.set_selection(Some(&source));
                source.id()
            }
        }

        impl Dispatch<Manager, ()> for State {
            fn event(
                _: &mut Self,
                _: &Manager,
                _: manager::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<Device, ()> for State {
            fn event(
                state: &mut Self,
                device: &Device,
                event: device::Event,
                _: &(),
                conn: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    device::Event::Selection { id: Some(offer) } => {
                        let selection = capture(conn, offer.data::<OfferMimes>(), |mime, fd| {
                            offer.receive(mime, fd.as_fd())
                        });
                        offer.destroy();
                        state.emit(Event::Selection(selection));
                    }
                    device::Event::Selection { id: None } => {
                        state.emit(Event::Selection(Selection::Empty));
                    }
                    device::Event::PrimarySelection { id: Some(offer) } => {
                        offer.destroy();
                    }
                    device::Event::Finished => {
                        device.destroy();
                        state.finished = true;
                    }
                    _ => {}
                }
            }

            event_created_child!(State, Device, [
                device::EVT_DATA_OFFER_OPCODE => (Offer, OfferMimes::default()),
            ]);
        }

        impl Dispatch<Offer, OfferMimes> for State {
            fn event(
                _: &mut Self,
                _: &Offer,
                event: offer::Event,
                mimes: &OfferMimes,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let offer::Event::Offer { mime_type } = event
                    && let Ok(mut mimes) = mimes.lock()
                {
                    mimes.push(mime_type);
                }
            }
        }

        impl Dispatch<Source, Arc<Snapshot>> for State {
            fn event(
                state: &mut Self,
                source: &Source,
                event: source::Event,
                snapshot: &Arc<Snapshot>,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    source::Event::Send { mime_type, fd } => serve(snapshot, mime_type, fd),
                    source::Event::Cancelled => {
                        state.cancelled(source.id());
                        source.destroy();
                    }
                    _ => {}
                }
            }
        }
    };
}

pub(super) use data_control;
