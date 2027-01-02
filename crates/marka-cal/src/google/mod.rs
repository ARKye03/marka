mod api;
mod oauth;

pub use oauth::Login;

use crate::http::{Http, Request, Response};
use crate::model::{Calendar, Event};
use crate::provider::{
    Cancel, Client, LoginError, Provider, ProviderError, Secret, Service, SignIn, Tab,
};
use chrono::{DateTime, Utc};
use oauth::AccessTokens;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
/// Far more than any real calendar needs; a page that points at itself would never end.
const MAX_PAGES: usize = 200;
const MIN_WAIT: Duration = Duration::from_secs(60);
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Google as a kind of account.
pub struct GoogleAccounts(pub Arc<dyn Http>);

impl Service for GoogleAccounts {
    fn id(&self) -> &'static str {
        "google"
    }

    fn connect(&self, client: Client) -> Arc<dyn Provider> {
        Arc::new(Google::new(client, self.0.clone()))
    }

    fn sign_in(&self, client: Client) -> io::Result<Box<dyn SignIn>> {
        Ok(Box::new(Waiting {
            login: Login::start(client)?,
            http: self.0.clone(),
        }))
    }
}

struct Waiting {
    login: Login,
    http: Arc<dyn Http>,
}

impl SignIn for Waiting {
    fn url(&self) -> &str {
        self.login.url()
    }

    fn finish(self: Box<Self>, cancel: Cancel) -> (Result<Secret, LoginError>, Tab) {
        self.login.finish(&*self.http, cancel)
    }
}

pub struct Google {
    client: Client,
    http: Arc<dyn Http>,
    tokens: AccessTokens,
}

impl Google {
    pub fn new(client: Client, http: Arc<dyn Http>) -> Self {
        Self {
            client,
            http,
            tokens: AccessTokens::default(),
        }
    }

    fn get(&self, refresh: &Secret, url: &Url) -> Result<Response, ProviderError> {
        let send = || -> Result<Response, ProviderError> {
            let token = self
                .tokens
                .get(&self.client, &*self.http, refresh, Utc::now())?;
            Ok(self.http.send(Request {
                url: url.to_string(),
                bearer: Some(token),
                form: None,
            })?)
        };
        let mut reply = send()?;
        if reply.status == 401 {
            // Revoked, or the clock is wrong: only a new token tells which.
            self.tokens.forget(refresh);
            reply = send()?;
        }
        accept(reply)
    }

    /// Calls `page` with every page; it returns the token of the next one.
    fn pages<T: DeserializeOwned>(
        &self,
        refresh: &Secret,
        url: &Url,
        mut page: impl FnMut(T) -> Option<String>,
    ) -> Result<(), ProviderError> {
        let mut at = url.clone();
        for _ in 0..MAX_PAGES {
            let Some(next) = page(parse(&self.get(refresh, &at)?)?) else {
                return Ok(());
            };
            at = url.clone();
            at.query_pairs_mut().append_pair("pageToken", &next);
        }
        Err(ProviderError::Other("too many pages".into()))
    }
}

impl Provider for Google {
    fn calendars(&self, refresh: &Secret) -> Result<(String, Vec<Calendar>), ProviderError> {
        let mut list = api::CalendarList::default();
        self.pages(refresh, &api::calendars_url(), |page| list.add(page))?;
        let account = list
            .account
            .ok_or_else(|| ProviderError::Other("no primary calendar".into()))?;
        Ok((account, list.calendars))
    }

