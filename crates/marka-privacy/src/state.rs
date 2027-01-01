use std::time::Duration;

use gpui::{Context, Task};
use marka_i18n::{Msg, tr};
use marka_volume::Recording;

use crate::{Device, User};

/// A starting stream can vanish and come back at once, so a row stays this long after its use ends.
const LINGER: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Mic,
    Camera,
    Screen,
}

impl Kind {
    pub(crate) fn label(self) -> &'static str {
        tr(match self {
            Kind::Mic => Msg::PrivacyMic,
            Kind::Camera => Msg::PrivacyCamera,
            Kind::Screen => Msg::PrivacyScreen,
        })
    }

    fn icon(self) -> &'static str {
        match self {
            Kind::Mic => "icons/mic.svg",
            Kind::Camera => "icons/camera.svg",
            Kind::Screen => "icons/capture-screen.svg",
        }
    }
}

/// An app using something. `icon` is the asset that stands for the kind.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub kind: Kind,
    pub name: String,
    pub icon: &'static str,
}

impl Row {
    fn new(kind: Kind, name: &str) -> Self {
        let name = match name.trim() {
            "" => tr(Msg::PrivacyUnknownApp),
            name => name,
        };
        Self {
            kind,
            name: name.into(),
            icon: kind.icon(),
        }
    }
}

/// Each app once per kind, sorted by kind and then name. `recorder` is Marka's own screen recorder.
pub fn rows(mics: &[Recording], users: &[User], recorder: Option<u32>) -> Vec<Row> {
    let mics = mics
        .iter()
        .filter(|m| recorder.is_none() || m.pid != recorder)
        .map(|m| Row::new(Kind::Mic, &m.app_name));
    let users = users.iter().map(|u| {
        let kind = match u.device {
            Device::Mic => Kind::Mic,
            Device::Camera => Kind::Camera,
            Device::Screen => Kind::Screen,
        };
        Row::new(kind, &u.app_name)
    });
    let mut rows: Vec<Row> = mics.chain(users).collect();
    rows.sort();
    rows.dedup();
    rows
}

#[derive(Default)]
pub struct Privacy {
    mics: Vec<Recording>,
    users: Vec<User>,
    recorder: Option<u32>,
    rows: Vec<Row>,
    /// Rows whose use ended, each with the timer that removes it.
    leaving: Vec<(Row, Task<()>)>,
}

impl Privacy {
    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn set_users(&mut self, users: Vec<User>, cx: &mut Context<Self>) {
        self.users = users;
        self.refresh(cx);
    }

    pub(crate) fn set_mics(
        &mut self,
        mics: Vec<Recording>,
        recorder: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        // The recorder can exit before its stream is gone, so it stays known until then.
        let known = self
            .recorder
            .filter(|_| mics.iter().any(|m| m.pid == self.recorder));
        self.recorder = recorder.or(known);
        self.mics = mics;
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut rows = rows(&self.mics, &self.users, self.recorder);
        self.leaving.retain(|(row, _)| !rows.contains(row));
        for row in &self.rows {
            if !rows.contains(row) && !self.leaving.iter().any(|(r, _)| r == row) {
                self.leaving
                    .push((row.clone(), Self::leave(row.clone(), cx)));
            }
        }
        rows.extend(self.leaving.iter().map(|(row, _)| row.clone()));
        rows.sort();
        if rows != self.rows {
            self.rows = rows;
            cx.notify();
        }
    }

    fn leave(row: Row, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER).await;
            let _ = this.update(cx, |this, cx| {
                this.leaving.retain(|(r, _)| *r != row);
                this.rows.retain(|r| *r != row);
                cx.notify();
            });
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{AppContext as _, Entity, TestAppContext};
    use marka_i18n::{Lang, with_lang};

    use super::*;

    const RECORDER: u32 = 77;

    fn mic(index: u32, name: &str, pid: u32) -> Recording {
        Recording {
            index,
            app_name: name.into(),
            icon: None,
            pid: Some(pid),
        }
    }

    fn user(device: Device, name: &str, pid: Option<u32>) -> User {
        User {
            device,
            app_name: name.into(),
            icon: None,
            pid,
        }
    }

    fn shown(rows: &[Row]) -> Vec<(Kind, &str)> {
        rows.iter().map(|r| (r.kind, r.name.as_str())).collect()
    }

    #[test]
    fn rows_go_microphone_camera_screen() {
        let users = [
            user(Device::Screen, "OBS", Some(3)),
            user(Device::Camera, "Brave", None),
        ];
        let rows = rows(&[mic(1, "Zoom", 1)], &users, None);
        assert_eq!(
            shown(&rows),
            [
                (Kind::Mic, "Zoom"),
                (Kind::Camera, "Brave"),
                (Kind::Screen, "OBS"),
            ]
        );
    }

