use crate::capture::{capture_all, from_frame};
use crate::draw::{Ui, draw};
use crate::keys::{self, Action};
use crate::look::Look;
use crate::pam;
use crate::password::Password;
use crate::ring::Ring;
use crate::text::Text;
use marka_settings::LockSettings;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, LoopHandle, RegistrationToken, channel,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::WlKeyboard;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{Transform, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_shm;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path;
use std::process::ExitCode;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, PixmapMut};
use zeroize::{Zeroize, Zeroizing};

const CAPTURE_BUDGET: Duration = Duration::from_millis(300);
const FRAME: Duration = Duration::from_millis(16);

struct Surf {
    output: WlOutput,
    lock: SessionLockSurface,
    size: Option<(u32, u32)>,
    backdrop: Option<Pixmap>,
}

struct App {
    conn: Connection,
    handle: LoopHandle<'static, App>,
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    seat: SeatState,
    shm: Shm,
    pool: SlotPool,
    lock_state: SessionLockState,
    lock: Option<SessionLock>,
    locked: bool,
    finished: bool,
    surfaces: Vec<Surf>,
    backdrops: HashMap<String, Pixmap>,
    keyboard: Option<WlKeyboard>,
    look: Look,
    settings: LockSettings,
    text: Text,
    user: String,
    pw: Password,
    ring: Ring,
    ctrl: bool,
    pam_source: Option<RegistrationToken>,
    animating: bool,
    hint: Option<JoinHandle<()>>,
    exit: Option<u8>,
}

fn fail(what: &str, e: impl Display) -> ExitCode {
    log::error!("lock: {what}: {e}");
    ExitCode::FAILURE
}

pub fn run(look: Look, settings: LockSettings, user: String) -> ExitCode {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => return fail("cannot connect to the compositor", e),
    };
    let (globals, mut queue) = match registry_queue_init::<App>(&conn) {
        Ok(r) => r,
        Err(e) => return fail("cannot read the registry", e),
    };
    let qh = queue.handle();
    let mut event_loop = match EventLoop::<App>::try_new() {
        Ok(l) => l,
        Err(e) => return fail("cannot create the event loop", e),
    };
    let compositor = match CompositorState::bind(&globals, &qh) {
        Ok(c) => c,
        Err(e) => return fail("wl_compositor", e),
    };
    let shm = match Shm::bind(&globals, &qh) {
        Ok(s) => s,
        Err(e) => return fail("wl_shm", e),
    };
    let pool = match SlotPool::new(4096, &shm) {
        Ok(p) => p,
        Err(e) => return fail("cannot create a buffer pool", e),
    };
    let text = Text::new(look.font.as_deref());
    let mut app = App {
        conn: conn.clone(),
        handle: event_loop.handle(),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        seat: SeatState::new(&globals, &qh),
        shm,
        pool,
        lock_state: SessionLockState::new(&globals, &qh),
        lock: None,
        locked: false,
        finished: false,
        surfaces: Vec::new(),
        backdrops: HashMap::new(),
        keyboard: None,
        look,
        settings,
        text,
        user,
        pw: Password::default(),
        ring: Ring::new(),
        ctrl: false,
        pam_source: None,
        animating: false,
        hint: None,
        exit: None,
    };
    if let Err(e) = queue.roundtrip(&mut app) {
        return fail("wayland roundtrip", e);
    }

    let outputs: Vec<(String, Transform)> = app
        .outputs
        .outputs()
        .filter_map(|o| app.outputs.info(&o))
        .filter_map(|i| Some((i.name?, i.transform)))
        .collect();
    let frames = capture_all(
        outputs.iter().map(|(n, _)| n.clone()).collect(),
        CAPTURE_BUDGET,
    );
    let (lock_settings, bg) = (&app.settings, app.look.background);
    app.backdrops = thread::scope(|s| {
        let jobs: Vec<_> = outputs
            .iter()
            .filter_map(|(name, t)| Some((name, *t, frames.get(name)?)))
            .map(|(name, t, frame)| {
                s.spawn(move || (name.clone(), from_frame(frame, t, lock_settings, bg)))
            })
            .collect();
        jobs.into_iter().filter_map(|j| j.join().ok()).collect()
    });

    app.lock = match app.lock_state.lock(&qh) {
        Ok(l) => Some(l),
        Err(e) => return fail("compositor lacks ext-session-lock-v1", e),
    };
    // The compositor sends `locked` only once every output shows a lock surface.
    for output in app.outputs.outputs().collect::<Vec<_>>() {
        app.add_surface(output, &qh, true);
    }
    app.backdrops.clear();

    if let Err(e) = WaylandSource::new(conn, queue).insert(app.handle.clone()) {
        return fail("cannot watch the wayland socket", e);
    }
    if app.settings.clock {
        let tick = Timer::from_duration(until_now_next_minute());
        let added = app.handle.insert_source(tick, |_, _, app| {
            app.redraw();
            TimeoutAction::ToDuration(until_now_next_minute())
        });
        if let Err(e) = added {
            log::warn!("lock: clock timer: {e}");
        }
    }

    loop {
        if let Err(e) = event_loop.dispatch(None, &mut app) {
            return fail("wayland dispatch failed", e);
        }
        if let Some(code) = app.exit {
            return ExitCode::from(code);
        }
    }
}

