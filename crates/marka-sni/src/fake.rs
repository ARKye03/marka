//! A fake `StatusNotifierItem` served at `/StatusNotifierItem` on a test bus.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use crate::WatcherProxy;

pub(crate) const ITEM_PATH: &str = "/StatusNotifierItem";

#[derive(Clone, Default)]
pub(crate) struct FakeItem {
    pub props: Arc<Mutex<HashMap<String, OwnedValue>>>,
    /// Property reads never answer.
    pub hang: bool,
    pub calls: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeItem {
    pub fn new(icon: &str) -> Self {
        let item = Self::default();
        item.set("Id", "fake");
        item.set("Title", "Fake");
        item.set("Status", "Active");
        item.set("IconName", icon);
        item
    }

    pub fn set<'v>(&self, key: &str, value: impl Into<Value<'v>>) {
        let value = OwnedValue::try_from(value.into()).expect("owned value");
        lock(&self.props).insert(key.into(), value);
    }

    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    async fn string(&self, key: &str) -> String {
        if self.hang {
            std::future::pending::<()>().await;
        }
        lock(&self.props)
            .get(key)
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| String::try_from(v).ok())
            .unwrap_or_default()
    }

    fn record(&self, call: String) {
        lock(&self.calls).push(call);
    }

    pub async fn serve(&self, conn: &Connection) -> zbus::Result<()> {
        conn.object_server().at(ITEM_PATH, self.clone()).await?;
        Ok(())
    }

    /// Serves the item and registers it with the watcher under the connection's unique name.
    pub async fn register(&self, conn: &Connection) -> zbus::Result<()> {
        self.serve(conn).await?;
        WatcherProxy::new(conn)
            .await?
            .register_status_notifier_item(ITEM_PATH)
            .await
    }

    pub async fn emit_new_icon(&self, conn: &Connection) -> zbus::Result<()> {
        Self::new_icon(&SignalEmitter::new(conn, ITEM_PATH)?).await
    }

    pub async fn emit_new_status(&self, conn: &Connection) -> zbus::Result<()> {
        let status = self.string("Status").await;
        Self::new_status(&SignalEmitter::new(conn, ITEM_PATH)?, &status).await
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl FakeItem {
    #[zbus(property)]
    async fn id(&self) -> String {
        self.string("Id").await
    }

    #[zbus(property)]
    async fn title(&self) -> String {
        self.string("Title").await
    }

    #[zbus(property)]
    async fn status(&self) -> String {
        self.string("Status").await
    }

    #[zbus(property)]
    async fn icon_name(&self) -> String {
        self.string("IconName").await
    }

    fn activate(&self, x: i32, y: i32) {
        self.record(format!("Activate {x} {y}"));
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        self.record(format!("SecondaryActivate {x} {y}"));
    }

    fn context_menu(&self, x: i32, y: i32) {
        self.record(format!("ContextMenu {x} {y}"));
    }

    fn scroll(&self, delta: i32, orientation: &str) {
        self.record(format!("Scroll {delta} {orientation}"));
    }

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}
