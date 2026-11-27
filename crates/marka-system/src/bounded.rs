use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use smol::stream::{Stream, StreamExt};

pub const BUS_TIMEOUT: Duration = Duration::from_secs(5);

/// A hung peer must not leave the UI waiting: the call fails with a message instead.
pub async fn bounded<T, E: Display>(
    limit: Duration,
    call: impl Future<Output = Result<T, E>>,
) -> Result<T, String> {
    let call = async { call.await.map_err(|e| e.to_string()) };
    let timeout = async {
        smol::Timer::after(limit).await;
        Err(format!("no reply within {}s", limit.as_secs_f32()))
    };
    smol::future::or(call, timeout).await
}

/// Waits for the next change, then swallows the rest of its burst: one real change
/// arrives as several property signals. `false` when the stream ended.
pub async fn next_burst(changes: &mut (impl Stream<Item = ()> + Unpin)) -> bool {
    if changes.next().await.is_none() {
        return false;
    }
    while let Some(Some(())) = smol::future::poll_once(changes.next()).await {}
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_burst_drains_queue_then_ends() {
        smol::block_on(async {
            let (tx, rx) = smol::channel::unbounded();
            let queue = rx.clone();
            let mut rx = Box::pin(rx);
            for _ in 0..3 {
                tx.send(()).await.unwrap();
            }
            assert!(next_burst(&mut rx).await);
            assert!(queue.is_empty());
            drop(tx);
            assert!(!next_burst(&mut rx).await);
        });
    }

    #[test]
    fn bounded_times_out_and_passes_through() {
        let ms = Duration::from_millis;
        let hung = bounded(ms(20), std::future::pending::<Result<(), String>>());
        assert!(smol::block_on(hung).is_err());
        let ok = bounded(ms(20), async { Ok::<_, String>(7) });
        assert_eq!(smol::block_on(ok), Ok(7));
        let err = bounded(ms(20), async { Err::<(), _>("boom") });
        assert_eq!(smol::block_on(err), Err("boom".to_string()));
    }
}