fn until_now_next_minute() -> Duration {
    use chrono::Timelike;
    let now = chrono::Local::now();
    until_next_minute(now.second(), now.nanosecond())
}

/// A PAM success unlocks only a lock the compositor granted and has not ended.
pub fn may_unlock(is_locked: bool, finished: bool) -> bool {
    is_locked && !finished
}

/// Lock surfaces go on every output from the lock request until `finished`, not just once `locked`.
pub fn takes_new_outputs(lock_held: bool, finished: bool) -> bool {
    lock_held && !finished
}

pub fn until_next_minute(sec: u32, nanos: u32) -> Duration {
    let into = Duration::new(sec.min(59) as u64, nanos % 1_000_000_000);
    Duration::from_secs(60)
        .saturating_sub(into)
        .max(Duration::from_millis(1))
}

/// tiny-skia is RGBA premultiplied; ARGB8888 is BGRA premultiplied in little-endian memory.
pub fn to_argb8888(rgba: &mut [u8]) {
    rgba.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
}

fn set_hint(locked: bool) {
    let set = smol::block_on(async {
        marka_system::Logind::connect()
            .await?
            .set_locked_hint(locked)
            .await
    });
    if let Err(e) = set {
        log::warn!("lock: SetLockedHint({locked}): {e}");
    }
}

fn paint(
    s: &Surf,
    pool: &mut SlotPool,
    outputs: &OutputState,
    look: &Look,
    ui: &Ui,
    text: &mut Text,
) {
    let Some((w, h)) = s.size.filter(|&(w, h)| w > 0 && h > 0) else {
        return;
    };
    let scale = outputs.info(&s.output).map_or(1, |i| i.scale_factor).max(1) as u32;
    let (bw, bh) = (w * scale, h * scale);
    let (buffer, canvas) = match pool.create_buffer(
        bw as i32,
        bh as i32,
        bw as i32 * 4,
        wl_shm::Format::Argb8888,
    ) {
        Ok(b) => b,
        Err(e) => {
            log::error!("lock: cannot create a {bw}x{bh} buffer: {e}");
            return;
        }
    };
    let Some(mut pix) = PixmapMut::from_bytes(canvas, bw, bh) else {
        return;
    };
    draw(&mut pix, scale as f32, s.backdrop.as_ref(), look, ui, text);
    to_argb8888(canvas);
    let surface = s.lock.wl_surface();
    surface.set_buffer_scale(scale as i32);
    if let Err(e) = buffer.attach_to(surface) {
        log::error!("lock: attach buffer: {e:?}");
        return;
    }
    surface.damage_buffer(0, 0, bw as i32, bh as i32);
    surface.commit();
}

