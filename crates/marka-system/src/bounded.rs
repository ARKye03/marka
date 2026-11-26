use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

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

#[cfg(test)]
mod tests {
    use super::*;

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
