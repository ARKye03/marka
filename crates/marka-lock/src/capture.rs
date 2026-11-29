use crate::backdrop::{backdrop, orient};
use marka_capture::frame::Frame;
use marka_capture::wayland::Capturer;
use marka_settings::LockSettings;
use smithay_client_toolkit::reexports::client::protocol::wl_output;
use smol::channel::Receiver;
use std::collections::HashMap;
use std::fmt::Display;
use std::time::{Duration, Instant};
use tiny_skia::{Color, Pixmap};

pub fn capture_all(names: Vec<String>, budget: Duration) -> HashMap<String, Frame> {
    let (tx, rx) = smol::channel::unbounded();
    let _tasks: Vec<_> = names
        .into_iter()
        .map(|name| {
            let tx = tx.clone();
            smol::spawn(async move {
                let frame = Capturer::output(Some(name.clone()), false).await;
                let _ = tx.send((name, frame)).await;
            })
        })
        .collect();
    drop(tx);
    smol::block_on(collect(rx, budget))
}

async fn collect<E: Display>(
    rx: Receiver<(String, Result<Frame, E>)>,
    budget: Duration,
) -> HashMap<String, Frame> {
    let deadline = Instant::now() + budget;
    let mut frames = HashMap::new();
    loop {
        let next = async { rx.recv().await.ok() };
        let late = async {
            smol::Timer::at(deadline).await;
            None
        };
        match smol::future::or(next, late).await {
            Some((name, Ok(frame))) => {
                frames.insert(name, frame);
            }
            Some((name, Err(e))) => log::warn!("lock: capture of {name} failed: {e}"),
            None => return frames,
        }
    }
}

pub fn from_frame(
    frame: &Frame,
    transform: wl_output::Transform,
    lock: &LockSettings,
    bg: Color,
) -> Pixmap {
    let bgra = frame.bgra_packed();
    if bgra.len() != frame.width as usize * frame.height as usize * 4 {
        log::warn!(
            "lock: capture is {} bytes, short of {}x{}; plain background",
            bgra.len(),
            frame.width,
            frame.height
        );
    }
    let pm = backdrop(&bgra, frame.width, frame.height, lock.blur, lock.dim, bg);
    orient(&pm, transform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_capture::frame::Format;

    fn frame(w: u32, h: u32, stride: u32, px: [u8; 4]) -> Frame {
        let mut bytes = vec![0u8; (stride * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = (y * stride + x * 4) as usize;
                bytes[p..p + 4].copy_from_slice(&px);
            }
        }
        Frame {
            width: w,
            height: h,
            stride,
            format: Format::Xrgb8888,
            bytes: bytes.into(),
        }
    }

    fn clear() -> LockSettings {
        LockSettings {
            blur: 0,
            dim: 0,
            ..LockSettings::default()
        }
    }

    #[test]
    fn padded_stride_frame_keeps_its_colour() {
        // Xrgb red with zeroed X and 8 bytes of row padding
        let pm = from_frame(
            &frame(8, 8, 40, [0, 0, 255, 0]),
            wl_output::Transform::Normal,
            &clear(),
            Color::BLACK,
        );
        assert_eq!((pm.width(), pm.height()), (2, 2));
        for p in pm.pixels() {
            let c = p.demultiply();
            assert_eq!((c.red(), c.green(), c.blue(), c.alpha()), (255, 0, 0, 255));
        }
    }

    #[test]
    fn rotated_output_swaps_backdrop_axes() {
        let pm = from_frame(
            &frame(16, 8, 64, [0, 0, 255, 255]),
            wl_output::Transform::_90,
            &clear(),
            Color::BLACK,
        );
        assert_eq!((pm.width(), pm.height()), (2, 4));
    }

    #[test]
    fn collect_keeps_finished_and_drops_late_captures() {
        let (tx, rx) = smol::channel::unbounded::<(String, Result<Frame, String>)>();
        tx.send_blocking(("A".into(), Ok(frame(1, 1, 4, [0; 4]))))
            .unwrap();
        tx.send_blocking(("B".into(), Err("no protocol".into())))
            .unwrap();
        let start = Instant::now();
        // `tx` stays alive: a capture that never answers
        let got = smol::block_on(collect(rx, Duration::from_millis(50)));
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(got.keys().collect::<Vec<_>>(), ["A"]);
        drop(tx);
    }

    #[test]
    fn collect_returns_early_when_all_captures_answered() {
        let (tx, rx) = smol::channel::unbounded::<(String, Result<Frame, String>)>();
        tx.send_blocking(("A".into(), Ok(frame(1, 1, 4, [0; 4]))))
            .unwrap();
        drop(tx);
        let start = Instant::now();
        let got = smol::block_on(collect(rx, Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(got.len(), 1);
    }
}
