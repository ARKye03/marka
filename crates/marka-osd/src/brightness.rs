use std::path::Path;
use std::sync::Arc;

use gpui::{App, Global};
use marka_system::backlight::SYS_ROOT;
use marka_system::{Backlight, Coalescer, Logind, Origin};
use marka_ui::commands::{self, BrightnessOp, Request, Topic};

struct Brightness {
    backlight: Option<Backlight>,
    logind: Option<Arc<Logind>>,
    writes: Arc<Coalescer<u32>>,
    last_target: Option<u32>,
}

impl Global for Brightness {}

pub(crate) fn step(bl: &Backlight, raw: u32, op: &BrightnessOp) -> u32 {
    let delta = match op {
        BrightnessOp::Up(n) => f32::from(*n),
        BrightnessOp::Down(n) => -f32::from(*n),
    } / 100.;
    bl.to_raw((bl.to_fraction(raw) + delta).clamp(0.01, 1.0))
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Brightness {
        backlight: Backlight::find(Path::new(SYS_ROOT)),
        logind: None,
        writes: Arc::new(Coalescer::new()),
        last_target: None,
    });
    cx.spawn(async move |cx| match Logind::connect().await {
        Ok(l) => cx.update(|cx| cx.global_mut::<Brightness>().logind = Some(Arc::new(l))),
        Err(e) => log::info!("brightness: logind unavailable: {e}"),
    })
    .detach();
    commands::register(cx, Topic::Brightness, Box::new(handle));
}

fn handle(req: &Request, cx: &mut App) -> Result<(), String> {
    let Request::Brightness(op) = req else {
        return Err("not a brightness request".into());
    };
    let b = cx.global::<Brightness>();
    let bl = b.backlight.clone().ok_or("no backlight")?;
    let logind = b.logind.clone().ok_or("logind unavailable")?;
    let base = match b.last_target {
        Some(raw) => raw,
        None => bl.read(Path::new(SYS_ROOT)).map_err(|e| e.to_string())?,
    };
    let target = step(&bl, base, op);
    let b = cx.global_mut::<Brightness>();
    b.last_target = Some(target);
    let writes = b.writes.clone();
    let Some(mut raw) = writes.offer(target) else {
        return Ok(());
    };
    cx.spawn(async move |cx| {
        let sent = cx
            .background_executor()
            .spawn(async move {
                loop {
                    if let Err(e) = bl.set(&logind, raw, Origin::Command).await {
                        log::warn!("set brightness: {e}");
                    }
                    // Runs after failures too, so one bad call never wedges later commands.
                    match writes.done() {
                        Some(next) => raw = next,
                        None => break raw,
                    }
                }
            })
            .await;
        // Held keys step from the pending target; once idle, sysfs is the truth again.
        cx.update(|cx| {
            let b = cx.global_mut::<Brightness>();
            if b.last_target == Some(sent) {
                b.last_target = None;
            }
        });
    })
    .detach();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_clamps() {
        let bl = Backlight {
            name: "x".into(),
            max: 200,
        };
        assert_eq!(step(&bl, 100, &BrightnessOp::Up(5)), 110);
        assert_eq!(step(&bl, 100, &BrightnessOp::Down(5)), 90);
        assert_eq!(step(&bl, 100, &BrightnessOp::Down(100)), 2);
        assert_eq!(step(&bl, 3, &BrightnessOp::Down(5)), 2);
        assert_eq!(step(&bl, 200, &BrightnessOp::Up(5)), 200);
        assert_eq!(step(&bl, 190, &BrightnessOp::Up(100)), 200);
    }
}
