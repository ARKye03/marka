use std::sync::{Arc, Mutex};

use smol::channel::{Receiver, Sender};
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::client::Bluez;
use crate::model::Event;
use crate::notify::{NOTIFY_TIMEOUT, Notifier};
use crate::prompt::{
    AgentEvent, AgentRequest, Decision, Prompt, PromptKind, PromptReply, ask_body, decide,
};
use crate::proxy::Device1Proxy;

pub const AGENT_PATH: &str = "/org/marka/bluetooth/agent";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
pub enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

fn rejected() -> AgentError {
    AgentError::Rejected("rejected".into())
}

fn canceled() -> AgentError {
    AgentError::Canceled("canceled".into())
}

#[derive(Clone, Default)]
pub struct AgentOptions {
    pub default: bool,
    pub notifier: Option<Notifier>,
}

pub(crate) struct AgentState {
    pub(crate) opts: AgentOptions,
    pub(crate) events: Sender<AgentEvent>,
    pending_pair: Arc<Mutex<Option<OwnedObjectPath>>>,
    local: Sender<Event>,
    /// The one request awaiting an answer; dropping or firing the sender cancels it.
    inflight: Mutex<Option<(OwnedObjectPath, Sender<()>)>>,
}

impl AgentState {
    fn begin(&self, device: &OwnedObjectPath) -> Receiver<()> {
        let (tx, rx) = smol::channel::bounded(1);
        *self.inflight.lock().unwrap() = Some((device.clone(), tx));
        rx
    }

    fn cancel(&self) {
        let inflight = self.inflight.lock().unwrap().take();
        let device = match inflight {
            Some((device, cancel)) => {
                let _ = cancel.try_send(());
                Some(device)
            }
            None => self.pending_pair.lock().unwrap().clone(),
        };
        if let Some(device) = device {
            let _ = self.events.try_send(AgentEvent::Clear(device));
        }
    }
}

struct Agent(Arc<AgentState>);

impl Agent {
    async fn handle(
        &self,
        conn: &Connection,
        device: &ObjectPath<'_>,
        req: AgentRequest,
    ) -> Result<PromptReply, AgentError> {
        let state = &self.0;
        let trusted = match req {
            AgentRequest::AuthorizeService { .. } => device_trusted(conn, device).await,
            _ => false,
        };
        let pending = state.pending_pair.lock().unwrap().clone();
        let owned = OwnedObjectPath::from(device.clone());
        match decide(&req, device, pending.as_deref(), trusted) {
            Decision::Accept | Decision::Ignore => Ok(PromptReply::Accept),
            Decision::Reject => Err(rejected()),
            Decision::Prompt(kind) if !kind.needs_reply() => {
                let _ = state
                    .events
                    .try_send(AgentEvent::Prompt(Prompt::new(owned, kind, None)));
                Ok(PromptReply::Accept)
            }
            Decision::Prompt(kind) => {
                let (tx, rx) = smol::channel::bounded(1);
                let cancel = state.begin(&owned);
                let prompt = Prompt::new(owned, kind.clone(), Some(tx));
                if state.events.send(AgentEvent::Prompt(prompt)).await.is_err() {
                    return Err(canceled());
                }
                let reply = smol::future::or(async { rx.recv().await.ok() }, async {
                    let _ = cancel.recv().await;
                    None
                })
                .await;
                match (kind, reply) {
                    (PromptKind::Confirm { .. }, Some(PromptReply::Accept)) => {
                        Ok(PromptReply::Accept)
                    }
                    (PromptKind::EnterPin, Some(r @ PromptReply::Pin(_))) => Ok(r),
                    (PromptKind::EnterPasskey, Some(r @ PromptReply::Passkey(_))) => Ok(r),
                    _ => Err(canceled()),
                }
            }
            Decision::Ask => {
                let Some(notifier) = state.opts.notifier.clone() else {
                    return Err(rejected());
                };
                let alias = device_alias(conn, device).await;
                let cancel = state.begin(&owned);
                let allowed = notifier
                    .ask(
                        &ask_body(&req, &alias),
                        async {
                            let _ = cancel.recv().await;
                        },
                        NOTIFY_TIMEOUT,
                    )
                    .await;
                if allowed {
                    Ok(PromptReply::Accept)
                } else {
                    Err(rejected())
                }
            }
        }
    }
}

async fn device_proxy<'a>(conn: &Connection, device: &ObjectPath<'a>) -> Option<Device1Proxy<'a>> {
    Device1Proxy::builder(conn)
        .path(device.clone())
        .ok()?
        .build()
        .await
        .ok()
}

