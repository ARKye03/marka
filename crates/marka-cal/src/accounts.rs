//! Adding, removing and changing accounts.

use crate::dbus::failure_text;
use crate::model::{Account, Calendar};
use crate::provider::{Client, LoginError, Provider, Secret, SignIn, Tab};
use crate::secrets::{Secrets, SecretsError};
use crate::sync::{Engine, Notice, Trouble, keep_shown};
use marka_i18n::{Msg, tr, trf};
use smol::channel::{Receiver, Sender, bounded};
use std::io;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    UnknownProvider,
    UnknownAccount,
    UnknownCalendar,
    /// The OAuth client is missing or has no id.
    NoClient,
    Secrets(SecretsError),
    Login(LoginError),
    /// The port for the browser's answer couldn't be opened.
    NoPort(io::ErrorKind),
}

impl From<SecretsError> for Failure {
    fn from(e: SecretsError) -> Self {
        Self::Secrets(e)
    }
}

impl From<LoginError> for Failure {
    fn from(e: LoginError) -> Self {
        Self::Login(e)
    }
}

/// The sign-in going on. Dropping it ends the wait for the browser.
pub(crate) struct Pending {
    ticket: u64,
    _cancel: Sender<()>,
}

struct Found {
    token: Secret,
    account: String,
    calendars: Vec<Calendar>,
    provider: Arc<dyn Provider>,
}