    #[test]
    fn an_app_is_one_row_per_kind() {
        let mics = [mic(1, "Brave", 1), mic(2, "Zoom", 2), mic(3, "Brave", 1)];
        let users = [
            user(Device::Camera, "Brave", Some(1)),
            user(Device::Camera, "Brave", Some(9)),
        ];
        assert_eq!(
            shown(&rows(&mics, &users, None)),
            [
                (Kind::Mic, "Brave"),
                (Kind::Mic, "Zoom"),
                (Kind::Camera, "Brave"),
            ]
        );
    }

    #[test]
    fn microphone_users_from_both_sources_are_listed() {
        let users = [
            user(Device::Mic, "Ardour", Some(3)),
            user(Device::Mic, "Zoom", Some(1)),
        ];
        assert_eq!(
            shown(&rows(&[mic(1, "Zoom", 1)], &users, None)),
            [(Kind::Mic, "Ardour"), (Kind::Mic, "Zoom")]
        );
    }

    #[test]
    fn the_recorder_is_left_out_by_pid() {
        let mics = [
            mic(1, "wl-screenrec", RECORDER),
            mic(2, "wl-screenrec", RECORDER + 1),
        ];
        assert_eq!(rows(&mics[..1], &[], Some(RECORDER)), []);
        assert_eq!(rows(&mics, &[], Some(RECORDER)).len(), 1);
    }

    #[test]
    fn an_empty_name_is_an_unknown_app() {
        let name = || rows(&[mic(1, " ", 1)], &[], None).remove(0).name;
        assert_eq!(with_lang(Lang::En, name), "Unknown app");
        assert_eq!(with_lang(Lang::Es, name), "Aplicación desconocida");
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<Privacy>, Rc<Cell<u32>>) {
        let state = cx.new(|_| Privacy::default());
        let notified = Rc::new(Cell::new(0));
        let count = notified.clone();
        cx.update(|cx| {
            cx.observe(&state, move |_, _| count.set(count.get() + 1))
                .detach()
        });
        (state, notified)
    }

    fn set_users(cx: &mut TestAppContext, state: &Entity<Privacy>, users: &[User]) {
        state.update(cx, |s, cx| s.set_users(users.to_vec(), cx));
        cx.run_until_parked();
    }

    fn names(cx: &mut TestAppContext, state: &Entity<Privacy>) -> Vec<String> {
        state.read_with(cx, |s, _| s.rows().iter().map(|r| r.name.clone()).collect())
    }

    fn wait(cx: &mut TestAppContext, time: Duration) {
        cx.advance_clock(time);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn notifies_only_when_rows_change(cx: &mut TestAppContext) {
        let (state, notified) = setup(cx);
        set_users(cx, &state, &[]);
        assert_eq!(notified.get(), 0);
        set_users(cx, &state, &[user(Device::Camera, "Brave", Some(1))]);
        assert_eq!(notified.get(), 1);
        set_users(cx, &state, &[user(Device::Camera, "Brave", Some(2))]);
        assert_eq!(notified.get(), 1);
    }

    #[gpui::test]
    fn a_brief_gap_in_use_is_not_shown(cx: &mut TestAppContext) {
        let (state, notified) = setup(cx);
        let brave = [user(Device::Camera, "Brave", Some(1))];
        set_users(cx, &state, &brave);
        set_users(cx, &state, &[]);
        wait(cx, LINGER / 2);
        assert_eq!(names(cx, &state), ["Brave"]);
        set_users(cx, &state, &brave);
        wait(cx, LINGER * 2);
        assert_eq!(names(cx, &state), ["Brave"]);
        assert_eq!(notified.get(), 1);
    }

    #[gpui::test]
    fn each_ended_use_goes_away_on_its_own_time(cx: &mut TestAppContext) {
        let (state, _) = setup(cx);
        let brave = user(Device::Camera, "Brave", Some(1));
        let zoom = user(Device::Camera, "Zoom", Some(2));
        set_users(cx, &state, &[brave, zoom.clone()]);
        set_users(cx, &state, std::slice::from_ref(&zoom));
        wait(cx, LINGER / 2);
        set_users(cx, &state, &[]);
        assert_eq!(names(cx, &state), ["Brave", "Zoom"]);
        wait(cx, LINGER / 2);
        assert_eq!(names(cx, &state), ["Zoom"]);
        wait(cx, LINGER / 2);
        assert!(names(cx, &state).is_empty());
    }

    /// The recorder's exit and the end of its stream come from two sources, in any order.
    #[gpui::test]
    fn the_recorder_stays_hidden_while_its_stream_ends(cx: &mut TestAppContext) {
        let (state, notified) = setup(cx);
        let stream = vec![mic(1, "wl-screenrec", RECORDER)];
        let mut set = |mics: &[Recording], recorder| {
            state.update(cx, |s, cx| s.set_mics(mics.to_vec(), recorder, cx));
            cx.run_until_parked();
        };
        set(&stream, Some(RECORDER));
        set(&stream, None);
        set(&stream, None);
        set(&[], None);
        assert_eq!(notified.get(), 0);
        // By now the pid can belong to another app.
        set(&stream, None);
        assert_eq!(notified.get(), 1);
    }
}
