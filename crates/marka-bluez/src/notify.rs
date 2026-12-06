use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use marka_i18n::{Msg, tr};
use marka_system::bounded;
use smol::stream::StreamExt;
use zbus::Connection;
use zbus::zvariant::Value;

use crate::client::CALL_TIMEOUT;

pub const NOTIFY_TIMEOUT: Duration = Duration::from_secs(30);

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

pub(crate) enum NotifyEvent {
    Action(String),
    Closed,
}

pub(crate) fn verdict(ev: Option<NotifyEvent>) -> bool {
    matches!(ev, Some(NotifyEvent::Action(a)) if a == "allow")
}

/// Asks the user through the session's notification daemon.
#[derive(Clone)]
pub struct Notifier {
    session: Connection,
}

impl Notifier {
    pub fn new(session: Connection) -> Notifier {
        Notifier { session }
    }

    /// `true` only when the user picks Allow. Deny, close, no server, timeout and `cancel` all
    /// answer `false`; the last two also close the notification.
    pub async fn ask(&self, body: &str, cancel: impl Future<Output = ()>, limit: Duration) -> bool {
        self.try_ask(body, cancel, limit).await.unwrap_or_else(|e| {
            log::info!("bluez: notification: {e}");
            false
        })
    }

    async fn try_ask(
        &self,
        body: &str,
        cancel: impl Future<Output = ()>,
        limit: Duration,
    ) -> Result<bool, String> {
        let err = |e: zbus::Error| e.to_string();
        let proxy = NotificationsProxy::new(&self.session).await.map_err(err)?;
        let actions = proxy
            .receive_action_invoked()
            .await
            .map_err(err)?
            .filter_map(|s| {
                let a = s.args().ok()?;
                Some((*a.id(), NotifyEvent::Action(a.action_key().to_string())))
            });
        let closed = proxy
            .receive_notification_closed()
            .await
            .map_err(err)?
            .filter_map(|s| Some((*s.args().ok()?.id(), NotifyEvent::Closed)));
        let mut events = actions.race(closed);

        let id = bounded(
            CALL_TIMEOUT,
            proxy.notify(
                "Marka",
                0,
                "bluetooth",
                tr(Msg::QuickmenuBluetooth),
                body,
                &["allow", tr(Msg::BluezAllow), "deny", tr(Msg::BluezDeny)],
                HashMap::new(),
                0,
            ),
        )
        .await?;

        let answer = async {
            while let Some((got, ev)) = events.next().await {
                if got == id {
                    return Some(Some(ev));
                }
            }
            Some(None)
        };
        let timeout = async {
            smol::Timer::after(limit).await;
            None
        };
        let canceled = async {
            cancel.await;
            None
        };
        match smol::future::or(answer, smol::future::or(timeout, canceled)).await {
            Some(ev) => Ok(verdict(ev)),
            None => {
                let _ = bounded(CALL_TIMEOUT, proxy.close_notification(id)).await;
                Ok(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::fake::FakeNotifications;
    use crate::testbus::TestBus;

    use super::*;

    #[test]
    fn verdict_table() {
        assert!(verdict(Some(NotifyEvent::Action("allow".into()))));
        assert!(!verdict(Some(NotifyEvent::Action("deny".into()))));
        assert!(!verdict(Some(NotifyEvent::Closed)));
        assert!(!verdict(None));
    }

    async fn ask_with(answer: Option<&'static str>, limit: Duration) -> (bool, Vec<u32>) {
        let bus = TestBus::start().expect("dbus-daemon");
        let fake = FakeNotifications::serve(&bus, answer).await;
        let notifier = Notifier::new(bus.connect().await.unwrap());
        let got = notifier
            .ask("Buds wants to pair", std::future::pending(), limit)
            .await;
        (got, fake.closed())
    }

    #[test]
    fn allow_accepts() {
        if TestBus::start().is_none() {
            return;
        }
        let (got, closed) = smol::block_on(ask_with(Some("allow"), NOTIFY_TIMEOUT));
        assert!(got);
        assert!(closed.is_empty());
    }

    #[test]
    fn deny_rejects() {
        if TestBus::start().is_none() {
            return;
        }
        let (got, _) = smol::block_on(ask_with(Some("deny"), NOTIFY_TIMEOUT));
        assert!(!got);
    }

    #[test]
    fn no_server_rejects() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let notifier = Notifier::new(bus.connect().await.unwrap());
            let started = std::time::Instant::now();
            let got = notifier
                .ask("x", std::future::pending(), NOTIFY_TIMEOUT)
                .await;
            assert!(!got);
            assert!(started.elapsed() < Duration::from_secs(1));
        });
    }

    #[test]
    fn timeout_rejects() {
        if TestBus::start().is_none() {
            return;
        }
        let (got, closed) = smol::block_on(ask_with(None, Duration::from_millis(200)));
        assert!(!got);
        assert_eq!(closed, vec![7]);
    }

    #[test]
    fn cancel_closes_and_rejects() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeNotifications::serve(&bus, None).await;
            let notifier = Notifier::new(bus.connect().await.unwrap());
            let cancel = async {
                smol::Timer::after(Duration::from_millis(100)).await;
            };
            assert!(!notifier.ask("x", cancel, NOTIFY_TIMEOUT).await);
            assert_eq!(fake.closed(), vec![7]);
        });
    }
}
