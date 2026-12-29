use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Context, EventEmitter, RenderImage, Task};
use marka_apps::{AppEntry, Matcher};
use marka_mpris::{Event, Mpris, Player, Selector, Track};
use marka_runner::AppIndex;

use crate::art::{self, Art, art_path};

const BUS_PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Bus name and desktop entry that Electron apps and browsers based on Chromium also send.
const SHARED_KEYS: [&str; 2] = ["chromium", "chromium-browser"];

pub struct MediaStore {
    selector: Selector,
    mpris: Option<Mpris>,
    apps: Apps,
    app: Option<Arc<AppEntry>>,
    art: Option<Art>,
    source: Option<ArtSource>,
    scale: f32,
    /// Replaced images, which the pill removes from GPU memory.
    drops: Vec<Arc<RenderImage>>,
    loading: Option<Task<()>>,
    expiry: Option<Task<()>>,
}

/// What `art` was loaded for. It has the whole track because players may reuse one file for all.
#[derive(PartialEq)]
struct ArtSource {
    bus: String,
    track: Track,
    scale: f32,
}

/// A player jumped to another position. The store itself does not change, so nothing is redrawn.
pub struct Seeked {
    pub bus: String,
    pub position: Duration,
}

impl EventEmitter<Seeked> for MediaStore {}

impl MediaStore {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        // The index is only set after the bar opens.
        cx.observe_global::<AppIndex>(|this, cx| {
            this.apps = apps(cx);
            this.refresh(cx);
        })
        .detach();
        Self {
            selector: Selector::default(),
            mpris: None,
            apps: apps(cx),
            app: None,
            art: None,
            source: None,
            scale: 1.,
            drops: Vec::new(),
            loading: None,
            expiry: None,
        }
    }

    pub fn selector(&self) -> &Selector {
        &self.selector
    }

    /// `None` until the session bus answers.
    pub fn mpris(&self) -> Option<&Mpris> {
        self.mpris.as_ref()
    }

    /// The installed app of the shown player.
    pub fn app(&self) -> Option<&Arc<AppEntry>> {
        self.app.as_ref()
    }

    pub(crate) fn app_of(&self, player: &Player) -> Option<Arc<AppEntry>> {
        self.apps.find(player)
    }

    /// Art of the shown player. The previous one stays until the new one has loaded, or until the
    /// pill has faded out.
    pub fn art(&self) -> Option<&Art> {
        self.art.as_ref()
    }

    pub(crate) fn watch(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mpris = match Mpris::connect().await {
                Ok(m) => m,
                Err(e) => return log::warn!("media players unavailable: {e}"),
            };
            let _ = this.update(cx, |this, _| this.mpris = Some(mpris.clone()));
            mpris
                .watch(|event| {
                    let _ = this.update(cx, |this, cx| this.apply(&event, cx));
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mpris = None;
                this.selector = Selector::default();
                this.refresh(cx);
            });
        })
        .detach();
    }

    pub(crate) fn apply(&mut self, event: &Event, cx: &mut Context<Self>) {
        if let Event::Seeked { bus, position } = event {
            return cx.emit(Seeked {
                bus: bus.clone(),
                position: *position,
            });
        }
        self.selector.apply(event, cx.background_executor().now());
        self.refresh(cx);
    }

    /// Shows the player the user picked. See `Selector::choose` for how long that lasts.
    pub fn choose(&mut self, bus: &str, cx: &mut Context<Self>) {
        self.selector.choose(bus, cx.background_executor().now());
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.await_expiry(cx);
        self.app = self.selector.shown().and_then(|p| self.apps.find(p));
        self.load_art(cx);
        cx.notify();
    }

    fn await_expiry(&mut self, cx: &mut Context<Self>) {
        self.expiry = self.selector.expires_at().map(|at| {
            let wait = at.saturating_duration_since(cx.background_executor().now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.selector.tick(cx.background_executor().now());
                    this.refresh(cx);
                });
            })
        });
    }

    pub(crate) fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        if self.scale != scale {
            self.scale = scale;
            self.load_art(cx);
        }
    }

    fn load_art(&mut self, cx: &mut Context<Self>) {
        let source = self.selector.shown().map(|p| ArtSource {
            bus: p.bus.clone(),
            track: Track {
                // Often arrives later than the rest.
                length: None,
                ..p.track.clone()
            },
            scale: self.scale,
        });
        if self.source == source {
            return;
        }
        self.source = source;
        // Also drops the result of a load that is still running.
        self.loading = None;
        let Some(source) = &self.source else { return };
        let Some(path) = source.track.art_url.as_deref().and_then(art_path) else {
            return self.set_art(None);
        };
        let scale = self.scale;
        let load = cx.background_spawn(async move { art::load(&path, scale) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let art = load.await;
            let _ = this.update(cx, |this, cx| {
                this.set_art(art);
                cx.notify();
            });
        }));
    }

    fn set_art(&mut self, art: Option<Art>) {
        if let Some(old) = std::mem::replace(&mut self.art, art) {
            self.drops.extend([old.pill, old.panel]);
        }
    }

    /// Called once the pill has faded out.
    pub(crate) fn release_art(&mut self) {
        self.set_art(None);
    }

    pub(crate) fn take_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.drops)
    }
}

