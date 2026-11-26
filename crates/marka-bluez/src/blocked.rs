use marka_system::rfkill::{RadioType, Rfkill, RfkillState};
use smol::stream::{self, Stream};

use crate::model::PowerState;

pub fn is_blocked(rfkill: Option<bool>, power: PowerState) -> bool {
    rfkill == Some(true) || power == PowerState::OffBlocked
}

fn bluetooth_blocked(state: &RfkillState) -> bool {
    state
        .radios()
        .any(|(_, r)| r.kind == RadioType::Bluetooth && (r.soft || r.hard))
}

/// `None` without `/dev/rfkill`. Yields the current state first, then once per change.
pub fn watch_blocked() -> Option<impl Stream<Item = bool> + Send + Unpin + 'static> {
    let rfkill = match Rfkill::open() {
        Ok(r) => r,
        Err(e) => {
            log::info!("bluez: rfkill unavailable: {e}");
            return None;
        }
    };
    Some(Box::pin(stream::unfold(
        (rfkill, None::<bool>),
        |(mut rfkill, last)| async move {
            loop {
                let now = bluetooth_blocked(rfkill.state());
                if last != Some(now) {
                    return Some((now, (rfkill, Some(now))));
                }
                if let Err(e) = rfkill.next().await {
                    log::warn!("bluez: rfkill watch ended: {e}");
                    return None;
                }
            }
        },
    )))
}

#[cfg(test)]
mod tests {
    use marka_system::rfkill::{Event, Op, RadioType, RfkillState};

    use super::*;

    #[test]
    fn is_blocked_table() {
        assert!(is_blocked(None, PowerState::OffBlocked));
        assert!(!is_blocked(None, PowerState::Off));
        assert!(is_blocked(Some(true), PowerState::On));
        assert!(!is_blocked(Some(false), PowerState::Off));
    }

    fn radio(idx: u32, kind: RadioType, soft: bool, hard: bool) -> Event {
        Event {
            idx,
            kind,
            op: Op::Add,
            soft,
            hard,
        }
    }

    #[test]
    fn only_bluetooth_radios_count() {
        let mut state = RfkillState::default();
        state.apply(&radio(0, RadioType::Wlan, true, false));
        assert!(!bluetooth_blocked(&state));
        state.apply(&radio(1, RadioType::Bluetooth, false, false));
        assert!(!bluetooth_blocked(&state));
        state.apply(&radio(2, RadioType::Bluetooth, false, true));
        assert!(bluetooth_blocked(&state));
    }
}