fn date_line(d: &impl chrono::Datelike) -> String {
    marka_i18n::trf(
        marka_i18n::Msg::DateWeekdayDayMonth,
        &[
            (
                "weekday",
                &marka_i18n::weekday(d.weekday().num_days_from_monday()),
            ),
            ("day", &d.day()),
            ("month", &marka_i18n::month(d.month())),
        ],
    )
}

impl App {
    fn redraw(&mut self) {
        let now = Instant::now();
        let clock = self.settings.clock.then(|| {
            let t = chrono::Local::now();
            (t.format("%H:%M").to_string(), date_line(&t))
        });
        let ui = Ui {
            clock,
            message: self.settings.prompt(),
            tone: self.ring.tone(now),
            shake: self.ring.shake(now),
            spin: self.ring.spin(now),
            caps: self.ring.caps(),
        };
        for s in &self.surfaces {
            paint(
                s,
                &mut self.pool,
                &self.outputs,
                &self.look,
                &ui,
                &mut self.text,
            );
        }
        if self.ring.animating(now) && !self.animating {
            self.animating = true;
            let added = self
                .handle
                .insert_source(Timer::from_duration(FRAME), |_, _, app| {
                    app.animating = false;
                    app.redraw();
                    TimeoutAction::Drop
                });
            if let Err(e) = added {
                log::warn!("lock: animation timer: {e}");
                self.animating = false;
            }
        }
    }

    fn add_surface(&mut self, output: WlOutput, qh: &QueueHandle<Self>, with_backdrop: bool) {
        let Some(lock) = &self.lock else {
            return;
        };
        let surface = self.compositor.create_surface(qh);
        let lock = lock.create_lock_surface(surface, &output, qh);
        let backdrop = with_backdrop
            .then(|| self.outputs.info(&output)?.name)
            .flatten()
            .and_then(|n| self.backdrops.remove(&n));
        self.surfaces.push(Surf {
            output,
            lock,
            size: None,
            backdrop,
        });
    }

    fn key(&mut self, mut ev: KeyEvent) {
        // Surfaces (and keyboard focus) exist before `locked`; no typing or PAM until then.
        if !self.locked {
            return;
        }
        let Some(key) = keys::key_for(ev.keysym, self.ctrl, ev.utf8.as_deref()) else {
            return;
        };
        let action = keys::handle(key, &mut self.pw, &mut self.ring, Instant::now());
        if let Some(s) = ev.utf8.as_mut() {
            s.zeroize();
        }
        if let Action::Submit(pw) = action {
            self.submit(pw);
        }
        self.redraw();
    }

    fn submit(&mut self, pw: Zeroizing<String>) {
        if let Some(old) = self.pam_source.take() {
            self.handle.remove(old);
        }
        let (tx, rx) = channel::channel::<Result<(), String>>();
        let mut answered = false;
        let added = self.handle.insert_source(rx, move |event, _, app| {
            if std::mem::replace(&mut answered, true) {
                return;
            }
            match event {
                channel::Event::Msg(Ok(())) => {
                    app.ring.finish(true, Instant::now());
                    let finished = app.finished;
                    match app
                        .lock
                        .as_ref()
                        .filter(|l| may_unlock(l.is_locked(), finished))
                    {
                        Some(lock) => {
                            lock.unlock();
                            app.after_unlock();
                        }
                        None => log::error!("lock: authenticated, but the session is not locked"),
                    }
                }
                channel::Event::Msg(Err(e)) => {
                    log::warn!("lock: authentication failed: {e}");
                    app.rejected();
                }
                channel::Event::Closed => {
                    log::error!("lock: PAM worker ended without an answer");
                    app.rejected();
                }
            }
        });
        match added {
            Ok(token) => self.pam_source = Some(token),
            Err(e) => {
                log::error!("lock: cannot watch the PAM result: {e}");
                self.rejected();
                return;
            }
        }
        let user = self.user.clone();
        // On spawn failure the dropped sender closes the channel, which counts as a rejection.
        let spawned = thread::Builder::new()
            .name("marka-lock-pam".into())
            .spawn(move || {
                let service = pam::service(Path::exists);
                log::info!("lock: checking password with PAM service {service}");
                let _ = tx.send(pam::authenticate(service, &user, &pw));
            });
        if let Err(e) = spawned {
            log::error!("lock: cannot start the PAM worker: {e}");
        }
    }