fn apps(cx: &App) -> Apps {
    Apps::new(cx.try_global::<AppIndex>().map_or(&[], |i| &i.apps))
}

struct Apps {
    entries: Vec<Arc<AppEntry>>,
    matcher: Matcher,
}

impl Apps {
    fn new(entries: &[Arc<AppEntry>]) -> Self {
        Self {
            entries: entries.to_vec(),
            matcher: Matcher::new(entries),
        }
    }

    /// The bus name comes first because browsers based on Chromium all send its desktop entry.
    /// Keys that do not tell such apps apart are tried last.
    fn find(&self, p: &Player) -> Option<Arc<AppEntry>> {
        let bus = p.bus.strip_prefix(BUS_PREFIX).unwrap_or(&p.bus);
        let bus = bus.split_once(".instance").map_or(bus, |(name, _)| name);
        let entry = p.desktop_entry.as_deref().unwrap_or_default();
        let entry = entry.strip_suffix(".desktop").unwrap_or(entry);
        let mut keys = [bus, entry, &p.identity];
        keys.sort_by_key(|key| SHARED_KEYS.contains(key));
        keys.into_iter().find_map(|key| {
            self.matcher
                .lookup(key, "")
                .or_else(|| self.named(key).cloned())
        })
    }

    fn named(&self, name: &str) -> Option<&Arc<AppEntry>> {
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use gpui::{Entity, TestAppContext};
    use marka_apps::parse_entry;
    use marka_mpris::{Can, PAUSED_FOR, Status};

    use super::*;

    pub(crate) fn player(bus: &str, status: Status) -> Player {
        Player {
            bus: format!("org.mpris.MediaPlayer2.{bus}"),
            identity: "Some Player".into(),
            desktop_entry: None,
            status,
            track: Track {
                title: Some("Song".into()),
                ..Track::default()
            },
            can: Can::default(),
        }
    }

    fn entry(id: &str, name: &str, exec: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n");
        Arc::new(parse_entry(id, &src, "Hyprland").unwrap())
    }

    fn found(bus: &str, desktop_entry: Option<&str>, identity: &str) -> Option<String> {
        let apps = Apps::new(&[
            entry("brave-browser.desktop", "Brave", "brave %U"),
            entry("chromium-browser.desktop", "Chromium", "chromium %U"),
            entry("org.example.Tunes.desktop", "Tunes Deluxe", "/opt/run"),
        ]);
        let mut p = player(bus, Status::Playing);
        p.desktop_entry = desktop_entry.map(Into::into);
        p.identity = identity.into();
        apps.find(&p).map(|e| e.name.clone())
    }

    #[test]
    fn bus_name_wins_over_the_desktop_entry() {
        assert_eq!(
            found("brave.instance1504", Some("chromium-browser"), "Chromium").as_deref(),
            Some("Brave")
        );
    }

    #[test]
    fn names_shared_by_chromium_based_apps_come_last() {
        let found = |entry, identity| found("chromium.instance7", Some(entry), identity);
        let tunes = Some("Tunes Deluxe");
        assert_eq!(found("org.example.Tunes", "Chromium").as_deref(), tunes);
        assert_eq!(found("chromium-browser", "Tunes Deluxe").as_deref(), tunes);
        assert_eq!(
            found("chromium-browser", "Chromium").as_deref(),
            Some("Chromium")
        );
        assert_eq!(found("chromium-browser", "z").as_deref(), Some("Chromium"));
    }

    #[test]
    fn app_is_found_by_desktop_entry_then_identity() {
        let tunes = Some("Tunes Deluxe");
        assert_eq!(found("org.example.Tunes", None, "x").as_deref(), tunes);
        assert_eq!(
            found("x", Some("org.example.Tunes"), "Brave").as_deref(),
            tunes
        );
        assert_eq!(
            found("x", Some("org.example.Tunes.desktop"), "x").as_deref(),
            tunes
        );
        assert_eq!(found("x", Some("y"), "tunes deluxe").as_deref(), tunes);
        assert_eq!(found("x", Some("y"), "z"), None);
    }

    #[test]
    fn desktop_entry_is_never_a_path() {
        assert_eq!(found("x", Some("/usr/share/applications/brave"), "z"), None);
        assert_eq!(found("x", Some("../brave-browser"), "z"), None);
    }

    fn png(dir: &Path, name: &str) -> String {
        let path = dir.join(name);
        image::RgbaImage::new(400, 200).save(&path).unwrap();
        format!("file://{}", path.display())
    }

    fn play(store: &Entity<MediaStore>, title: &str, art_url: Option<String>, cx: &mut App) {
        let mut p = player("a", Status::Playing);
        p.track.title = Some(title.into());
        p.track.art_url = art_url;
        store.update(cx, |s, cx| s.apply(&Event::Updated(p), cx));
    }

    fn art_sizes(store: &Entity<MediaStore>, cx: &TestAppContext) -> Option<[(i32, i32); 2]> {
        store.read_with(cx, |s, _| {
            let art = s.art()?;
            Some([&art.pill, &art.panel].map(|i| (i.size(0).width.0, i.size(0).height.0)))
        })
    }

    #[gpui::test]
    fn paused_player_runs_out_of_time(cx: &mut TestAppContext) {
        let store = cx.new(MediaStore::new);
        store.update(cx, |s, cx| {
            s.apply(&Event::Updated(player("a", Status::Paused)), cx);
        });
        cx.advance_clock(PAUSED_FOR - Duration::from_secs(1));
        cx.run_until_parked();
        store.read_with(cx, |s, _| assert!(s.selector().shown().is_some()));

        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        store.read_with(cx, |s, _| {
            assert!(s.selector().shown().is_none());
            assert!(s.expiry.is_none());
        });
    }

    #[gpui::test]
    fn choosing_shows_the_player_with_its_art_and_time(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = cx.new(MediaStore::new);
        store.update(cx, |s, cx| {
            let mut p = player("b", Status::Paused);
            p.track.art_url = Some(png(dir.path(), "b.png"));
            s.apply(&Event::Updated(p), cx);
        });
        cx.update(|cx| play(&store, "Song", None, cx));
        cx.run_until_parked();
        assert!(art_sizes(&store, cx).is_none());

        store.update(cx, |s, cx| s.choose("org.mpris.MediaPlayer2.b", cx));
        cx.run_until_parked();
        assert!(art_sizes(&store, cx).is_some());
        let shown = |cx: &TestAppContext| {
            store.read_with(cx, |s, _| s.selector().shown().map(|p| p.bus.clone()))
        };
        assert_eq!(shown(cx).as_deref(), Some("org.mpris.MediaPlayer2.b"));

        cx.advance_clock(PAUSED_FOR);
        cx.run_until_parked();
        assert_eq!(shown(cx).as_deref(), Some("org.mpris.MediaPlayer2.a"));
    }

    #[gpui::test]
    fn playing_schedules_nothing(cx: &mut TestAppContext) {
        let store = cx.new(MediaStore::new);
        cx.update(|cx| play(&store, "Song", None, cx));
        store.read_with(cx, |s, _| {
            assert!(s.expiry.is_none());
            assert!(s.loading.is_none());
        });
    }

    #[gpui::test]
    fn art_is_loaded_at_the_window_scale(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = cx.new(MediaStore::new);
        cx.update(|cx| play(&store, "Song", Some(png(dir.path(), "a.png")), cx));
        cx.run_until_parked();
        assert_eq!(art_sizes(&store, cx), Some([(20, 10), (96, 48)]));

        store.update(cx, |s, cx| s.set_scale(1.5, cx));
        cx.run_until_parked();
        assert_eq!(art_sizes(&store, cx), Some([(30, 15), (144, 72)]));
        store.update(cx, |s, _| assert_eq!(s.take_drops().len(), 2));
    }

    #[gpui::test]
    fn art_of_a_skipped_track_is_ignored(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = cx.new(MediaStore::new);
        let url = png(dir.path(), "a.png");
        cx.update(|cx| {
            play(&store, "First", Some(url), cx);
            play(&store, "Second", None, cx);
        });
        cx.run_until_parked();
        assert_eq!(art_sizes(&store, cx), None);
    }

    #[gpui::test]
    fn unusable_art_replaces_the_old_one(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = cx.new(MediaStore::new);
        cx.update(|cx| play(&store, "First", Some(png(dir.path(), "a.png")), cx));
        cx.run_until_parked();
        assert!(art_sizes(&store, cx).is_some());

        let missing = format!("file://{}/missing.png", dir.path().display());
        cx.update(|cx| play(&store, "Second", Some(missing), cx));
        cx.run_until_parked();
        assert_eq!(art_sizes(&store, cx), None);
    }
}
