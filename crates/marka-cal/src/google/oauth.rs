use super::{accept, parse, safe_code};
use crate::http::{Http, Request};
use crate::provider::{Client, ProviderError, Secret};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use marka_i18n::{Msg, tr};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use smol::channel::Sender;
use smol::future::or;
use smol::io::{AsyncReadExt, AsyncWriteExt};
use smol::net::{TcpListener, TcpStream};
use smol::{LocalExecutor, Timer};
use std::fmt;
use std::io;
use std::net::Ipv4Addr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use url::{Url, form_urlencoded};
use zeroize::Zeroizing;

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";

const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEAD: usize = 8 * 1024;
/// An access token is renewed this long before it expires.
const MARGIN: TimeDelta = TimeDelta::seconds(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    Cancelled,
    TimedOut,
    /// The user said no.
    Refused,
    /// Google gave no lasting sign-in.
    NoRefreshToken,
    Provider(ProviderError),
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the sign-in was cancelled"),
            Self::TimedOut => f.write_str("nobody signed in within 5 minutes"),
            Self::Refused => f.write_str("access to the calendar was refused"),
            Self::NoRefreshToken => f.write_str("Google didn't return a refresh token"),
            Self::Provider(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LoginError {}

impl From<ProviderError> for LoginError {
    fn from(e: ProviderError) -> Self {
        Self::Provider(e)
    }
}

type Answer = Result<Secret, LoginError>;

/// A sign-in waiting for the browser to come back to a port on this machine.
pub struct Login {
    client: Client,
    listener: TcpListener,
    redirect: String,
    url: String,
    state: String,
    verifier: Secret,
    timeout: Duration,
    client_timeout: Duration,
}

impl Login {
    pub fn start(client: Client) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let redirect = format!("http://{}", listener.local_addr()?);
        let verifier = Secret::new(random()?);
        let state = random()?;
        let url = Url::parse_with_params(
            AUTH_URL,
            [
                ("client_id", client.id.as_str()),
                ("redirect_uri", &redirect),
                ("response_type", "code"),
                ("scope", SCOPE),
                ("access_type", "offline"),
                // Without it Google leaves out the refresh token after the first sign-in.
                ("prompt", "consent"),
                ("code_challenge", &challenge(&verifier)),
                ("code_challenge_method", "S256"),
                ("state", &state),
            ],
        )
        .map_err(io::Error::other)?;
        Ok(Self {
            client,
            listener: listener.try_into()?,
            redirect,
            url: url.into(),
            state,
            verifier,
            timeout: LOGIN_TIMEOUT,
            client_timeout: CLIENT_TIMEOUT,
        })
    }

    /// The page to open in the browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Blocks until the user answers, then trades the code for a refresh token.
    /// `cancel` only ends the wait for the user.
    pub fn finish(
        self,
        http: &dyn Http,
        cancel: impl Future<Output = ()>,
    ) -> Result<Secret, LoginError> {
        let code = smol::block_on(self.answer(cancel))?;
        let Self {
            client,
            listener,
            redirect,
            verifier,
            ..
        } = self;
        drop(listener);
        exchange(&client, http, &code, &verifier, &redirect)
    }

    async fn answer(&self, cancel: impl Future<Output = ()>) -> Answer {
        let (tx, rx) = smol::channel::bounded(1);
        // Each client has its own task, since browsers open spare connections and leave them idle.
        let clients = LocalExecutor::new();
        let cancelled = async {
            cancel.await;
            Err(LoginError::Cancelled)
        };
        let timed_out = async {
            Timer::after(self.timeout).await;
            Err(LoginError::TimedOut)
        };
        let answered = async { rx.recv().await.unwrap_or(Err(LoginError::Cancelled)) };
        let serving = clients.run(or(answered, self.accept(&clients, tx)));
        or(or(cancelled, timed_out), serving).await
    }

    async fn accept<'a>(&'a self, clients: &LocalExecutor<'a>, tx: Sender<Answer>) -> Answer {
        loop {
            match self.listener.accept().await {
                Ok((stream, _)) => {
                    let tx = tx.clone();
                    let limit = self.client_timeout;
                    clients
                        .spawn(async move {
                            let late = async {
                                Timer::after(limit).await;
                                None
                            };
                            if let Some(answer) = or(serve(stream, &self.state), late).await {
                                // Full if another tab answered first.
                                let _ = tx.try_send(answer);
                            }
                        })
                        .detach();
                }
                Err(e) => {
                    log::warn!("sign-in callback: {e}");
                    Timer::after(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

async fn serve(mut stream: TcpStream, state: &str) -> Option<Answer> {
    let head = read_head(&mut stream).await?;
    let (status, answer) = route(&head, state);
    let page = match answer {
        Some(_) => format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Marka</title><p>{}</p>",
            tr(Msg::CalendarLoginPage)
        ),
        None => String::new(),
    };
    let reply = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    // The answer counts even if the tab is already gone.
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.close().await;
    answer
}

/// `None` if the client hangs up first or sends too much.
async fn read_head(stream: &mut TcpStream) -> Option<Zeroizing<Vec<u8>>> {
    let mut head = Zeroizing::new(vec![0; MAX_HEAD]);
    let mut len = 0;
    while len < MAX_HEAD {
        let n = stream.read(&mut head[len..]).await.ok()?;
        if n == 0 {
            return None;
        }
        len += n;
        if head[..len].windows(4).any(|w| w == b"\r\n\r\n") {
            head.truncate(len);
            return Some(head);
        }
    }
    None
}

/// The status to reply with, and the user's answer if this was the callback.
fn route(head: &[u8], state: &str) -> (&'static str, Option<Answer>) {
    const BAD: (&str, Option<Answer>) = ("400 Bad Request", None);
    let Some(target) = std::str::from_utf8(head)
        .ok()
        .and_then(|head| head.strip_prefix("GET ")?.split([' ', '\r']).next())
    else {
        return BAD;
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/" {
        return ("404 Not Found", None);
    }
    let param = |name: &str| {
        form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if param("state").as_deref() != Some(state) {
        return BAD;
    }
    let answer = match (param("error"), param("code")) {
        (Some(e), _) if e == "access_denied" => Err(LoginError::Refused),
        (Some(e), _) => {
            Err(ProviderError::Other(safe_code(&e).unwrap_or("unknown error").into()).into())
        }
        (None, Some(code)) if !code.is_empty() => Ok(Secret::new(code)),
        _ => return BAD,
    };
    ("200 OK", Some(answer))
}

/// 32 random bytes as URL-safe text, the length RFC 7636 recommends for a verifier.
fn random() -> io::Result<String> {
    let mut bytes = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *bytes)?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(*bytes))
}

fn challenge(verifier: &Secret) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.reveal()))
}

#[derive(Deserialize)]
struct Tokens {
    access_token: Secret,
    #[serde(default)]
    expires_in: u32,
    refresh_token: Option<Secret>,
}

fn exchange(
    client: &Client,
    http: &dyn Http,
    code: &Secret,
    verifier: &Secret,
    redirect: &str,
) -> Result<Secret, LoginError> {
    let tokens = ask(
        client,
        http,
        &[
            ("grant_type", "authorization_code"),
            ("code", code.reveal()),
            ("code_verifier", verifier.reveal()),
            ("redirect_uri", redirect),
        ],
    )
    .map_err(|e| match e {
        // Here it's the code that is bad: there is no sign-in to lose yet.
        ProviderError::SignedOut => ProviderError::Other("invalid_grant".into()),
        e => e,
    })?;
    tokens.refresh_token.ok_or(LoginError::NoRefreshToken)
}

fn ask(client: &Client, http: &dyn Http, fields: &[(&str, &str)]) -> Result<Tokens, ProviderError> {
    let mut fields = fields.to_vec();
    fields.push(("client_id", &client.id));
    if let Some(secret) = &client.secret {
        fields.push(("client_secret", secret.reveal()));
    }
    let reply = http.send(Request {
        url: TOKEN_URL.into(),
        bearer: None,
        form: Some(form(&fields)),
    })?;
    parse(&accept(reply)?)
}

pub fn form(fields: &[(&str, &str)]) -> Secret {
    // Large enough not to grow, which would leave copies behind.
    let size = fields
        .iter()
        .map(|(k, v)| 3 * (k.len() + v.len()) + 2)
        .sum();
    Secret::new(
        form_urlencoded::Serializer::new(String::with_capacity(size))
            .extend_pairs(fields)
            .finish(),
    )
}

/// Access tokens in use, by the refresh token they came from.
#[derive(Default)]
pub struct AccessTokens(Mutex<Vec<Access>>);

struct Access {
    refresh: Secret,
    token: Secret,
    renew_at: DateTime<Utc>,
}

impl AccessTokens {
    pub fn get(
        &self,
        client: &Client,
        http: &dyn Http,
        refresh: &Secret,
        now: DateTime<Utc>,
    ) -> Result<Secret, ProviderError> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|a| now < a.renew_at);
        if let Some(access) = held.iter().find(|a| a.refresh == *refresh) {
            return Ok(access.token.clone());
        }
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.reveal()),
        ];
        let tokens = ask(client, http, &fields)?;
        held.push(Access {
            refresh: refresh.clone(),
            token: tokens.access_token.clone(),
            renew_at: now + TimeDelta::seconds(tokens.expires_in.into()) - MARGIN,
        });
        Ok(tokens.access_token)
    }

    pub fn forget(&self, refresh: &Secret) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|a| a.refresh != *refresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpError;
    use crate::http::fake::{Fake, reply};
    use std::io::{Read, Write};
    use std::net::TcpStream as Std;
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const TOKENS: &str = r#"{"access_token":"acc3ss","expires_in":3599,"refresh_token":"r3fresh"}"#;

    fn client() -> Client {
        Client {
            id: "id-1".into(),
            secret: Some(Secret::new("s3cret".into())),
        }
    }

    fn login() -> Login {
        let mut login = Login::start(client()).unwrap();
        login.timeout = Duration::from_secs(20);
        login
    }

    fn param(url: &str, name: &str) -> String {
        let url = Url::parse(url).unwrap();
        let found = url.query_pairs().find(|(k, _)| k == name);
        found.unwrap_or_else(|| panic!("no {name}")).1.into_owned()
    }

    fn never() -> impl Future<Output = ()> {
        std::future::pending()
    }

    type Done = (Result<Secret, LoginError>, Fake);

    /// Finishes `login` on another thread, with Google giving out tokens once.
    fn waiting(login: Login) -> (String, String, JoinHandle<Done>) {
        let addr = login.redirect.strip_prefix("http://").unwrap().to_owned();
        let state = login.state.clone();
        let thread = thread::spawn(move || {
            let http = Fake::new([reply(200, TOKENS)]);
            (login.finish(&http, never()), http)
        });
        (addr, state, thread)
    }

    fn connect(addr: &str) -> Std {
        let stream = Std::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
    }

    fn visit(addr: &str, target: &str) -> String {
        let mut stream = connect(addr);
        write!(stream, "GET {target} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
        let mut page = String::new();
        stream.read_to_string(&mut page).unwrap();
        page
    }

    #[test]
    fn pkce() {
        let verifier = Secret::new("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(
            challenge(&verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (a, b) = (login(), login());
        assert_ne!(a.verifier, b.verifier);
        assert_ne!(a.state, b.state);
        assert_eq!(a.verifier.reveal().len(), 43);
        assert_eq!(param(a.url(), "code_challenge"), challenge(&a.verifier));
        assert_eq!(param(a.url(), "state"), a.state);
    }

    #[test]
    fn url_asks_for_what_we_need() {
        let login = login();
        let url = login.url();
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        let port = login.listener.local_addr().unwrap().port();
        for (name, value) in [
            ("client_id", "id-1"),
            ("response_type", "code"),
            ("scope", "https://www.googleapis.com/auth/calendar.readonly"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("code_challenge_method", "S256"),
            ("redirect_uri", &format!("http://127.0.0.1:{port}")),
        ] {
            assert_eq!(param(url, name), value);
        }
        assert!(!url.contains("s3cret"));
        assert!(!url.contains(login.verifier.reveal()));
    }

    #[test]
    fn listens_on_this_machine_only() {
        let addr = login().listener.local_addr().unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn a_code_becomes_a_refresh_token() {
        let login = login();
        let verifier = login.verifier.clone();
        let (addr, state, done) = waiting(login);
        let page = visit(&addr, &format!("/?state={state}&code=4%2Fc0de&scope=x"));
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(page.contains("close this tab"), "{page}");
        assert!(!page.contains("c0de"), "{page}");

        let (result, http) = done.join().unwrap();
        assert_eq!(result.unwrap().reveal(), "r3fresh");
        assert_eq!(http.urls()[0].as_str(), TOKEN_URL);
        let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(
            http.form(0),
            [
                pair("grant_type", "authorization_code"),
                pair("code", "4/c0de"),
                pair("code_verifier", verifier.reveal()),
                pair("redirect_uri", &format!("http://{addr}")),
                pair("client_id", "id-1"),
                pair("client_secret", "s3cret"),
            ]
        );
        assert!(Std::connect(&addr).is_err(), "the port is still open");
    }

    #[test]
    fn strangers_do_not_end_the_wait() {
        let (addr, state, done) = waiting(login());
        for (target, status) in [
            ("/?state=wrong&code=evil".to_owned(), "400"),
            ("/?code=evil".to_owned(), "400"),
            ("/?error=access_denied".to_owned(), "400"),
            ("/?state=&code=evil".to_owned(), "400"),
            (format!("/?state={state}"), "400"),
            (format!("/?state={state}&code="), "400"),
            ("/favicon.ico".to_owned(), "404"),
            (format!("/other?state={state}&code=evil"), "404"),
        ] {
            let page = visit(&addr, &target);
            assert!(page.starts_with(&format!("HTTP/1.1 {status} ")), "{page}");
        }
        visit(&addr, &format!("/?state={state}&code=good"));
        let (result, http) = done.join().unwrap();
        assert!(result.is_ok());
        assert_eq!(http.form(0)[1].1, "good");
    }

    #[test]
    fn saying_no_ends_it() {
        for (error, expected) in [
            ("access_denied", LoginError::Refused),
            (
                "invalid_scope",
                ProviderError::Other("invalid_scope".into()).into(),
            ),
            (
                "%3Cb%3E+x",
                ProviderError::Other("unknown error".into()).into(),
            ),
        ] {
            let (addr, state, done) = waiting(login());
            visit(&addr, &format!("/?error={error}&state={state}"));
            let (result, http) = done.join().unwrap();
            assert_eq!(result.unwrap_err(), expected);
            assert!(http.urls().is_empty());
        }
    }

    #[test]
    fn a_silent_client_is_dropped_and_blocks_nobody() {
        let mut login = login();
        assert_eq!(login.client_timeout, Duration::from_secs(5));
        login.client_timeout = Duration::from_secs(1);
        let (addr, state, done) = waiting(login);
        let mut silent = connect(&addr);
        let start = Instant::now();
        assert!(visit(&addr, "/favicon.ico").contains(" 404 "));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(silent.read(&mut [0; 1]).unwrap(), 0);
        visit(&addr, &format!("/?state={state}&code=good"));
        assert!(done.join().unwrap().0.is_ok());
    }

    #[test]
    fn an_endless_request_is_dropped() {
        let mut login = login();
        login.client_timeout = Duration::from_secs(60);
        let (addr, state, done) = waiting(login);
        let mut endless = connect(&addr);
        endless.write_all(&[b'a'; 8 * 1024 + 1]).unwrap();
        match endless.read(&mut [0; 1]) {
            Ok(n) => assert_eq!(n, 0),
            // It was closed with data unread.
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        }
        visit(&addr, &format!("/?state={state}&code=good"));
        assert!(done.join().unwrap().0.is_ok());
    }

    #[test]
    fn no_answer_closes_the_port() {
        let mut login = login();
        let addr = login.redirect.strip_prefix("http://").unwrap().to_owned();
        login.timeout = Duration::from_millis(50);
        let _idle = Std::connect(&addr).unwrap();
        let result = login.finish(&Fake::default(), never());
        assert_eq!(result.unwrap_err(), LoginError::TimedOut);
        assert!(Std::connect(&addr).is_err());
        assert_eq!(
            Login::start(client()).unwrap().timeout,
            Duration::from_secs(300)
        );
    }

    #[test]
    fn cancelling_closes_the_port() {
        let login = login();
        let addr = login.redirect.strip_prefix("http://").unwrap().to_owned();
        let (tx, rx) = smol::channel::bounded::<()>(1);
        let done = thread::spawn(move || {
            login.finish(&Fake::default(), async move {
                let _ = rx.recv().await;
            })
        });
        assert!(visit(&addr, "/").contains(" 400 "));
        tx.send_blocking(()).unwrap();
        assert_eq!(done.join().unwrap().unwrap_err(), LoginError::Cancelled);
        assert!(Std::connect(&addr).is_err());
    }

    fn exchanged(answer: Result<crate::http::Response, HttpError>) -> LoginError {
        let secret = |s: &str| Secret::new(s.into());
        let http = Fake::new([answer]);
        exchange(&client(), &http, &secret("c0de"), &secret("v"), "http://x").unwrap_err()
    }

    #[test]
    fn a_bad_exchange_is_an_error() {
        let other = |code: &str| LoginError::Provider(ProviderError::Other(code.into()));
        let no_refresh = r#"{"access_token":"acc3ss","expires_in":3599}"#;
        assert_eq!(
            exchanged(reply(200, no_refresh)),
            LoginError::NoRefreshToken
        );
        assert_eq!(
            exchanged(reply(400, r#"{"error":"invalid_grant"}"#)),
            other("invalid_grant")
        );
        assert_eq!(
            exchanged(reply(401, r#"{"error":"invalid_client"}"#)),
            other("invalid_client")
        );
        assert_eq!(
            exchanged(Err(HttpError::Offline)),
            LoginError::Provider(ProviderError::Offline)
        );
    }

    #[test]
    fn a_client_without_secret_sends_none() {
        let http = Fake::new([reply(200, TOKENS)]);
        let client = Client {
            secret: None,
            ..client()
        };
        ask(&client, &http, &[]).unwrap();
        assert_eq!(http.form(0), [("client_id".to_owned(), "id-1".to_owned())]);
    }

    #[test]
    fn an_access_token_is_reused_until_a_minute_before_it_expires() {
        let answer = |n: u8| {
            reply(
                200,
                &format!(r#"{{"access_token":"a{n}","expires_in":3600}}"#),
            )
        };
        let http = Fake::new([answer(1), answer(2), answer(3), answer(4)]);
        let tokens = AccessTokens::default();
        let now: DateTime<Utc> = "2026-01-05T12:00:00Z".parse().unwrap();
        let get = |refresh: &str, after: i64| {
            let refresh = Secret::new(refresh.into());
            let now = now + TimeDelta::seconds(after);
            let token = tokens.get(&client(), &http, &refresh, now).unwrap();
            token.reveal().to_owned()
        };
        assert_eq!(get("r1", 0), "a1");
        assert_eq!(get("r1", 3539), "a1");
        assert_eq!(get("r2", 3539), "a2", "another account has its own");
        assert_eq!(get("r1", 3540), "a3");
        tokens.forget(&Secret::new("r1".into()));
        assert_eq!(get("r1", 3541), "a4");
        assert_eq!(http.form(0)[1].1, "r1");
    }
}
