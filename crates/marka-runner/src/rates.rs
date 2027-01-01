use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, AppContext, Global, Task};
use marka_rates::{Rates, load_last_try, save_last_try, should_fetch};

use crate::model::RatesState;

type Fetch = Rc<dyn Fn(&App) -> Task<Result<String, String>>>;

/// Exchange rates shared by every runner window. A separate global, so runners can observe it.
pub(crate) struct RateStore {
    path: PathBuf,
    fetch: Fetch,
    rates: Option<Arc<Rates>>,
    /// Whether the cache at `path` and the last try were read.
    loaded: bool,
    last_try: Option<u64>,
    busy: bool,
}

impl Global for RateStore {}

impl RateStore {
    pub fn new(path: PathBuf, fetch: Fetch) -> Self {
        Self {
            path,
            fetch,
            rates: None,
            loaded: false,
            last_try: None,
            busy: false,
        }
    }

    pub fn detect() -> Self {
        Self::new(
            marka_settings::state_dir().join("rates.json"),
            // `unblock` has its own threads; a slow download would hold up a background worker.
            Rc::new(|cx| cx.background_spawn(smol::unblock(marka_rates::fetch))),
        )
    }

    fn wants_fetch(&self) -> bool {
        should_fetch(self.rates.as_deref(), self.last_try, unix_now())
    }
}

pub(crate) fn state(cx: &App) -> RatesState {
    match cx.try_global::<RateStore>() {
        Some(RateStore {
            rates: Some(rates), ..
        }) => RatesState::Ready(rates.clone()),
        Some(RateStore { busy: true, .. }) => RatesState::Fetching,
        _ => RatesState::Unavailable,
    }
}

/// Loads the cache the first time, then downloads the table if it is due. Runs at most once at a
/// time and outlives the window that asked.
pub(crate) fn request(cx: &mut App) {
    let Some(store) = cx.try_global::<RateStore>() else {
        return;
    };
    if store.busy || (store.loaded && !store.wants_fetch()) {
        return;
    }
    let (path, fetch, loaded) = (store.path.clone(), store.fetch.clone(), store.loaded);
    let try_path = path.with_extension("try");
    cx.global_mut::<RateStore>().busy = true;
    cx.spawn(async move |cx| {
        if !loaded {
            let (path, try_path) = (path.clone(), try_path.clone());
            let (cached, last_try) = cx
                .background_spawn(async move { (Rates::load(&path), load_last_try(&try_path)) })
                .await;
            cx.update(|cx| {
                let store = cx.global_mut::<RateStore>();
                store.rates = cached.map(Arc::new);
                store.last_try = last_try;
                store.loaded = true;
            });
        }
        let trying = cx.update(|cx| {
            if !cx.global::<RateStore>().wants_fetch() {
                return None;
            }
            let now = unix_now();
            cx.global_mut::<RateStore>().last_try = Some(now);
            Some(now)
        });
        let fresh = match trying {
            Some(now) => {
                cx.background_spawn(async move {
                    if let Err(e) = save_last_try(&try_path, now) {
                        log::warn!("save {}: {e}", try_path.display());
                    }
                })
                .await;
                let json = cx.update(|cx| fetch(cx)).await;
                cx.background_spawn(async move {
                    json.and_then(|json| Rates::store(&json, &path))
                        .inspect_err(|e| log::warn!("exchange rates: {e}"))
                        .ok()
                })
                .await
            }
            None => None,
        };
        cx.update(|cx| {
            let store = cx.global_mut::<RateStore>();
            store.busy = false;
            if let Some(rates) = fresh {
                store.rates = Some(Arc::new(rates));
            }
        });
    })
    .detach();
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
