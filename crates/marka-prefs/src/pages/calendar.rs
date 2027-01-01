use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AsyncApp, Context, Div, Entity, IntoElement, Render, Task, WeakEntity, Window, div, prelude::*,
    px,
};
use marka_i18n::{Msg, tr, trf};
use marka_system::{BUS_TIMEOUT, CalAccount, CalInfo, CalState, Calendar, bounded, next_burst};
use marka_ui::input::TextInput;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::checkbox_row;
use smol::stream::StreamExt;

use super::{label, text_button};

/// The only kind of account so far.
const PROVIDER: &str = "google";
/// How long a cancelled sign-in may take to report its end. A restarted daemon never does.
const CANCEL_GRACE: Duration = Duration::from_secs(1);

type Known = (Vec<CalAccount>, Vec<CalInfo>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Daemon {
    #[default]
    Unknown,
    Stopped,
    Silent,
    Running,
}

/// The OAuth client in the keyring.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum OAuthClient {
    #[default]
    Unknown,
    Missing,
    Saved,
    /// Why it can't be told.
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Login {
    #[default]
    Idle,
    Starting,
    /// For the user, in the browser.
    Waiting,
    Cancelling,
}

/// The account to remove, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Removal {
    #[default]
    Idle,
    Confirm(String),
    Running(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PageState {
    daemon: Daemon,
    accounts: Vec<CalAccount>,
    calendars: Vec<CalInfo>,
    oauth: OAuthClient,
    /// A question about `oauth` is on its way.
    asking: bool,
    /// Another client is being typed in place of the saved one.
    replacing: bool,
    saving: bool,
    login: Login,
    removal: Removal,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoveView {
    Disabled,
    Ask,
    Confirm,
}

#[derive(Debug, PartialEq, Eq)]
struct AccountView {
    id: String,
    status: String,
    signed_out: bool,
    remove: RemoveView,
    calendars: Vec<CalInfo>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CalView {
    notice: Option<String>,
    error: Option<String>,
    /// Offers to ask the keyring again.
    retry: bool,
    /// The fields for the client's id and secret.
    form: bool,
    cancel_form: bool,
    add: bool,
    cancel_login: bool,
    replace: bool,
    accounts: Vec<AccountView>,
}

pub(crate) fn view(s: &PageState) -> CalView {
    let error = s.error.clone();
    let down = |notice| CalView {
        notice: Some(tr(notice).into()),
        ..CalView::default()
    };
    match s.daemon {
        Daemon::Unknown => return CalView::default(),
        Daemon::Stopped => return down(Msg::PrefsCalendarNotRunning),
        Daemon::Silent => return down(Msg::PrefsCalendarNotResponding),
        Daemon::Running => {}
    }
    let idle = s.login == Login::Idle;
    let form = idle && (s.replacing || s.oauth == OAuthClient::Missing);
    // Accounts tell by themselves what is wrong with the keyring.
    let unsure = s.accounts.is_empty() && !form;
    let (notice, known) = match (&s.login, &s.oauth) {
        (Login::Starting, _) => (Some(tr(Msg::PrefsCalendarStarting).into()), true),
        (Login::Waiting, _) => (Some(tr(Msg::PrefsCalendarWaiting).into()), true),
        (Login::Cancelling, _) => (None, true),
        _ if form => (Some(tr(Msg::PrefsCalendarClientHint).into()), true),
        (_, OAuthClient::Failed(why)) if unsure && !s.asking => (Some(why.clone()), false),
        (_, OAuthClient::Unknown | OAuthClient::Failed(_)) if unsure => {
            (Some(tr(Msg::PrefsCalendarChecking).into()), false)
        }
        _ if s.accounts.is_empty() => (Some(tr(Msg::PrefsCalendarNoAccounts).into()), true),
        _ => (None, true),
    };
    let ready = idle && known && !form;
    CalView {
        notice,
        error,
        retry: !known && !s.asking && matches!(s.oauth, OAuthClient::Failed(_)),
        form,
        cancel_form: form && s.replacing && !s.saving,
        add: ready,
        cancel_login: s.login == Login::Waiting,
        replace: ready,
        accounts: s.accounts.iter().map(|a| account_view(s, a)).collect(),
    }
}

fn account_view(s: &PageState, a: &CalAccount) -> AccountView {
    AccountView {
        id: a.id.clone(),
        status: match a.state {
            CalState::Ok => tr(Msg::PrefsCalendarConnected).into(),
            _ => a.message.clone(),
        },
        signed_out: a.state == CalState::SignedOut,
        remove: match &s.removal {
            Removal::Running(_) => RemoveView::Disabled,
            Removal::Confirm(id) if *id == a.id => RemoveView::Confirm,
            _ => RemoveView::Ask,
        },
        calendars: s
            .calendars
            .iter()
            .filter(|c| c.account == a.id)
            .cloned()
            .collect(),
    }
}

impl PageState {
    /// Takes what the daemon knows; `None` when it isn't running.
    fn apply(&mut self, read: Result<Option<Known>, String>) {
        match read {
            Err(_) => self.daemon = Daemon::Silent,
            Ok(None) => {
                *self = PageState {
                    daemon: Daemon::Stopped,
                    asking: self.asking,
                    saving: self.saving,
                    ..PageState::default()
                }
            }
            Ok(Some((accounts, calendars))) => {
                if self.daemon == Daemon::Stopped {
                    self.error = None;
                }
                self.daemon = Daemon::Running;
                self.accounts = accounts;
                self.calendars = calendars;
                if self.oauth == OAuthClient::Missing && !self.may_lack_client() {
                    self.oauth = OAuthClient::Unknown;
                }
                if let Removal::Confirm(id) | Removal::Running(id) = &self.removal
                    && !self.accounts.iter().any(|a| a.id == *id)
                {
                    self.removal = Removal::Idle;
                }
            }
        }
    }

    /// Working accounts prove that there is a client.
    fn may_lack_client(&self) -> bool {
        self.accounts.is_empty() || self.accounts.iter().any(|a| a.state == CalState::SignedOut)
    }

    /// Whether to ask for the client now. Asking can open the keyring's password prompt, so after
    /// a failure only the user asks again.
    fn ask_client(&mut self) -> bool {
        let ask = self.daemon == Daemon::Running
            && !self.asking
            && matches!(self.oauth, OAuthClient::Unknown | OAuthClient::Missing)
            && self.may_lack_client();
        self.asking |= ask;
        ask
    }

    fn client_asked(&mut self, answer: Result<bool, String>) {
        self.asking = false;
        // Saved in the meantime.
        if self.saving || self.oauth == OAuthClient::Saved {
            return;
        }
        self.oauth = match answer {
            Ok(true) => OAuthClient::Saved,
            Ok(false) => OAuthClient::Missing,
            Err(why) => OAuthClient::Failed(why),
        };
    }

    fn client_saved(&mut self, result: Result<(), String>) {
        self.saving = false;
        match result {
            Ok(()) => {
                self.oauth = OAuthClient::Saved;
                self.replacing = false;
            }
            Err(why) => self.error = Some(why),
        }
    }

    fn start_login(&mut self) -> bool {
        if self.login != Login::Idle {
            return false;
        }
        self.error = None;
        self.login = Login::Starting;
        true
    }

    /// The address to open.
    fn login_started(&mut self, result: Result<String, String>) -> Option<String> {
        // The daemon may have stopped since.
        if self.login != Login::Starting {
            return None;
        }
        match result {
            Ok(url) => {
                self.login = Login::Waiting;
                Some(url)
            }
            Err(why) => {
                self.login = Login::Idle;
                self.error = Some(why);
                None
            }
        }
    }

    /// Also hears of sign-ins started elsewhere, which are not this page's concern.
    fn login_finished(&mut self, result: Result<String, String>) {
        match self.login {
            Login::Waiting => self.error = result.err(),
            Login::Cancelling => {}
            Login::Idle | Login::Starting => return,
        }
        self.login = Login::Idle;
    }

    fn cancel_login(&mut self) -> bool {
        let waiting = self.login == Login::Waiting;
        if waiting {
            self.login = Login::Cancelling;
        }
        waiting
    }

    fn ask_remove(&mut self, account: &str) {
        if !matches!(self.removal, Removal::Running(_)) {
            self.error = None;
            self.removal = Removal::Confirm(account.to_owned());
        }
    }

    fn cancel_remove(&mut self) {
        if matches!(self.removal, Removal::Confirm(_)) {
            self.removal = Removal::Idle;
        }
    }

    /// The account to remove, only when a pending confirmation is accepted.
    fn confirm_remove(&mut self) -> Option<String> {
        let Removal::Confirm(id) = &self.removal else {
            return None;
        };
        let id = id.clone();
        self.removal = Removal::Running(id.clone());
        Some(id)
    }

    fn removed(&mut self, result: Result<(), String>) {
        self.removal = Removal::Idle;
        if let Err(why) = result {
            self.error = Some(why);
        }
    }

    /// Flips the box before the daemon answers. Gives the new value.
    fn toggle(&mut self, account: &str, calendar: &str) -> Option<bool> {
        let mut calendars = self.calendars.iter_mut();
        let c = calendars.find(|c| c.account == account && c.id == calendar)?;
        c.shown = !c.shown;
        self.error = None;
        Some(c.shown)
    }
}

/// Turns an answer into the text to show when it is not the one wanted.
fn outcome<T>(answer: zbus::Result<Option<T>>) -> Result<T, String> {
    match answer {
        Ok(Some(answer)) => Ok(answer),
        Ok(None) => Err(tr(Msg::PrefsCalendarNotRunning).into()),
        Err(e) => Err(daemon_words(&e).unwrap_or_else(|| {
            log::warn!("calendar: {e}");
            tr(Msg::PrefsCalendarNotResponding).into()
        })),
    }
}

/// What the daemon says went wrong, in the user's language. Errors of the bus are in English.
fn daemon_words(e: &zbus::Error) -> Option<String> {
    use zbus::fdo::Error::{Failed, InvalidArgs};
    match e {
        zbus::Error::MethodError(name, why, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.Failed" | "org.freedesktop.DBus.Error.InvalidArgs"
        )
        .then(|| why.clone())
        .flatten(),
        zbus::Error::FDO(e) => match &**e {
            Failed(why) | InvalidArgs(why) => Some(why.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// For calls that never wait for the user.
async fn quick<T>(call: impl Future<Output = zbus::Result<Option<T>>>) -> Result<T, String> {
    let call = async { Ok::<_, String>(outcome(call.await)) };
    bounded(BUS_TIMEOUT, call).await.unwrap_or_else(|e| {
        log::warn!("calendar: {e}");
        Err(tr(Msg::PrefsCalendarNotResponding).into())
    })
}

async fn refresh(cal: &Arc<Calendar>, this: &WeakEntity<CalendarPage>, cx: &mut AsyncApp) -> bool {
    let read = async {
        let Some(accounts) = cal.accounts().await? else {
            return Ok(None);
        };
        let calendars = cal.calendars().await?;
        zbus::Result::Ok(calendars.map(|calendars| (accounts, calendars)))
    };
    let read = bounded(BUS_TIMEOUT, read).await;
    if let Err(e) = &read {
        log::warn!("calendar: read accounts: {e}");
    }
    this.update(cx, |page, cx| {
        page.state.apply(read);
        page.ask_client(cx);
        cx.notify();
    })
    .is_ok()
}

pub(crate) struct CalendarPage {
    state: PageState,
    id: Entity<TextInput>,
    secret: Entity<TextInput>,
    client: Option<Arc<Calendar>>,
    task: Option<Task<()>>,
    cancel: Option<Task<()>>,
}

impl CalendarPage {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let id = cx.new(|cx| TextInput::new("", cx));
        let secret = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            input.set_masked(true, cx);
            input
        });
        for input in [&id, &secret] {
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        Self {
            state: PageState::default(),
            id,
            secret,
            client: None,
            task: None,
            cancel: None,
        }
    }

    /// Connects and follows the daemon until the view is dropped. Idempotent.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            let cal = match bounded(BUS_TIMEOUT, Calendar::connect()).await {
                Ok(c) => Arc::new(c),
                Err(e) => {
                    log::warn!("calendar unavailable: {e}");
                    this.update(cx, |page, cx| {
                        page.state.apply(Ok(None));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // Subscribed before the first read so no event falls in the gap.
            let changes = bounded(BUS_TIMEOUT, cal.changes()).await;
            let results = bounded(BUS_TIMEOUT, cal.login_results()).await;
            let client = cal.clone();
            if this
                .update(cx, |page, _| page.client = Some(client))
                .is_err()
            {
                return;
            }
            if !refresh(&cal, &this, cx).await {
                return;
            }
            let (page, mut app) = (this.clone(), cx.clone());
            let follow_results = async {
                let mut results = match results {
                    Ok(r) => r,
                    Err(e) => return log::warn!("calendar sign-ins: {e}"),
                };
                while let Some(result) = results.next().await {
                    let told = page.update(&mut app, |page, cx| {
                        page.state.login_finished(result);
                        cx.notify();
                    });
                    if told.is_err() {
                        return;
                    }
                }
            };
            let follow_changes = async {
                let mut changes = match changes {
                    Ok(c) => c,
                    Err(e) => return log::warn!("calendar changes: {e}"),
                };
                while next_burst(&mut changes).await {
                    if !refresh(&cal, &this, cx).await {
                        return;
                    }
                }
            };
            smol::future::zip(follow_results, follow_changes).await;
        }));
    }

    /// Runs `call`, which may wait for the user to unlock the keyring and so has no time limit,
    /// and hands its result to `done`.
    fn run<T: 'static>(
        &self,
        cx: &mut Context<Self>,
        call: impl AsyncFnOnce(&Calendar) -> Result<T, String> + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
    ) {
        let Some(cal) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = call(&cal).await;
            this.update(cx, |page, cx| {
                done(page, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ask_client(&mut self, cx: &mut Context<Self>) {
        if self.client.is_some() && self.state.ask_client() {
            self.run(
                cx,
                async |c| outcome(c.has_client(PROVIDER).await),
                |page, answer, _| page.state.client_asked(answer),
            );
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.state.oauth = OAuthClient::Unknown;
        self.ask_client(cx);
        cx.notify();
    }

    fn can_save(&self, cx: &gpui::App) -> bool {
        let filled = |input: &Entity<TextInput>| !input.read(cx).content().trim().is_empty();
        !self.state.saving && filled(&self.id) && filled(&self.secret)
    }

    /// The typed id and secret. Keeps no copy of the secret.
    fn take_client(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<(String, String)> {
        if !self.can_save(cx) {
            return None;
        }
        let text = |input: &Entity<TextInput>| input.read(cx).content().trim().to_owned();
        let typed = (text(&self.id), text(&self.secret));
        self.secret.update(cx, |input, cx| input.reset(window, cx));
        self.state.error = None;
        self.state.saving = true;
        cx.notify();
        Some(typed)
    }

    fn save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        if let Some((id, secret)) = self.take_client(window, cx) {
            self.run(
                cx,
                async move |c| outcome(c.set_client(PROVIDER, &id, &secret).await),
                Self::saved,
            );
        }
    }

    fn saved(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if result.is_ok() {
            self.id.update(cx, |input, cx| input.set_content("", cx));
        }
        self.state.client_saved(result);
    }

    fn replace_client(&mut self, cx: &mut Context<Self>) {
        self.state.error = None;
        self.state.replacing = true;
        cx.notify();
    }

    fn cancel_form(&mut self, window: &Window, cx: &mut Context<Self>) {
        for input in [&self.id, &self.secret] {
            input.update(cx, |input, cx| input.reset(window, cx));
        }
        self.state.error = None;
        self.state.replacing = false;
        cx.notify();
    }

    fn login(&mut self, cx: &mut Context<Self>) {
        if self.client.is_some() && self.state.start_login() {
            self.run(
                cx,
                async |c| outcome(c.login(PROVIDER).await),
                Self::login_started,
            );
            cx.notify();
        }
    }

    fn login_started(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        if let Some(url) = self.state.login_started(result) {
            cx.open_url(&url);
        }
    }

    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        let Some(cal) = self.client.clone() else {
            return;
        };
        if !self.state.cancel_login() {
            return;
        }
        cx.notify();
        self.cancel = Some(cx.spawn(async move |this, cx| {
            let result = quick(cal.cancel_login()).await;
            if result.is_ok() {
                cx.background_executor().timer(CANCEL_GRACE).await;
            }
            this.update(cx, |page, cx| {
                if page.state.login == Login::Cancelling {
                    page.state.login = Login::Idle;
                    page.state.error = result.err();
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn confirm_remove(&mut self, cx: &mut Context<Self>) {
        if let Some(account) = self.state.confirm_remove() {
            self.run(
                cx,
                async move |c| outcome(c.remove_account(&account).await),
                |page, result, _| page.state.removed(result),
            );
            cx.notify();
        }
    }

    fn toggle(&mut self, account: String, calendar: String, cx: &mut Context<Self>) {
        let (Some(cal), Some(shown)) =
            (self.client.clone(), self.state.toggle(&account, &calendar))
        else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Err(why) = quick(cal.set_shown(&account, &calendar, shown)).await {
                this.update(cx, |page, _| page.state.error = Some(why)).ok();
                refresh(&cal, &this, cx).await;
            }
        })
        .detach();
    }

    fn form(&self, t: &Theme, v: &CalView, cx: &mut Context<Self>) -> Div {
        let s = t.shape;
        let field = |input: &Entity<TextInput>| {
            div()
                .min_w_0()
                .p(px(s.padding))
                .rounded(px(s.inner_radius()))
                .border(px(s.border_width))
                .border_color(t.palette.border)
                .bg(t.palette.surface)
                .text_sm()
                .child(input.clone())
        };
        let can_save = self.can_save(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(s.padding))
            .child(label(t, tr(Msg::PrefsCalendarClientId)))
            .child(field(&self.id))
            .child(label(t, tr(Msg::PrefsCalendarClientSecret)))
            .child(field(&self.secret))
            .child(
                div()
                    .flex()
                    .gap(px(s.padding))
                    .child(
                        text_button(
                            t,
                            "cal-save",
                            "icons/check.svg",
                            tr(Msg::PrefsCalendarSaveClient),
                            can_save,
                        )
                        .when(can_save, |d| {
                            d.on_click(cx.listener(|page, _, window, cx| page.save(window, cx)))
                        }),
                    )
                    .when(v.cancel_form, |d| {
                        d.child(
                            text_button(
                                t,
                                "cal-form-cancel",
                                "icons/close.svg",
                                tr(Msg::PowermenuCancel),
                                true,
                            )
                            .on_click(
                                cx.listener(|page, _, window, cx| page.cancel_form(window, cx)),
                            ),
                        )
                    }),
            )
    }

    fn account(
        &self,
        t: &Theme,
        i: usize,
        a: AccountView,
        can_sign_in: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let s = t.shape;
        let confirm = a.remove == RemoveView::Confirm;
        let can_remove = a.remove == RemoveView::Ask;
        let id = a.id.clone();
        let buttons = div()
            .flex()
            .gap(px(s.padding))
            .when(a.signed_out && !confirm, |d| {
                d.child(
                    text_button(
                        t,
                        ("cal-again", i),
                        "icons/refresh.svg",
                        tr(Msg::PrefsCalendarSignInAgain),
                        can_sign_in,
                    )
                    .when(can_sign_in, |d| {
                        d.on_click(cx.listener(|page, _, _, cx| page.login(cx)))
                    }),
                )
            })
            .map(|d| {
                if confirm {
                    d.child(
                        text_button(
                            t,
                            ("cal-remove-yes", i),
                            "icons/trash.svg",
                            tr(Msg::PrefsCalendarRemove),
                            true,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.confirm_remove(cx))),
                    )
                    .child(
                        text_button(
                            t,
                            ("cal-remove-no", i),
                            "icons/close.svg",
                            tr(Msg::PowermenuCancel),
                            true,
                        )
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.state.cancel_remove();
                            cx.notify();
                        })),
                    )
                } else {
                    d.child(
                        text_button(
                            t,
                            ("cal-remove", i),
                            "icons/trash.svg",
                            tr(Msg::PrefsCalendarRemove),
                            can_remove,
                        )
                        .when(can_remove, |d| {
                            d.on_click(cx.listener(move |page, _, _, cx| {
                                page.state.ask_remove(&id);
                                cx.notify();
                            }))
                        }),
                    )
                }
            });
        let this = cx.entity();
        div()
            .flex()
            .flex_col()
            .gap(px(s.padding))
            .p(px(s.padding))
            .rounded(px(s.radius))
            .border(px(s.border_width))
            .border_color(t.palette.border)
            .child(div().text_sm().truncate().child(a.id.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(t.palette.muted_foreground)
                    .child(a.status),
            )
            .children(a.calendars.into_iter().enumerate().map(|(n, c)| {
                let this = this.clone();
                checkbox_row(
                    t,
                    gpui::ElementId::from(format!("cal-shown-{i}-{n}")),
                    c.name,
                    c.shown,
                    move |cx| {
                        let (account, calendar) = (c.account.clone(), c.id.clone());
                        this.update(cx, |page, cx| page.toggle(account, calendar, cx));
                    },
                )
            }))
            .when(confirm, |d| {
                let question = trf(Msg::PrefsCalendarConfirmRemove, &[("account", &a.id)]);
                d.child(div().text_sm().child(question))
            })
            .child(buttons)
    }
}

impl Render for CalendarPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let s = t.shape;
        let mut v = view(&self.state);
        let accounts = std::mem::take(&mut v.accounts);
        let can_sign_in = v.add;
        let accounts: Vec<_> = accounts
            .into_iter()
            .enumerate()
            .map(|(i, a)| self.account(&t, i, a, can_sign_in, cx))
            .collect();
        let form = v.form.then(|| self.form(&t, &v, cx));
        let text = |text: String| div().flex_none().text_sm().child(text);
        div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .children(v.error.take().map(text))
            .children(accounts)
            .children(
                v.notice
                    .take()
                    .map(|n| text(n).text_color(t.palette.muted_foreground)),
            )
            .children(form)
            .child(
                div()
                    .flex()
                    .gap(px(s.padding))
                    .when(v.retry, |d| {
                        d.child(
                            text_button(
                                &t,
                                "cal-retry",
                                "icons/refresh.svg",
                                tr(Msg::PrefsCalendarRetry),
                                true,
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.retry(cx))),
                        )
                    })
                    .when(v.add, |d| {
                        d.child(
                            text_button(
                                &t,
                                "cal-add",
                                "icons/user.svg",
                                tr(Msg::PrefsCalendarAddAccount),
                                true,
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.login(cx))),
                        )
                    })
                    .when(v.cancel_login, |d| {
                        d.child(
                            text_button(
                                &t,
                                "cal-login-cancel",
                                "icons/close.svg",
                                tr(Msg::PowermenuCancel),
                                true,
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.cancel_login(cx))),
                        )
                    })
                    .when(v.replace, |d| {
                        d.child(
                            text_button(
                                &t,
                                "cal-replace",
                                "icons/settings.svg",
                                tr(Msg::PrefsCalendarReplaceClient),
                                true,
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.replace_client(cx))),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, WindowHandle};
    use marka_i18n::{Lang, with_lang};

    use super::*;
    use crate::pages::test_util::init;

    const ANA: &str = "ana@example.com";
    const BEN: &str = "ben@example.com";

    fn account(id: &str, state: CalState, message: &str) -> CalAccount {
        CalAccount {
            id: id.into(),
            provider: PROVIDER.into(),
            state,
            message: message.into(),
        }
    }

    fn calendar(account: &str, id: &str, shown: bool) -> CalInfo {
        CalInfo {
            account: account.into(),
            id: id.into(),
            name: id.to_uppercase(),
            color: "#123456".into(),
            shown,
        }
    }

    fn running(oauth: OAuthClient) -> PageState {
        PageState {
            daemon: Daemon::Running,
            oauth,
            ..PageState::default()
        }
    }

    fn signing_in() -> PageState {
        PageState {
            login: Login::Waiting,
            ..running(OAuthClient::Saved)
        }
    }

    fn with_accounts() -> PageState {
        PageState {
            accounts: vec![
                account("ok@example.com", CalState::Ok, ""),
                account(ANA, CalState::SignedOut, "Sign in, please"),
                account(BEN, CalState::Locked, "The keyring is locked"),
            ],
            calendars: vec![
                calendar(ANA, "work", true),
                calendar(BEN, "home", false),
                calendar(ANA, "gym", false),
            ],
            ..running(OAuthClient::Saved)
        }
    }

    fn notice(s: &PageState) -> String {
        view(s).notice.unwrap_or_default()
    }

    #[test]
    fn a_stopped_daemon_shows_only_how_to_start_it() {
        let stopped = PageState {
            daemon: Daemon::Stopped,
            ..with_accounts()
        };
        let v = view(&stopped);
        let text = v.notice.clone().unwrap();
        assert!(text.contains("marka-cal isn't running"), "{text}");
        assert!(text.contains("systemctl --user enable --now marka-cal.service"));
        let only_notice = CalView {
            notice: v.notice.clone(),
            ..CalView::default()
        };
        assert_eq!(v, only_notice);
        let silent = PageState {
            daemon: Daemon::Silent,
            ..with_accounts()
        };
        assert_eq!(notice(&silent), "marka-cal isn't responding");
        assert_eq!(view(&PageState::default()), CalView::default());
    }

    #[test]
    fn without_a_client_it_asks_for_one() {
        let v = view(&running(OAuthClient::Missing));
        assert!(v.form && !v.cancel_form);
        assert!(v.notice.unwrap().contains("docs/calendar.md"));
        assert!(!v.add && !v.replace && !v.retry);
    }

    #[test]
    fn with_a_client_an_account_can_be_added() {
        let v = view(&running(OAuthClient::Saved));
        assert!(v.add && v.replace && !v.form);
        assert_eq!(v.notice.as_deref(), Some("No accounts yet"));

        let mut replacing = running(OAuthClient::Saved);
        replacing.replacing = true;
        let v = view(&replacing);
        assert!(v.form && v.cancel_form && !v.add);
    }

    #[test]
    fn signing_in_can_only_be_cancelled() {
        let v = view(&signing_in());
        assert!(v.cancel_login && !v.add && !v.replace && !v.form);
        assert_eq!(
            v.notice.as_deref(),
            Some("Finish signing in in your browser")
        );
        let starting = PageState {
            login: Login::Starting,
            ..signing_in()
        };
        let v = view(&starting);
        assert!(!v.cancel_login && !v.add);
        assert_eq!(v.notice.as_deref(), Some("Starting the sign-in…"));
    }

    #[test]
    fn accounts_show_their_state_and_calendars() {
        let v = view(&with_accounts());
        assert!(v.add && v.notice.is_none());
        let [ok, ana, ben] = &v.accounts[..] else {
            panic!("{v:?}");
        };
        assert_eq!((ok.status.as_str(), ok.signed_out), ("Connected", false));
        assert_eq!(
            (ana.status.as_str(), ana.signed_out),
            ("Sign in, please", true)
        );
        assert_eq!(
            (ben.status.as_str(), ben.signed_out),
            ("The keyring is locked", false)
        );
        let ids = |a: &AccountView| a.calendars.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(ana), ["work", "gym"]);
        assert_eq!(ids(ben), ["home"]);
        assert!(ids(ok).is_empty());
    }

    #[test]
    fn every_state_has_text_in_both_languages() {
        let stopped = PageState {
            daemon: Daemon::Stopped,
            ..PageState::default()
        };
        let states = [
            stopped,
            running(OAuthClient::Unknown),
            running(OAuthClient::Missing),
            running(OAuthClient::Saved),
            signing_in(),
        ];
        for s in &states {
            let (en, es) = (notice(s), with_lang(Lang::Es, || notice(s)));
            assert!(!en.is_empty() && !es.is_empty() && en != es, "{en} / {es}");
        }
        with_lang(Lang::Es, || {
            assert_eq!(view(&with_accounts()).accounts[0].status, "Conectada");
        });
    }

    #[test]
    fn a_failing_keyring_is_asked_again_only_by_the_user() {
        let mut s = PageState::default();
        assert!(!s.ask_client());
        s.apply(Ok(Some((vec![], vec![]))));
        assert!(s.ask_client());
        assert!(!s.ask_client());
        s.client_asked(Err("The keyring is locked".into()));
        s.apply(Ok(Some((vec![], vec![]))));
        assert!(!s.ask_client());
        let v = view(&s);
        assert_eq!(v.notice.as_deref(), Some("The keyring is locked"));
        assert!(v.retry && !v.form && !v.add);

        // A new daemon is asked afresh.
        s.apply(Ok(None));
        s.apply(Ok(Some((vec![], vec![]))));
        assert!(s.ask_client());
    }

    #[test]
    fn working_accounts_prove_that_there_is_a_client() {
        let mut s = running(OAuthClient::Missing);
        s.apply(Ok(Some((vec![account(ANA, CalState::Ok, "")], vec![]))));
        assert!(!s.ask_client());
        assert!(!view(&s).form);
        let out = account(ANA, CalState::SignedOut, "The OAuth client is missing");
        s.apply(Ok(Some((vec![out], vec![]))));
        assert!(s.ask_client());
        s.client_asked(Ok(false));
        assert!(view(&s).form);
    }

    #[test]
    fn a_late_answer_does_not_undo_a_save() {
        let mut s = running(OAuthClient::Missing);
        assert!(s.ask_client());
        s.saving = true;
        s.client_saved(Ok(()));
        s.client_asked(Ok(false));
        assert_eq!(s.oauth, OAuthClient::Saved);
    }

    #[test]
    fn sign_in_results() {
        let mut s = signing_in();
        s.login_finished(Err("Nobody signed in".into()));
        assert_eq!(view(&s).error.as_deref(), Some("Nobody signed in"));
        assert!(view(&s).add);

        assert!(s.start_login());
        assert!(!s.start_login());
        assert_eq!(view(&s).error, None);
        assert_eq!(s.login_started(Err("No client".into())), None);
        assert_eq!(view(&s).error.as_deref(), Some("No client"));

        // What the user cancelled is no error.
        let mut s = signing_in();
        assert!(s.cancel_login());
        s.login_finished(Err("Cancelled".into()));
        assert_eq!((s.login, s.error.clone()), (Login::Idle, None));
        assert!(!s.cancel_login());

        // One started elsewhere.
        s.login_finished(Err("Cancelled".into()));
        assert_eq!(s.error, None);

        // The daemon stopped in between.
        assert!(s.start_login());
        s.apply(Ok(None));
        assert_eq!(s.login_started(Ok("https://example.com".into())), None);

        // A call that failed with the daemon says nothing about the next one.
        s.removed(Err("marka-cal isn't running".into()));
        s.apply(Ok(Some((vec![], vec![]))));
        assert_eq!(s.error, None);
    }

    #[test]
    fn removing_asks_first() {
        let mut s = with_accounts();
        let removes = |s: &PageState| {
            let accounts = view(s).accounts;
            accounts.iter().map(|a| a.remove).collect::<Vec<_>>()
        };
        use RemoveView::*;
        assert_eq!(s.confirm_remove(), None);
        s.ask_remove(ANA);
        assert_eq!(removes(&s), [Ask, Confirm, Ask]);
        s.cancel_remove();
        assert_eq!(s.confirm_remove(), None);

        s.ask_remove(ANA);
        assert_eq!(s.confirm_remove().as_deref(), Some(ANA));
        assert_eq!(s.confirm_remove(), None);
        assert_eq!(removes(&s), [Disabled; 3]);
        s.removed(Err("The keyring is locked".into()));
        assert_eq!(removes(&s), [Ask; 3]);
        assert_eq!(view(&s).error.as_deref(), Some("The keyring is locked"));

        s.ask_remove(ANA);
        s.apply(Ok(Some((vec![], vec![]))));
        assert_eq!(s.confirm_remove(), None);
    }

    #[test]
    fn a_box_flips_at_once() {
        let mut s = with_accounts();
        assert_eq!(s.toggle(ANA, "work"), Some(false));
        assert!(!s.calendars[0].shown);
        assert_eq!(s.toggle(BEN, "work"), None);
    }

    #[test]
    fn only_the_daemons_own_words_are_shown() {
        let fdo = |e| outcome::<()>(Err(zbus::Error::FDO(Box::new(e)))).unwrap_err();
        let failed = zbus::fdo::Error::Failed("El depósito está bloqueado".into());
        assert_eq!(fdo(failed), "El depósito está bloqueado");
        let gone = zbus::fdo::Error::NoReply("Message recipient disconnected".into());
        assert_eq!(fdo(gone), "marka-cal isn't responding");
        let stopped = outcome::<()>(Ok(None)).unwrap_err();
        assert!(stopped.contains("marka-cal isn't running"));
    }

    fn page(cx: &mut TestAppContext, state: PageState) -> WindowHandle<CalendarPage> {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        cx.add_window(|_, cx| CalendarPage {
            state,
            ..CalendarPage::new(cx)
        })
    }

    #[gpui::test]
    fn the_secret_is_hidden_and_forgotten_once_sent(cx: &mut TestAppContext) {
        let window = page(cx, running(OAuthClient::Missing));
        window
            .update(cx, |page, window, cx| {
                assert!(page.secret.read(cx).masked());
                assert!(!page.id.read(cx).masked());
                let fill = |input: &Entity<TextInput>, text: &'static str, cx: &mut _| {
                    input.update(cx, |input, cx| input.set_content(text, cx));
                };
                fill(&page.id, " my-id ", cx);
                assert_eq!(page.take_client(window, cx), None);

                for result in [Err("The keyring is locked".to_owned()), Ok(())] {
                    let worked = result.is_ok();
                    fill(&page.secret, " hush\n", cx);
                    let sent = page.take_client(window, cx);
                    assert_eq!(sent, Some(("my-id".into(), "hush".into())));
                    assert_eq!(page.secret.read(cx).content(), "");
                    page.saved(result, cx);
                    assert_eq!(page.secret.read(cx).content(), "");
                    assert_eq!(view(&page.state).form, !worked);
                    assert_eq!(page.id.read(cx).content().is_empty(), worked);
                    assert_eq!(page.state.error.is_none(), worked);
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn signing_in_opens_the_browser(cx: &mut TestAppContext) {
        let window = page(cx, running(OAuthClient::Saved));
        let url = "https://accounts.example.com/";
        window
            .update(cx, |page, _, cx| {
                assert!(page.state.start_login());
                page.login_started(Ok(url.into()), cx);
                assert!(view(&page.state).cancel_login);
            })
            .unwrap();
        assert_eq!(cx.platform().opened_url().as_deref(), Some(url));
    }

    #[gpui::test]
    fn renders_every_state(cx: &mut TestAppContext) {
        let mut removing = with_accounts();
        removing.ask_remove(ANA);
        removing.error = Some("The keyring is locked".into());
        let states = [
            PageState {
                daemon: Daemon::Stopped,
                ..PageState::default()
            },
            running(OAuthClient::Missing),
            running(OAuthClient::Failed("The keyring is locked".into())),
            running(OAuthClient::Saved),
            signing_in(),
            with_accounts(),
            removing,
        ];
        for state in states {
            let window = page(cx, state);
            cx.update_window(window.into(), |_, w, cx| w.draw(cx))
                .unwrap();
        }
    }
}