async fn device_trusted(conn: &Connection, device: &ObjectPath<'_>) -> bool {
    match device_proxy(conn, device).await {
        Some(proxy) => proxy.trusted().await.unwrap_or(false),
        None => false,
    }
}

async fn device_alias(conn: &Connection, device: &ObjectPath<'_>) -> String {
    match device_proxy(conn, device).await {
        Some(proxy) => proxy.alias().await.ok(),
        None => None,
    }
    .unwrap_or_else(|| "A device".into())
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn request_pin_code(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<String, AgentError> {
        match self.handle(conn, &device, AgentRequest::PinCode).await? {
            PromptReply::Pin(pin) => Ok(pin),
            _ => Err(canceled()),
        }
    }

    async fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pincode: String,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), AgentError> {
        let req = AgentRequest::DisplayPinCode { pin: pincode };
        self.handle(conn, &device, req).await.map(|_| ())
    }

    async fn request_passkey(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<u32, AgentError> {
        match self.handle(conn, &device, AgentRequest::Passkey).await? {
            PromptReply::Passkey(n) => Ok(n),
            _ => Err(canceled()),
        }
    }

    async fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        entered: u16,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), AgentError> {
        let req = AgentRequest::DisplayPasskey { passkey, entered };
        self.handle(conn, &device, req).await.map(|_| ())
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), AgentError> {
        let req = AgentRequest::Confirmation { passkey };
        self.handle(conn, &device, req).await.map(|_| ())
    }

    async fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), AgentError> {
        let req = AgentRequest::Authorization;
        self.handle(conn, &device, req).await.map(|_| ())
    }

    async fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        uuid: String,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), AgentError> {
        let req = AgentRequest::AuthorizeService { uuid };
        self.handle(conn, &device, req).await.map(|_| ())
    }

    fn cancel(&self) {
        self.0.cancel();
    }

    fn release(&self) {
        let _ = self.0.events.try_send(AgentEvent::Released);
        let _ = self.0.local.try_send(Event::Agent(false));
    }
}

impl Bluez {
    /// Serves the agent on this connection. `watch` registers it with BlueZ on every new owner.
    pub async fn serve_agent(
        self: &Arc<Self>,
        opts: AgentOptions,
    ) -> zbus::Result<Receiver<AgentEvent>> {
        let (events, rx) = smol::channel::unbounded();
        let state = Arc::new(AgentState {
            opts,
            events,
            pending_pair: self.pending_pair.clone(),
            local: self.local.0.clone(),
            inflight: Mutex::default(),
        });
        self.conn
            .object_server()
            .at(AGENT_PATH, Agent(state.clone()))
            .await?;
        *self.agent.lock().unwrap() = Some(state);
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fake::{FakeBluez, FakeNotifications};
    use crate::testbus::TestBus;

    async fn unsolicited(answer: Option<&'static str>, with_notifier: bool) -> Result<(), String> {
        let bus = TestBus::start().expect("dbus-daemon");
        let _notifications = FakeNotifications::serve(&bus, answer).await;
        let fake = FakeBluez::serve(&bus).await;
        let dev = fake.add_device("AA:BB:CC:DD:EE:20", "Phone", None).await;
        let bluez = Bluez::new(bus.connect().await.unwrap());
        let mut notifier = None;
        if with_notifier {
            notifier = Some(Notifier::new(bus.connect().await.unwrap()));
        }
        bluez
            .serve_agent(AgentOptions {
                notifier,
                ..Default::default()
            })
            .await
            .unwrap();
        let _events = bluez.watch();
        while !fake.calls().contains(&"RegisterAgent".to_string()) {
            smol::Timer::after(Duration::from_millis(10)).await;
        }
        fake.agent_request_confirmation(&dev, 1234).await
    }

    #[test]
    fn unsolicited_confirmation_allowed() {
        if TestBus::start().is_none() {
            return;
        }
        smol::block_on(async {
            let timeout = async {
                smol::Timer::after(Duration::from_secs(10)).await;
                panic!("timed out");
            };
            let run = async {
                assert_eq!(unsolicited(Some("allow"), true).await, Ok(()));
                let rejected = Err("org.bluez.Error.Rejected".to_string());
                assert_eq!(unsolicited(Some("deny"), true).await, rejected);
                assert_eq!(unsolicited(Some("allow"), false).await, rejected);
            };
            smol::future::or(run, timeout).await
        });
    }
}