    fn rejected(&mut self) {
        self.ring.finish(false, Instant::now());
        self.redraw();
    }

    fn after_unlock(&mut self) {
        // The unlock request only counts once the compositor has read it.
        let code = match self.conn.roundtrip() {
            Ok(_) => 0,
            Err(e) => {
                log::error!("lock: roundtrip after unlock: {e}");
                1
            }
        };
        self.clear_hint();
        log::info!("lock: unlocked");
        self.exit.get_or_insert(code);
    }

    fn clear_hint(&mut self) {
        if let Some(h) = self.hint.take() {
            let _ = h.join();
        }
        set_hint(false);
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        log::info!("lock: session locked");
        self.locked = true;
        self.hint = Some(thread::spawn(|| set_hint(true)));
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        if self.locked {
            log::error!("lock: compositor ended the lock");
            self.clear_hint();
            self.exit = Some(1);
        } else {
            log::error!("lock: session already locked");
            self.exit = Some(marka_system::LOCK_ALREADY_LOCKED);
        }
        self.finished = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let Some(s) = self
            .surfaces
            .iter_mut()
            .find(|s| s.lock.wl_surface() == surface.wl_surface())
        else {
            return;
        };
        s.size = Some(configure.new_size);
        self.redraw();
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: &WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: &WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ctrl = modifiers.ctrl;
        if modifiers.caps_lock != self.ring.caps() {
            self.ring.set_caps(modifiers.caps_lock);
            self.redraw();
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability != Capability::Keyboard || self.keyboard.is_some() {
            return;
        }
        let keyboard = self.seat.get_keyboard_with_repeat(
            qh,
            &seat,
            None,
            self.handle.clone(),
            Box::new(|app, _, event| app.key(event)),
        );
        match keyboard {
            Ok(k) => self.keyboard = Some(k),
            Err(e) => log::error!("lock: no keyboard: {e}"),
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: WlOutput) {
        if takes_new_outputs(self.lock.is_some(), self.finished) {
            self.add_surface(output, qh, false);
        }
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.redraw();
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.surfaces.retain(|s| s.output != output);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(App);
delegate_dispatch2!(App);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_line_follows_language() {
        let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        marka_i18n::with_lang(marka_i18n::Lang::En, || {
            assert_eq!(date_line(&d), "Monday, 7 December");
        });
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(date_line(&d), "lunes, 7 de diciembre");
        });
    }

    #[test]
    fn pam_success_unlocks_only_a_live_lock() {
        assert!(may_unlock(true, false));
        assert!(!may_unlock(true, true));
        assert!(!may_unlock(false, false));
        assert!(!may_unlock(false, true));
    }

    #[test]
    fn new_outputs_get_surfaces_while_a_lock_is_pending_or_held() {
        assert!(takes_new_outputs(true, false));
        assert!(!takes_new_outputs(true, true));
        assert!(!takes_new_outputs(false, false));
    }

    #[test]
    fn next_minute_boundary() {
        assert_eq!(until_next_minute(0, 0), Duration::from_secs(60));
        assert_eq!(
            until_next_minute(59, 500_000_000),
            Duration::from_millis(500)
        );
        // leap second: never zero, never panics
        assert!(until_next_minute(60, 1_500_000_000) > Duration::ZERO);
    }

    #[test]
    fn premultiplied_rgba_becomes_argb8888_le() {
        let mut px = [1, 2, 3, 4, 5, 6, 7, 8];
        to_argb8888(&mut px);
        assert_eq!(px, [3, 2, 1, 4, 7, 6, 5, 8]);
    }
}
