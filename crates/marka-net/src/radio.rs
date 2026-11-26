use std::io;
use std::pin::Pin;

use marka_system::rfkill as rk;
use smol::stream::{self, Stream};

use crate::{RadioKind, RadioState};

/// Holds an rfkill handle for writes; its state only advances through `Rfkill::next`, so reads
/// open a fresh one.
pub(crate) struct Radio(rk::Rfkill);

fn kind(t: rk::RadioType) -> RadioKind {
    match t {
        rk::RadioType::Wlan => RadioKind::Wlan,
        rk::RadioType::Bluetooth => RadioKind::Bluetooth,
        rk::RadioType::Wwan => RadioKind::Wwan,
        _ => RadioKind::Other,
    }
}

#[allow(dead_code)]
impl Radio {
    pub fn open() -> Option<Radio> {
        match rk::Rfkill::open() {
            Ok(r) => Some(Radio(r)),
            Err(e) => {
                log::warn!("rfkill unavailable: {e}");
                None
            }
        }
    }

    pub fn states(&self) -> Vec<RadioState> {
        let fresh = rk::Rfkill::open();
        let state = fresh
            .as_ref()
            .map_or_else(|_| self.0.state(), |r| r.state());
        state
            .radios()
            .map(|(_, r)| RadioState {
                kind: kind(r.kind),
                blocked: r.soft || r.hard,
            })
            .collect()
    }

    pub fn wlan_blocked(&self) -> bool {
        let fresh = rk::Rfkill::open();
        let state = fresh
            .as_ref()
            .map_or_else(|_| self.0.state(), |r| r.state());
        state
            .radios()
            .any(|(_, r)| r.kind == rk::RadioType::Wlan && r.soft)
    }

    pub async fn unblock_wlan(&self) -> io::Result<()> {
        self.0.block(rk::RadioType::Wlan, false).await
    }

    pub async fn set_all(&self, blocked: bool) -> io::Result<()> {
        self.0.block_all(blocked).await
    }

    /// Ends on the first read error.
    pub fn changes(&self) -> io::Result<impl Stream<Item = ()> + Unpin + use<>> {
        let watch = rk::Rfkill::open()?;
        let events = stream::unfold(watch, |mut r| async move {
            r.next().await.ok().map(|_| ((), r))
        });
        Ok(Box::pin(events) as Pin<Box<dyn Stream<Item = ()>>>)
    }
}