    fn events(
        &self,
        refresh: &Secret,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>, ProviderError> {
        let mut list = api::EventList::new(calendar);
        let url = api::events_url(calendar, from, to);
        self.pages(refresh, &url, |page| list.add(page))?;
        if list.malformed > 0 {
            log::warn!("skipped {} malformed Google events", list.malformed);
        }
        Ok(list.events)
    }

    fn revoke(&self, refresh: &Secret) -> Result<(), ProviderError> {
        self.tokens.forget(refresh);
        let request = Request {
            url: REVOKE_URL.into(),
            bearer: None,
            form: Some(oauth::form(&[("token", refresh.reveal())])),
        };
        match accept(self.http.send(request)?) {
            // Google's answer for a token that is revoked or expired.
            Err(ProviderError::Other(code)) if code == "invalid_token" => Ok(()),
            reply => reply.map(drop),
        }
    }
}

/// Turns Google's error replies into errors.
fn accept(reply: Response) -> Result<Response, ProviderError> {
    if (200..300).contains(&reply.status) {
        return Ok(reply);
    }
    let code = error_code(&reply.body);
    Err(match (reply.status, code.as_deref()) {
        (_, Some("invalid_grant")) => ProviderError::SignedOut,
        (429, _) | (403, Some("rateLimitExceeded" | "userRateLimitExceeded" | "quotaExceeded")) => {
            let wait = reply.retry_after.unwrap_or(MIN_WAIT);
            ProviderError::Limited(wait.clamp(MIN_WAIT, MAX_WAIT))
        }
        (_, Some(code)) => ProviderError::Other(code.into()),
        (status, None) => ProviderError::Other(format!("HTTP {status}")),
    })
}

/// The token server sends `{"error": "code"}`, the calendar
/// `{"error": {"errors": [{"reason": "code"}]}}`.
fn error_code(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let error = &body["error"];
    let code = error
        .as_str()
        .or_else(|| error["errors"][0]["reason"].as_str())
        .or_else(|| error["status"].as_str())?;
    safe_code(code).map(String::from)
}

/// `None` if it isn't a plain identifier, so free text never reaches a log.
fn safe_code(code: &str) -> Option<&str> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    ((1..=64).contains(&code.len()) && code.chars().all(plain)).then_some(code)
}

