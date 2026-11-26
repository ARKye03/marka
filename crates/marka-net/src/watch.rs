use std::time::{Duration, Instant};

use smol::stream::{Stream, StreamExt};

use crate::Snapshot;

pub const SETTLE: Duration = Duration::from_millis(100);

/// NetworkManager spreads one change over several messages, but continuous signals (AP strength)
/// must not starve the snapshot, so a burst is cut off after this long.
const BURST_CAP: Duration = Duration::from_secs(1);

pub fn status_line(s: &Snapshot) -> String {
    let wifi = s.wifi.as_ref().map_or("none", |w| match w.enabled {
        true => "on",
        false => "off",
    });
    let connected = s
        .connected()
        .map_or("-".to_owned(), |n| format!("\"{}\"", n.name));
    let networks = s.wifi.as_ref().map_or(0, |w| w.networks.len());
    let wired = s.wired.as_ref().map_or("-".to_owned(), |w| {
        format!("{}:{}", w.iface, if w.connected { "up" } else { "down" })
    });
    let vpns: Vec<&str> = s.vpns.iter().map(|v| v.name.as_str()).collect();
    let vpn = if vpns.is_empty() {
        "-".to_owned()
    } else {
        vpns.join(",")
    };
    let airplane = s.airplane.map_or("-", |a| if a { "on" } else { "off" });
    format!(
        "nm={} wifi={wifi} connected={connected} networks={networks} wired={wired} vpn={vpn} airplane={airplane}",
        if s.nm { "up" } else { "down" }
    )
}

/// Waits for one item, then drains until `settle` passes quietly or the burst cap is reached.
/// `false` when the stream has ended.
pub async fn next_burst(changes: &mut (impl Stream<Item = ()> + Unpin), settle: Duration) -> bool {
    if changes.next().await.is_none() {
        return false;
    }
    let deadline = Instant::now() + BURST_CAP;
    loop {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(settle);
        if wait.is_zero() {
            return true;
        }
        let next = async { Some(changes.next().await) };
        let quiet = async {
            smol::Timer::after(wait).await;
            None
        };
        if !matches!(smol::future::or(next, quiet).await, Some(Some(()))) {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use smol::channel::unbounded;

    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    async fn quiet_for(ms: u64, f: impl Future<Output = bool>) -> bool {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(MS(ms)).await;
            None
        })
        .await
        .is_none()
    }

    #[test]
    fn next_burst_coalesces() {
        smol::block_on(async {
            let (tx, rx) = unbounded::<()>();
            let mut rx = Box::pin(rx);
            for _ in 0..3 {
                tx.send(()).await.unwrap();
            }
            assert!(next_burst(&mut rx, MS(50)).await);
            assert!(quiet_for(300, next_burst(&mut rx, MS(50))).await);
            drop(tx);
            assert!(!next_burst(&mut rx, MS(50)).await);
        });
    }

    #[test]
    fn next_burst_is_capped_under_continuous_signals() {
        smol::block_on(async {
            let (tx, rx) = unbounded::<()>();
            let mut rx = Box::pin(rx);
            let sender = smol::spawn(async move {
                for _ in 0..40 {
                    if tx.send(()).await.is_err() {
                        break;
                    }
                    smol::Timer::after(MS(50)).await;
                }
            });
            let started = Instant::now();
            assert!(next_burst(&mut rx, SETTLE).await);
            assert!(started.elapsed() < MS(1600), "{:?}", started.elapsed());
            sender.cancel().await;
        });
    }
}
