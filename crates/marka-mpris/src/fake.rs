//! A fake media player served on a test bus.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::Connection;
use zbus::fdo::RequestNameFlags;
use zbus::zvariant::{ObjectPath, Value};

use crate::client::{PATH, PLAYER};
use crate::model::NAMESPACE;

#[derive(Clone)]
pub(crate) struct State {
    pub status: &'static str,
    pub title: &'static str,
    /// Property reads never answer.
    pub hang: bool,
    /// Property reads answer this late, with the state from when they were asked.
    pub delay: Duration,
}

#[derive(Clone)]
pub(crate) struct FakePlayer {
    pub conn: Connection,
    state: Arc<Mutex<State>>,
    calls: Arc<Mutex<Vec<String>>>,
}

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Fake"
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "org.test.Fake"
    }
}

impl FakePlayer {
    /// Serves the player, then takes `org.mpris.MediaPlayer2.<name>`.
    pub async fn start(conn: Connection, name: &str, hang: bool) -> Self {
        let fake = Self {
            conn: conn.clone(),
            state: Arc::new(Mutex::new(State {
                status: "Playing",
                title: "One",
                hang,
                delay: Duration::ZERO,
            })),
            calls: Arc::default(),
        };
        let server = conn.object_server();
        server.at(PATH, Root).await.unwrap();
        server.at(PATH, fake.clone()).await.unwrap();
        conn.request_name_with_flags(
            format!("{NAMESPACE}.{name}"),
            RequestNameFlags::AllowReplacement | RequestNameFlags::ReplaceExisting,
        )
        .await
        .unwrap();
        fake
    }

    pub fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// Announces only the status, whatever else changed.
    pub async fn announce(&self) {
        let changed = HashMap::from([("PlaybackStatus", Value::from(self.state().status))]);
        self.conn
            .emit_signal(
                None::<&str>,
                PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(PLAYER, changed, Vec::<&str>::new()),
            )
            .await
            .unwrap();
    }

    pub async fn emit_seeked(&self, micros: i64) {
        self.conn
            .emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &micros)
            .await
            .unwrap();
    }

    fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    fn record(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl FakePlayer {
    #[zbus(property)]
    async fn playback_status(&self) -> String {
        let state = self.state();
        if state.hang {
            std::future::pending::<()>().await;
        }
        smol::Timer::after(state.delay).await;
        state.status.into()
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, Value<'static>> {
        HashMap::from([
            ("mpris:trackid".into(), Value::from("/track/1")),
            ("xesam:title".into(), Value::from(self.state().title)),
        ])
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        1_500_000
    }

    fn play_pause(&self) {
        self.record("PlayPause".into());
    }

    fn previous(&self) {
        self.record("Previous".into());
    }

    fn next(&self) {
        self.record("Next".into());
    }

    fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        self.record(format!("SetPosition {track} {position}"));
    }
}