impl<S: Secrets + 'static> Engine<S> {
    pub fn set_shown(&self, account: &str, calendar: &str, shown: bool) -> Result<(), Failure> {
        let mut state = self.state();
        let accounts = &mut state.store.accounts;
        let account = accounts.iter_mut().find(|a| a.id == account);
        let calendars = &mut account.ok_or(Failure::UnknownAccount)?.calendars;
        let calendar = calendars.iter_mut().find(|c| c.id == calendar);
        calendar.ok_or(Failure::UnknownCalendar)?.shown = shown;
        state.save();
        self.announce(&mut state);
        Ok(())
    }

    /// Fails, and keeps the account, only if its token can be neither deleted nor revoked.
    pub async fn remove_account(&self, account: &str) -> Result<(), Failure> {
        let provider = {
            let state = self.state();
            let account = state.store.accounts.iter().find(|a| a.id == account);
            account.ok_or(Failure::UnknownAccount)?.provider.clone()
        };
        let access = match self.credentials(account, &provider, &mut None).await {
            Ok(access) => Some(access),
            Err(Trouble::Secrets(e)) => return Err(e.into()),
            Err(_) => None,
        };
        let deleted = self.secrets.remove_token(&provider, account).await;
        let revoke = access.map(|(provider, token)| {
            smol::unblock(move || {
                let revoked = provider.revoke(&token);
                if let Err(e) = &revoked {
                    log::warn!("revoking a sign-in: {e}");
                }
                revoked.is_ok()
            })
        });
        if let Err(e) = deleted {
            let revoked = match revoke {
                Some(revoke) => revoke.await,
                None => false,
            };
            if !revoked {
                return Err(e.into());
            }
            log::warn!("the revoked sign-in stays in the keyring: {e}");
        } else if let Some(revoke) = revoke {
            // The token is gone from here, so this is only a courtesy.
            revoke.detach();
        }
        let mut state = self.state();
        state.store.remove_account(account);
        state.sessions.remove(account);
        state.save();
        self.announce(&mut state);
        Ok(())
    }

    pub async fn has_client(&self, provider: &str) -> Result<bool, Failure> {
        self.service(provider).ok_or(Failure::UnknownProvider)?;
        Ok(self.secrets.client(provider).await?.is_some())
    }

    pub async fn set_client(&self, provider: &str, client: Client) -> Result<(), Failure> {
        self.service(provider).ok_or(Failure::UnknownProvider)?;
        let client = Client {
            id: client.id.trim().to_owned(),
            ..client
        };
        if client.id.is_empty() {
            return Err(Failure::NoClient);
        }
        self.secrets.set_client(provider, &client).await?;
        {
            let mut state = self.state();
            state.providers.remove(provider);
            let accounts = state.store.accounts.iter();
            let theirs = accounts.filter(|a| a.provider == provider);
            for account in theirs.map(|a| a.id.clone()).collect::<Vec<_>>() {
                let session = state.sessions.get(&account);
                let token = session.and_then(|s| s.token.clone());
                state.renew(&account, token);
            }
            self.announce(&mut state);
        }
        self.request();
        Ok(())
    }

    /// Starts a sign-in, in place of the one going on, and returns the page to open.
    /// `Notice::LoginFinished` tells how it ends.
    pub async fn login(self: &Arc<Self>, provider: &str) -> Result<String, Failure> {
        let service = self.service(provider).ok_or(Failure::UnknownProvider)?;
        let (ticket, cancelled, replaced) = self.begin();
        let started = async {
            let client = self.secrets.client(provider).await?;
            let client = client.ok_or(Failure::NoClient)?;
            let waiting = service.sign_in(client.clone());
            let waiting = waiting.map_err(|e| Failure::NoPort(e.kind()))?;
            Ok((waiting, service.connect(client)))
        };
        let (waiting, connected) = match started.await {
            Ok(started) if self.is_current(ticket) => started,
            other => {
                // A replaced sign-in ends with the new one, which isn't coming.
                if self.end(ticket) && replaced {
                    self.tell(Notice::LoginFinished(Err(LoginError::Cancelled.into())));
                }
                return Err(other.err().unwrap_or(LoginError::Cancelled.into()));
            }
        };
        let url = waiting.url().to_owned();
        let engine = self.clone();
        let provider = provider.to_owned();
        smol::spawn(async move {
            let (found, tab) = smol::unblock(move || sign_in(waiting, cancelled, connected)).await;
            // From here on it can't be cancelled.
            if !engine.end(ticket) {
                tab.show(&page_text(&Err(LoginError::Cancelled.into())))
                    .await;
                return;
            }
            let result = match found {
                Ok(found) => engine.add(&provider, found).await,
                Err(e) => Err(e.into()),
            };
            if let Err(Failure::Login(e)) = &result {
                log::warn!("sign-in: {e}");
            }
            let added = result.is_ok();
            let text = page_text(&result);
            engine.tell(Notice::LoginFinished(result));
            // After a failure it would only ask for the keyring's password again.
            if added {
                engine.request();
            }
            tab.show(&text).await;
        })
        .detach();
        Ok(url)
    }

    pub fn cancel_login(&self) {
        if self.state().login.take().is_some() {
            self.tell(Notice::LoginFinished(Err(LoginError::Cancelled.into())));
        }
    }

    /// The ticket of a new sign-in, its cancel signal, and whether another one was going on.
    fn begin(&self) -> (u64, Receiver<()>, bool) {
        let (cancel, cancelled) = bounded(1);
        let mut state = self.state();
        state.last_ticket += 1;
        let ticket = state.last_ticket;
        let pending = Pending {
            ticket,
            _cancel: cancel,
        };
        let replaced = state.login.replace(pending).is_some();
        (ticket, cancelled, replaced)
    }

    fn is_current(&self, ticket: u64) -> bool {
        let state = self.state();
        state.login.as_ref().is_some_and(|l| l.ticket == ticket)
    }

    /// `false` if it was cancelled or replaced.
    fn end(&self, ticket: u64) -> bool {
        let login = &mut self.state().login;
        login.take_if(|l| l.ticket == ticket).is_some()
    }

    async fn add(&self, provider: &str, found: Found) -> Result<String, Failure> {
        let Found {
            token,
            account,
            mut calendars,
            provider: connected,
        } = found;
        self.secrets.set_token(provider, &account, &token).await?;
        let signed_in = Some(self.now());
        let mut state = self.state();
        state.providers.insert(provider.to_owned(), connected);
        state.renew(&account, Some(token));
        let accounts = &mut state.store.accounts;
        match accounts.iter_mut().find(|a| a.id == account) {
            Some(known) => {
                keep_shown(&mut calendars, &known.calendars);
                known.calendars = calendars;
                known.signed_in = signed_in;
            }
            None => accounts.push(Account {
                id: account.clone(),
                provider: provider.to_owned(),
                calendars,
                signed_in,
            }),
        }
        state.save();
        self.announce(&mut state);
        Ok(account)
    }
}

/// Blocks until the user has answered and the account is known.
fn sign_in(
    waiting: Box<dyn SignIn>,
    cancelled: Receiver<()>,
    provider: Arc<dyn Provider>,
) -> (Result<Found, LoginError>, Tab) {
    let cancel = Box::pin(async move {
        let _ = cancelled.recv().await;
    });
    let (token, tab) = waiting.finish(cancel);
    let found = token.and_then(|token| {
        let (account, calendars) = provider.calendars(&token)?;
        Ok(Found {
            token,
            account,
            calendars,
            provider,
        })
    });
    (found, tab)
}