/// The parser's own error can quote the reply, so it isn't passed on.
fn parse<T: DeserializeOwned>(reply: &Response) -> Result<T, ProviderError> {
    serde_json::from_slice(&reply.body).map_err(|_| ProviderError::Other("unexpected reply".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpError;
    use crate::http::fake::{Fake, reply};
    use crate::model::When;

    const ACCESS: &str = r#"{"access_token":"acc3ss","expires_in":3599}"#;
    const CALENDARS: &str = include_str!("../../testdata/calendar_list.json");
    const EVENTS: &str = include_str!("../../testdata/events.json");

    type Reply = Result<Response, HttpError>;

    /// Gives out an access token, then `replies`.
    fn google(replies: impl IntoIterator<Item = Reply>) -> (Google, Arc<Fake>) {
        with([reply(200, ACCESS)].into_iter().chain(replies))
    }

    fn with(replies: impl IntoIterator<Item = Reply>) -> (Google, Arc<Fake>) {
        let http = Arc::new(Fake::new(replies));
        let client = Client {
            id: "id-1".into(),
            secret: Some(Secret::new("s3cret".into())),
        };
        (Google::new(client, http.clone()), http)
    }

    fn refresh() -> Secret {
        Secret::new("r3fresh".into())
    }

    fn events(google: &Google) -> Result<Vec<Event>, ProviderError> {
        let at = |s: &str| s.parse().unwrap();
        google.events(
            &refresh(),
            "team#1@group.calendar.example.com",
            at("2026-01-01T00:00:00Z"),
            at("2026-02-01T00:00:00Z"),
        )
    }

    fn params(url: &Url) -> Vec<(String, String)> {
        url.query_pairs().into_owned().collect()
    }

    #[track_caller]
    fn has(url: &Url, name: &str, value: &str) {
        let found = params(url).into_iter().find(|(k, _)| k == name);
        assert_eq!(found.map(|(_, v)| v).as_deref(), Some(value), "{name}");
    }

    #[test]
    fn calendars_come_from_every_page_with_the_primary_as_account() {
        let second = r##"{"items":[{"id":"ana@example.com","summary":"Ana","backgroundColor":"#123456","primary":true}]}"##;
        let (google, http) = google([reply(200, CALENDARS), reply(200, second)]);
        let (account, calendars) = google.calendars(&refresh()).unwrap();
        assert_eq!(account, "ana@example.com");
        let calendar = |id: &str, name: &str, color: &str, shown| Calendar {
            id: id.into(),
            name: name.into(),
            color: color.into(),
            shown,
        };
        assert_eq!(
            calendars,
            [
                calendar(
                    "team#1@group.calendar.example.com",
                    "My team",
                    "#16a765",
                    true
                ),
                calendar("holidays@example.com", "Holidays", "#9fe1e7", false),
                calendar("ana@example.com", "Ana", "#123456", true),
            ]
        );
        let urls = http.urls();
        assert_eq!(urls.len(), 3, "one access token, two pages");
        assert_eq!(urls[1].path(), "/calendar/v3/users/me/calendarList");
        has(&urls[1], "maxResults", "250");
        has(&urls[2], "pageToken", "page 2");
        let asked = http.asked.lock().unwrap();
        assert!(
            asked[1..]
                .iter()
                .all(|r| r.bearer.as_ref().unwrap().reveal() == "acc3ss")
        );
    }

    #[test]
    fn an_account_needs_a_primary_calendar() {
        let (google, _) = google([reply(200, "{}")]);
        assert_eq!(
            google.calendars(&refresh()).unwrap_err(),
            ProviderError::Other("no primary calendar".into())
        );
    }

    #[test]
    fn asks_for_the_window_and_only_the_needed_fields() {
        let (google, http) = google([reply(200, "{}")]);
        assert_eq!(events(&google).unwrap(), []);
        let url = &http.urls()[1];
        assert_eq!(url.host_str(), Some("www.googleapis.com"));
        assert_eq!(
            url.path(),
            "/calendar/v3/calendars/team%231@group.calendar.example.com/events"
        );
        has(url, "singleEvents", "true");
        has(url, "timeMin", "2026-01-01T00:00:00Z");
        has(url, "timeMax", "2026-02-01T00:00:00Z");
        let fields = params(url).into_iter().find(|(k, _)| k == "fields");
        let fields = fields.unwrap().1;
        for field in ["nextPageToken", "iCalUID", "defaultReminders"] {
            assert!(fields.contains(field), "{field}");
        }
        assert!(!fields.contains("email") && !fields.contains("displayName"));
    }

    #[test]
    fn events_are_read_from_every_page() {
        let second = EVENTS.replace("\"last", "\"second");
        let first = EVENTS.replacen('{', r#"{"nextPageToken":"p2","#, 1);
        let (google, http) = google([reply(200, &first), reply(200, &second)]);
        let ids: Vec<_> = events(&google).unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            ["timed", "all-day", "last", "timed", "all-day", "second"]
        );
        has(&http.urls()[2], "pageToken", "p2");
        has(&http.urls()[2], "singleEvents", "true");
    }

    #[test]
    fn a_timed_event() {
        let (google, _) = google([reply(200, EVENTS)]);
        assert_eq!(
            events(&google).unwrap()[0],
            Event {
                account: String::new(),
                calendar: "team#1@group.calendar.example.com".into(),
                id: "timed".into(),
                uid: "timed@example.com".into(),
                title: "Planning".into(),
                when: When::Timed {
                    start: "2026-01-05T12:00:00Z".parse().unwrap(),
                    end: "2026-01-05T13:30:00Z".parse().unwrap(),
                },
                location: "Room 1".into(),
                join_url: Some("https://video.example.com/1".into()),
                page_url: Some("https://www.google.com/calendar/event?eid=timed".into()),
                reminders: vec![10, 30],
            }
        );
    }

    #[test]
    fn an_all_day_event_without_title() {
        let (google, _) = google([reply(200, EVENTS)]);
        let event = &events(&google).unwrap()[1];
        assert_eq!(event.title, "");
        assert_eq!(
            event.when,
            When::AllDay {
                first: "2026-01-05".parse().unwrap(),
                end: "2026-01-07".parse().unwrap(),
            }
        );
        assert_eq!(event.reminders, [900]);
        assert_eq!((&event.join_url, &event.page_url), (&None, &None));
    }

    #[test]
    fn a_page_that_never_ends_is_an_error() {
        let page = || reply(200, r#"{"nextPageToken":"again"}"#);
        let (google, _) = google(std::iter::repeat_with(page).take(MAX_PAGES));
        assert_eq!(
            events(&google).unwrap_err(),
            ProviderError::Other("too many pages".into())
        );
    }

    #[test]
    fn a_revoked_sign_in_is_signed_out() {
        let revoked = || {
            reply(
                400,
                r#"{"error":"invalid_grant","error_description":"Bad"}"#,
            )
        };
        let (google, _) = with([revoked()]);
        assert_eq!(events(&google).unwrap_err(), ProviderError::SignedOut);

        let (google, http) = self::google([reply(401, "{}"), revoked()]);
        assert_eq!(events(&google).unwrap_err(), ProviderError::SignedOut);
        assert_eq!(http.urls().len(), 3);
    }

    #[test]
    fn a_sign_in_of_another_client_is_signed_out() {
        let (google, _) = with([reply(401, r#"{"error":"unauthorized_client"}"#)]);
        assert_eq!(events(&google).unwrap_err(), ProviderError::SignedOut);
    }

    #[test]
    fn a_rejected_access_token_is_renewed_once() {
        let newer = ACCESS.replace("acc3ss", "newer");
        let (google, http) = google([reply(401, "{}"), reply(200, &newer), reply(200, "{}")]);
        assert_eq!(events(&google).unwrap(), []);
        let asked = http.asked.lock().unwrap();
        assert_eq!(asked[3].bearer.as_ref().unwrap().reveal(), "newer");
        drop(asked);

        let rejected = || reply(401, r#"{"error":{"errors":[{"reason":"authError"}]}}"#);
        let (google, _) = self::google([rejected(), reply(200, ACCESS), rejected()]);
        assert_eq!(
            events(&google).unwrap_err(),
            ProviderError::Other("authError".into())
        );
    }

    #[test]
    fn failures_are_told_apart() {
        let secs = Duration::from_secs;
        let reason =
            |r: &str| format!(r#"{{"error":{{"code":403,"errors":[{{"reason":"{r}"}}]}}}}"#);
        let other = |code: &str| ProviderError::Other(code.into());
        let after = |wait| {
            reply(429, "").map(|r| Response {
                retry_after: Some(wait),
                ..r
            })
        };
        for (answer, expected) in [
            (Err(HttpError::Offline), ProviderError::Offline),
            (Err(HttpError::Failed("no")), other("no")),
            (reply(429, ""), ProviderError::Limited(secs(60))),
            (after(secs(120)), ProviderError::Limited(secs(120))),
            (after(secs(0)), ProviderError::Limited(secs(60))),
            (after(secs(u64::MAX)), ProviderError::Limited(MAX_WAIT)),
            (
                reply(403, &reason("rateLimitExceeded")),
                ProviderError::Limited(secs(60)),
            ),
            (
                reply(403, &reason("userRateLimitExceeded")),
                ProviderError::Limited(secs(60)),
            ),
            (reply(403, &reason("forbidden")), other("forbidden")),
            (reply(403, &reason("<b>for ana</b>")), other("HTTP 403")),
            (reply(500, "ana@example.com"), other("HTTP 500")),
            (reply(302, ""), other("HTTP 302")),
            (reply(200, "ana@example.com"), other("unexpected reply")),
        ] {
            let (google, _) = google([answer]);
            assert_eq!(events(&google).unwrap_err(), expected);
        }
        let (google, _) = with([Err(HttpError::Offline)]);
        assert_eq!(events(&google).unwrap_err(), ProviderError::Offline);
    }

    #[test]
    fn revoke_tells_google() {
        let gone = reply(400, r#"{"error":"invalid_token"}"#);
        let offline = Err(HttpError::Offline);
        for (answer, result) in [
            (reply(200, ""), Ok(())),
            (gone, Ok(())),
            (offline, Err(ProviderError::Offline)),
            (reply(503, ""), Err(ProviderError::Other("HTTP 503".into()))),
        ] {
            let (google, http) = with([answer]);
            assert_eq!(google.revoke(&refresh()), result);
            assert_eq!(http.urls()[0].as_str(), REVOKE_URL);
            assert_eq!(http.form(0), [("token".to_owned(), "r3fresh".to_owned())]);
        }
    }

    #[test]
    fn secrets_are_never_printed() {
        const SECRET: &str = "hush";
        let secret = || Secret::new(SECRET.into());
        let client = Client {
            id: "id-1".into(),
            secret: Some(secret()),
        };
        let request = Request {
            url: format!("https://example.com/{SECRET}?q={SECRET}"),
            bearer: Some(secret()),
            form: Some(secret()),
        };
        let response = reply(200, SECRET).unwrap();
        assert_eq!(format!("{:?}", secret()), "***");
        let mut printed = vec![
            format!("{client:?} {client:#?}"),
            format!("{request:?} {response:?}"),
        ];

        // Every failure, with the secret in every reply that can hold it.
        let bodies = [
            SECRET.to_owned(),
            format!(r#"{{"access_token":{{"a":"{SECRET}"}}}}"#),
            format!(r#"{{"error":"{SECRET} {SECRET}"}}"#),
            format!(r#"{{"error":"invalid_grant","error_description":"{SECRET}"}}"#),
            format!(r#"{{"error":"access_denied","error_uri":"{SECRET}"}}"#),
        ];
        for status in [200, 400, 403, 429, 500] {
            for body in &bodies {
                let http = Arc::new(Fake::new([reply(status, body)]));
                let google = Google::new(client.clone(), http);
                let error = google.calendars(&secret()).unwrap_err();
                printed.push(format!("{error} {error:?}"));
                let error = LoginError::from(error);
                printed.push(format!("{error} {error:?}"));
            }
        }
        for error in [
            LoginError::Cancelled,
            LoginError::TimedOut,
            LoginError::Refused,
            LoginError::NoRefreshToken,
        ] {
            printed.push(format!("{error} {error:?}"));
        }
        for text in printed {
            assert!(!text.contains(SECRET), "{text}");
        }
    }
}
