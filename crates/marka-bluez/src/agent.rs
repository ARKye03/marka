use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use marka_i18n::{Msg, tr};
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
    /// Requests awaiting an answer, by token; firing the sender cancels one.
    inflight: Mutex<Vec<(u64, OwnedObjectPath, Sender<()>)>>,
    next_token: AtomicU64,
}

/// An in-flight request; leaves `inflight` when dropped.
struct Waiting<'a> {
    state: &'a AgentState,
    token: u64,
    cancel: Receiver<()>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let token = self.token;
        self.state
            .inflight
            .lock()
            .unwrap()
            .retain(|(t, ..)| *t != token);
    }
}

impl AgentState {
    fn begin(&self, device: &OwnedObjectPath) -> Waiting<'_> {
        let (tx, cancel) = smol::channel::bounded(1);
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        self.inflight
            .lock()
            .unwrap()
            .push((token, device.clone(), tx));
        Waiting {
            state: self,
            token,
            cancel,
        }
    }

    fn cancel(&self) {
        let waiting = std::mem::take(&mut *self.inflight.lock().unwrap());
        let devices: Vec<_> = if waiting.is_empty() {
            self.pending_pair
                .lock()
                .unwrap()
                .clone()
                .into_iter()
                .collect()
        } else {
            waiting
                .into_iter()
                .map(|(_, device, cancel)| {
                    let _ = cancel.try_send(());
                    device
                })
                .collect()
        };
        for device in devices {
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
                let waiting = state.begin(&owned);
                let prompt = Prompt::new(owned, kind.clone(), Some(tx));
                if state.events.send(AgentEvent::Prompt(prompt)).await.is_err() {
                    return Err(canceled());
                }
                let reply = smol::future::or(async { rx.recv().await.ok() }, async {
                    let _ = waiting.cancel.recv().await;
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
                let waiting = state.begin(&owned);
                let allowed = notifier
                    .ask(
                        &ask_body(&req, &alias),
                        async {
                            let _ = waiting.cancel.recv().await;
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
    .unwrap_or_else(|| tr(Msg::BluezDevice).into())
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
            next_token: AtomicU64::new(0),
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

    #[test]
    fn unsolicited_request_leaves_user_prompt_alone() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let _notifications = FakeNotifications::serve(&bus, Some("deny")).await;
            let fake = FakeBluez::serve(&bus).await;
            let mine = fake.add_device("AA:BB:CC:DD:EE:21", "Mine", None).await;
            let other = fake.add_device("AA:BB:CC:DD:EE:22", "Other", None).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let notifier = Notifier::new(bus.connect().await.unwrap());
            let agent = bluez
                .serve_agent(AgentOptions {
                    notifier: Some(notifier),
                    ..Default::default()
                })
                .await
                .unwrap();
            let _events = bluez.watch();
            while !fake.calls().contains(&"RegisterAgent".to_string()) {
                smol::Timer::after(Duration::from_millis(10)).await;
            }
            let pairing = smol::spawn({
                let bluez = bluez.clone();
                async move { bluez.pair(&mine).await }
            });
            let prompt = loop {
                if let AgentEvent::Prompt(p) = agent.recv().await.unwrap() {
                    break p;
                }
            };
            let rejected = Err("org.bluez.Error.Rejected".to_string());
            assert_eq!(fake.agent_request_confirmation(&other, 1).await, rejected);
            prompt.answer(PromptReply::Accept);
            assert_eq!(pairing.await, Ok(()));
        });
    }
}