/// What the browser says in the end.
fn page_text(result: &Result<String, Failure>) -> String {
    match result {
        Ok(_) => tr(Msg::CalendarLoginPage).into(),
        Err(e) => trf(Msg::CalendarLoginFailedPage, &[("error", &failure_text(e))]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{ANA, BEN, World, calendar, settle, until};
    use crate::provider::ProviderError;
    use crate::secrets::MemorySecrets;
    use smol::block_on;

    fn token(secrets: &MemorySecrets, account: &str) -> Option<String> {
        let token = block_on(secrets.token("google", account)).unwrap();
        token.map(|t| t.reveal().to_owned())
    }

    fn ids(w: &World) -> Vec<String> {
        w.engine.accounts().into_iter().map(|a| a.id).collect()
    }

    /// The way the next sign-in ends.
    async fn finished(w: &World) -> Result<String, Failure> {
        crate::fake::within(async {
            loop {
                if let Notice::LoginFinished(result) = w.notices.recv().await.unwrap() {
                    return result;
                }
            }
        })
        .await
    }

    fn logins(w: &World) -> usize {
        let notices = w.notices();
        let login = |n: &&Notice| matches!(n, Notice::LoginFinished(_));
        notices.iter().filter(login).count()
    }

    /// A tab of a browser, and the page it gets in the end.
    fn browser() -> (Tab, std::thread::JoinHandle<String>) {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (tab, _) = listener.accept().unwrap();
        let page = std::thread::spawn(move || {
            let mut page = String::new();
            stream.read_to_string(&mut page).unwrap();
            page
        });
        (Tab::new(tab.try_into().unwrap()), page)
    }

    #[test]
    fn the_browser_hears_how_it_really_ended() {
        let offline = ProviderError::Offline;
        for (listing, secrets, expected) in [
            (Ok(()), None, "You can close this tab"),
            (
                Err(offline),
                None,
                "Sign-in failed. The server can't be reached",
            ),
            (
                Ok(()),
                Some(SecretsError::Locked),
                "Sign-in failed. The keyring is locked",
            ),
        ] {
            let w = World::new(&[]);
            let listing = listing.map(|()| (ANA.into(), vec![calendar(ANA)]));
            w.server.list("new", listing);
            block_on(w.engine.login("google")).unwrap();
            let (tab, page) = browser();
            w.server.open_tab(tab);
            w.secrets.fail(secrets);
            w.server.answer(0, Ok("new"));
            let page = page.join().unwrap();
            assert!(page.contains(expected), "{page}");
        }
    }

    #[test]
    fn hiding_a_calendar_survives_a_restart() {
        let w = World::new(&[ANA]);
        block_on(w.engine.sync(true));
        w.notices();
        w.engine.set_shown(ANA, ANA, false).unwrap();
        assert_eq!(w.notices(), [Notice::Changed]);
        w.engine.set_shown(ANA, ANA, false).unwrap();
        assert_eq!(w.notices(), []);
        let w = w.restart();
        assert_eq!(w.titles(), [""; 0]);
        w.engine.set_shown(ANA, ANA, true).unwrap();
        assert_eq!(w.titles(), [ANA]);
        let unknown = w.engine.set_shown(ANA, "other", true);
        assert_eq!(unknown, Err(Failure::UnknownCalendar));
    }

    #[test]
    fn removing_an_account_takes_everything_with_it() {
        block_on(async {
            let w = World::new(&[ANA, BEN]);
            w.engine.sync(true).await;
            w.notices();
            w.engine.remove_account(ANA).await.unwrap();
            assert_eq!(token(&w.secrets.inner, ANA), None);
            assert!(token(&w.secrets.inner, BEN).is_some());
            assert_eq!((ids(&w), w.titles()), (vec![BEN.into()], vec![BEN.into()]));
            assert_eq!(w.notices(), [Notice::Changed]);
            until(|| w.server.count(&format!("revoke r-{ANA}")) == 1).await;
            let again = w.engine.remove_account(ANA).await;
            assert_eq!(again, Err(Failure::UnknownAccount));
            let w = w.restart();
            assert_eq!((ids(&w), w.titles()), (vec![BEN.into()], vec![BEN.into()]));
        });
    }

    #[test]
    fn an_account_is_revoked_even_if_the_keyring_keeps_the_token() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.engine.sync(true).await;
            w.secrets.fail(SecretsError::Locked);
            w.engine.remove_account(ANA).await.unwrap();
            assert_eq!(ids(&w), [""; 0]);
            until(|| w.server.count(&format!("revoke r-{ANA}")) == 1).await;
        });
    }

    #[test]
    fn an_account_stays_if_its_token_is_neither_deleted_nor_revoked() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.engine.sync(true).await;
            w.secrets.fail(SecretsError::Locked);
            *w.server.revoke_failure.lock().unwrap() = Some(ProviderError::Offline);
            let result = w.engine.remove_account(ANA).await;
            assert_eq!(result, Err(Failure::Secrets(SecretsError::Locked)));
            assert_eq!((ids(&w), w.titles()), (vec![ANA.into()], vec![ANA.into()]));
            assert_eq!(w.saved().accounts.len(), 1);

            w.secrets.fail(None);
            w.engine.remove_account(ANA).await.unwrap();
            assert_eq!(ids(&w), [""; 0], "deleting the token is enough");
            assert_eq!(token(&w.secrets.inner, ANA), None);
        });
    }

    #[test]
    fn an_account_stays_if_its_token_cannot_be_reached_at_all() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.secrets.fail(SecretsError::Locked);
            let result = w.engine.remove_account(ANA).await;
            assert_eq!(result, Err(Failure::Secrets(SecretsError::Locked)));
            assert_eq!(w.secrets.calls(), 1, "one prompt");
            assert_eq!(ids(&w), [ANA]);
        });
    }

    #[test]
    fn a_login_adds_the_account_and_syncs_it() {
        block_on(async {
            let w = World::new(&[]);
            w.server
                .list("r-new", Ok((ANA.into(), vec![calendar("work")])));
            let engine = w.engine.clone();
            let _run = smol::spawn(async move { engine.run().await });
            let url = w.engine.login("google").await.unwrap();
            assert_eq!(url, "https://accounts.example.com/1");
            assert_eq!(w.engine.accounts(), []);
            w.server.answer(0, Ok("r-new"));
            assert_eq!(finished(&w).await, Ok(ANA.into()));
            assert_eq!(ids(&w), [ANA]);
            assert_eq!(token(&w.secrets.inner, ANA).as_deref(), Some("r-new"));
            until(|| w.server.count("events work") == 1).await;
            assert_eq!(w.saved().accounts[0].id, ANA);
        });
    }

    #[test]
    fn signing_in_again_replaces_the_token() {
        block_on(async {
            let w = World::new(&[ANA]);
            let signed_out = Err(ProviderError::SignedOut);
            w.server.list(&format!("r-{ANA}"), signed_out);
            w.engine.sync(true).await;
            w.engine.set_shown(ANA, ANA, false).unwrap();
            w.server
                .list("r-new", Ok((ANA.into(), vec![calendar(ANA)])));
            w.engine.login("google").await.unwrap();
            w.server.answer(0, Ok("r-new"));
            finished(&w).await.unwrap();
            assert_eq!(token(&w.secrets.inner, ANA).as_deref(), Some("r-new"));
            let accounts = w.engine.accounts();
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].trouble, None);
            assert!(!w.engine.calendars()[0].calendar.shown);
            w.server.asked();
            w.engine.sync(false).await;
            assert_eq!(w.server.count("calendars r-new"), 1);
        });
    }

    /// Otherwise the old token's failure would sign the new one out.
    #[test]
    fn a_login_during_a_sync_ignores_its_result() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.server
                .list("r-new", Ok((ANA.into(), vec![calendar(ANA)])));
            let signed_out = Err(ProviderError::SignedOut);
            w.server.list(&format!("r-{ANA}"), signed_out);
            w.engine.login("google").await.unwrap();
            w.server.hold(&format!("r-{ANA}"));
            let engine = w.engine.clone();
            let run = smol::spawn(async move { engine.sync(true).await });
            until(|| w.server.count(&format!("calendars r-{ANA}")) == 1).await;
            w.server.answer(0, Ok("r-new"));
            finished(&w).await.unwrap();
            w.server.let_go();
            run.await;
            assert_eq!(w.engine.accounts()[0].trouble, None);
        });
    }

    #[test]
    fn a_second_login_cancels_the_first() {
        block_on(async {
            let w = World::new(&[]);
            for (token, account) in [("r-1", ANA), ("r-2", BEN)] {
                w.server.list(token, Ok((account.into(), vec![])));
            }
            w.engine.login("google").await.unwrap();
            let url = w.engine.login("google").await.unwrap();
            assert_eq!(url, "https://accounts.example.com/2");
            w.server.answer(0, Ok("r-1"));
            settle().await;
            assert_eq!(logins(&w), 0);
            w.server.answer(1, Ok("r-2"));
            assert_eq!(finished(&w).await, Ok(BEN.into()));
            assert_eq!(ids(&w), [BEN]);
        });
    }

    #[test]
    fn a_cancelled_login_ends_once_and_adds_nothing() {
        block_on(async {
            let w = World::new(&[]);
            w.server.list("r-1", Ok((ANA.into(), vec![])));
            w.engine.cancel_login();
            assert_eq!(w.notices(), []);
            w.engine.login("google").await.unwrap();
            // The user has already answered, so the sign-in is being looked at.
            w.server.hold("r-1");
            w.server.answer(0, Ok("r-1"));
            until(|| w.server.count("calendars r-1") == 1).await;
            w.engine.cancel_login();
            let cancelled = Err(Failure::Login(LoginError::Cancelled));
            assert_eq!(finished(&w).await, cancelled);
            w.server.let_go();
            settle().await;
            assert_eq!(logins(&w), 0);
            assert_eq!(ids(&w), [""; 0]);
            assert_eq!(token(&w.secrets.inner, ANA), None);
        });
    }

    #[test]
    fn a_login_without_a_keyring_opens_nothing() {
        block_on(async {
            let w = World::new(&[]);
            for e in [SecretsError::Unavailable, SecretsError::Locked] {
                w.secrets.fail(e.clone());
                let result = w.engine.login("google").await;
                assert_eq!(result, Err(Failure::Secrets(e)));
            }
            assert_eq!(w.server.sign_ins(), 0);
            assert_eq!(w.notices(), []);
        });
    }

    #[test]
    fn a_login_that_cannot_start_still_ends_the_one_before() {
        block_on(async {
            let w = World::new(&[]);
            w.engine.login("google").await.unwrap();
            w.secrets.fail(SecretsError::Locked);
            w.engine.login("google").await.unwrap_err();
            let cancelled = Err(Failure::Login(LoginError::Cancelled));
            assert_eq!(finished(&w).await, cancelled);
        });
    }

    #[test]
    fn a_login_that_cannot_be_saved_fails() {
        block_on(async {
            let w = World::new(&[]);
            w.server.list("r-1", Ok((ANA.into(), vec![])));
            w.engine.login("google").await.unwrap();
            w.secrets.fail(SecretsError::Locked);
            w.server.answer(0, Ok("r-1"));
            let locked = Err(Failure::Secrets(SecretsError::Locked));
            assert_eq!(finished(&w).await, locked);
            assert_eq!(ids(&w), [""; 0]);
        });
    }

    #[test]
    fn failed_logins_say_why() {
        block_on(async {
            let w = World::new(&[]);
            w.engine.login("google").await.unwrap();
            w.server.answer(0, Err(LoginError::Refused));
            let refused = Err(Failure::Login(LoginError::Refused));
            assert_eq!(finished(&w).await, refused);

            w.server.list("r-1", Err(ProviderError::Offline));
            w.engine.login("google").await.unwrap();
            w.server.answer(1, Ok("r-1"));
            let offline = LoginError::Provider(ProviderError::Offline);
            assert_eq!(finished(&w).await, Err(Failure::Login(offline)));
            assert_eq!(token(&w.secrets.inner, ANA), None);
        });
    }

    #[test]
    fn a_client_is_needed_first() {
        block_on(async {
            let w = World::new(&[]);
            let client = |id: &str| Client {
                id: id.into(),
                secret: Some(Secret::new("s3cret".into())),
            };
            let unknown = Err(Failure::UnknownProvider);
            assert_eq!(w.engine.has_client("other").await, unknown);
            assert_eq!(
                w.engine.login("other").await.unwrap_err(),
                Failure::UnknownProvider
            );
            assert_eq!(w.engine.has_client("google").await, Ok(true));
            w.secrets.inner.forget_client("google");
            assert_eq!(w.engine.has_client("google").await, Ok(false));
            assert_eq!(w.engine.login("google").await, Err(Failure::NoClient));
            let empty = w.engine.set_client("google", client(" ")).await;
            assert_eq!(empty, Err(Failure::NoClient));
            w.engine
                .set_client("google", client(" id-2 "))
                .await
                .unwrap();
            let saved = w.secrets.inner.client("google").await.unwrap().unwrap();
            assert_eq!(saved.id, "id-2");
            assert_eq!(saved.secret.unwrap().reveal(), "s3cret");
            w.engine.login("google").await.unwrap();
        });
    }

    #[test]
    fn a_new_client_gives_its_accounts_another_try() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.secrets.inner.forget_client("google");
            w.engine.sync(true).await;
            assert_eq!(w.engine.accounts()[0].trouble, Some(Trouble::NoClient));
            let client = Client {
                id: "id-2".into(),
                secret: None,
            };
            w.engine.set_client("google", client).await.unwrap();
            w.engine.sync(false).await;
            assert_eq!(w.engine.accounts()[0].trouble, None);
            assert_eq!(w.titles(), [ANA]);
        });
    }
}
