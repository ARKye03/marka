//! A fake `StatusNotifierItem` served at `/StatusNotifierItem` on a test bus.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{
    Array, Dict, ObjectPath, OwnedObjectPath, OwnedValue, Signature, StructureBuilder, Value,
};

use crate::{RawLayout, WatcherProxy};

pub(crate) const ITEM_PATH: &str = "/StatusNotifierItem";
pub(crate) const MENU_PATH: &str = "/MenuBar";

#[derive(Clone, Default)]
pub(crate) struct FakeItem {
    pub props: Arc<Mutex<HashMap<String, OwnedValue>>>,
    /// Property reads never answer while this is set.
    pub hang: Arc<AtomicBool>,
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
        if self.hang.load(Ordering::SeqCst) {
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

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        lock(&self.props)
            .get("Menu")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| OwnedObjectPath::try_from(v).ok())
            .unwrap_or_else(|| ObjectPath::from_static_str_unchecked("/").into())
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

/// A `com.canonical.dbusmenu` served at `/MenuBar`.
pub(crate) struct FakeMenu {
    pub root: RawLayout,
    pub about_to_show: bool,
    /// `GetLayout` never answers.
    pub hang: bool,
    pub events: Arc<Mutex<Vec<(i32, String)>>>,
}

impl FakeMenu {
    pub fn new(root: RawLayout) -> Self {
        Self {
            root,
            about_to_show: false,
            hang: false,
            events: Arc::default(),
        }
    }

    pub async fn serve(self, conn: &Connection) -> zbus::Result<()> {
        conn.object_server().at(MENU_PATH, self).await?;
        Ok(())
    }

    pub async fn emit_layout_updated(
        conn: &Connection,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()> {
        Self::layout_updated(&SignalEmitter::new(conn, MENU_PATH)?, revision, parent).await
    }

    pub async fn emit_props_updated(
        conn: &Connection,
        updated: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()> {
        Self::items_properties_updated(&SignalEmitter::new(conn, MENU_PATH)?, updated, removed)
            .await
    }

    fn root(&self) -> RawLayout {
        let clone = |v: &OwnedValue| v.try_clone().expect("clone value");
        RawLayout(
            self.root.0,
            self.root
                .1
                .iter()
                .map(|(k, v)| (k.clone(), clone(v)))
                .collect(),
            self.root.2.iter().map(clone).collect(),
        )
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl FakeMenu {
    async fn get_layout(&self, _parent: i32, _depth: i32, _props: Vec<String>) -> (u32, RawLayout) {
        if self.hang {
            std::future::pending::<()>().await;
        }
        (1, self.root())
    }

    fn about_to_show(&self, _id: i32) -> bool {
        self.about_to_show
    }

    fn event(&self, id: i32, event_id: String, _data: Value<'_>, _timestamp: u32) {
        lock(&self.events).push((id, event_id));
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
}

fn row(id: i32, label: &str) -> OwnedValue {
    let mut props = Dict::new(&Signature::Str, &Signature::Variant);
    props
        .append(
            Value::from("label".to_string()),
            Value::Value(Box::new(Value::from(label.to_string()))),
        )
        .expect("label entry");
    let st = StructureBuilder::new()
        .add_field(id)
        .append_field(Value::Dict(props))
        .append_field(Value::Array(Array::new(&Signature::Variant)))
        .build()
        .expect("row structure");
    Value::Value(Box::new(Value::Structure(st)))
        .try_into()
        .expect("row value")
}

/// Root with three rows: `_Open`, `_Settings`, `_Quit` (ids 4, 5, 6).
pub(crate) fn sample_layout() -> RawLayout {
    RawLayout(
        0,
        HashMap::new(),
        vec![row(4, "_Open"), row(5, "_Settings"), row(6, "_Quit")],
    )
}
