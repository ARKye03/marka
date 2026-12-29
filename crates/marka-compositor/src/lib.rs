mod bar;
mod detect;
mod fht;
mod hypr;
mod model;

use std::io;
use std::path::PathBuf;

use marka_hyprland::{
    Hypr, HyprState, parse_client_rects, parse_devices, parse_monitors, parse_workspaces,
};

pub use bar::*;
pub use fht::client::Fht;
pub use marka_hyprland::{KeyboardInfo, main_keyboard};
pub use model::*;

#[derive(Debug, Clone)]
pub enum Compositor {
    Hyprland(Hypr),
    Fht(Fht),
}

fn invalid(e: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

impl Compositor {
    pub fn detect() -> Option<Self> {
        let hypr = Hypr::from_env().ok();
        let fht = std::env::var_os("FHTC_SOCKET_PATH")
            .map(PathBuf::from)
            .or_else(|| {
                let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
                let display = std::env::var("WAYLAND_DISPLAY").ok()?;
                detect::find_fht_socket(runtime.as_ref(), &display, |pid| {
                    std::path::Path::new(&format!("/proc/{pid}")).exists()
                })
            });
        let kind = detect::pick(
            hypr.as_ref().map(Hypr::request_socket),
            fht.as_deref(),
            std::path::Path::exists,
        )?;
        log::info!("compositor: {kind:?}");
        Some(match kind {
            Kind::Hyprland => Self::Hyprland(hypr?),
            Kind::Fht => Self::Fht(Fht::new(fht?)),
        })
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Hyprland(_) => Kind::Hyprland,
            Self::Fht(_) => Kind::Fht,
        }
    }

    pub async fn windows(&self) -> io::Result<Vec<Window>> {
        match self {
            Self::Hyprland(h) => {
                let json = h.request("j/clients").await?;
                let rects = parse_client_rects(&json).map_err(invalid)?;
                Ok(rects.into_iter().map(hypr::window).collect())
            }
            Self::Fht(f) => f.windows().await,
        }
    }

    pub async fn outputs(&self) -> io::Result<Vec<Output>> {
        match self {
            Self::Hyprland(h) => {
                let json = h.request("j/monitors").await?;
                let monitors = parse_monitors(&json).map_err(invalid)?;
                Ok(monitors.into_iter().map(hypr::output).collect())
            }
            Self::Fht(f) => f.outputs().await,
        }
    }

    /// Names of the outputs whose visible workspace shows a fullscreen window.
    pub async fn covered_outputs(&self) -> io::Result<Vec<String>> {
        match self {
            Self::Hyprland(_) => {
                let windows = self.windows().await?;
                Ok(hypr::covered(&windows, self.outputs().await?))
            }
            Self::Fht(f) => f.covered_outputs().await,
        }
    }

    pub async fn bar_state(&self) -> io::Result<BarState> {
        match self {
            Self::Hyprland(h) => {
                let s = h.snapshot().await?;
                Ok(BarState {
                    focused_ws: s.focused_ws,
                    occupied: s.occupied,
                    active_class: s.active_class,
                    active_id: s.active_addr,
                })
            }
            Self::Fht(f) => f.bar_state().await,
        }
    }

    pub async fn occupancy(&self) -> io::Result<[bool; WORKSPACE_COUNT]> {
        match self {
            Self::Hyprland(h) => {
                let json = h.request("j/workspaces").await?;
                let mut s = HyprState::default();
                s.set_occupancy(&parse_workspaces(&json).map_err(invalid)?);
                Ok(s.occupied)
            }
            Self::Fht(f) => f.occupancy().await,
        }
    }

    pub async fn dispatch(&self, a: &Action) -> io::Result<()> {
        match self {
            Self::Hyprland(h) => match hypr::lua(a) {
                Some(lua) => h.dispatch(&lua).await,
                None => Ok(()),
            },
            Self::Fht(f) => f.dispatch(a).await,
        }
    }

    pub async fn watch(&self, mut on: impl FnMut(Change)) {
        match self {
            Self::Hyprland(h) => {
                h.watch_lines(|line| {
                    if let Some(c) = hypr::change(line) {
                        on(c);
                    }
                })
                .await
            }
            Self::Fht(f) => f.watch(on).await,
        }
    }

    pub async fn keyboards(&self) -> io::Result<Vec<KeyboardInfo>> {
        match self {
            Self::Hyprland(h) => parse_devices(&h.request("j/devices").await?).map_err(invalid),
            Self::Fht(_) => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}
