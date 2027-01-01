use crate::links::meeting_link;
use crate::model::{Calendar, Event, When};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

const BASE: &str = "https://www.googleapis.com/calendar/v3/";

pub fn calendars_url() -> Url {
    url(
        &["users", "me", "calendarList"],
        &[
            ("maxResults", "250"),
            (
                "fields",
                "nextPageToken,items(id,summary,summaryOverride,backgroundColor,selected,primary)",
            ),
        ],
    )
}

pub fn events_url(calendar: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Url {
    let time = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    url(
        &["calendars", calendar, "events"],
        &[
            ("singleEvents", "true"),
            ("timeMin", &time(from)),
            ("timeMax", &time(to)),
            // Google allows 2500, but long descriptions could then pass the body limit.
            ("maxResults", "250"),
            (
                "fields",
                "nextPageToken,defaultReminders(method,minutes),\
                 items(id,iCalUID,status,summary,location,description,htmlLink,hangoutLink,\
                 start(date,dateTime),end(date,dateTime),attendees(self,responseStatus),\
                 reminders,conferenceData(entryPoints(entryPointType,uri)))",
            ),
        ],
    )
}

fn url(path: &[&str], query: &[(&str, &str)]) -> Url {
    let mut url = Url::parse(BASE).expect("BASE is a URL");
    url.path_segments_mut()
        .expect("https URLs have a path")
        .pop_if_empty()
        .extend(path);
    url.query_pairs_mut().extend_pairs(query);
    url
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarPage {
    next_page_token: Option<String>,
    #[serde(default)]
    items: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarItem {
    id: String,
    summary: Option<String>,
    /// The user's own name for it.
    summary_override: Option<String>,
    background_color: Option<String>,
    #[serde(default)]
    selected: bool,
    #[serde(default)]
    primary: bool,
}

#[derive(Default)]
pub struct CalendarList {
    /// The id of the primary calendar, which is the account's address.
    pub account: Option<String>,
    pub calendars: Vec<Calendar>,
}

impl CalendarList {
    /// Returns the token of the next page.
    pub fn add(&mut self, page: CalendarPage) -> Option<String> {
        for item in page.items {
            let Ok(item) = serde_json::from_value::<CalendarItem>(item) else {
                log::warn!("skipped a malformed Google calendar");
                continue;
            };
            if item.primary {
                self.account = Some(item.id.clone());
            }
            self.calendars.push(Calendar {
                id: item.id,
                name: item.summary_override.or(item.summary).unwrap_or_default(),
                color: item.background_color.unwrap_or_default(),
                shown: item.selected || item.primary,
            });
        }
        page.next_page_token
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    next_page_token: Option<String>,
    default_reminders: Option<Vec<Reminder>>,
    #[serde(default)]
    items: Vec<Value>,
}

#[derive(Deserialize)]
struct Reminder {
    method: String,
    minutes: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventItem {
    id: String,
    #[serde(rename = "iCalUID")]
    uid: Option<String>,
    summary: Option<String>,
    #[serde(default)]
    location: String,
    #[serde(default)]
    description: String,
    html_link: Option<String>,
    hangout_link: Option<String>,
    start: Time,
    end: Time,
    #[serde(default)]
    attendees: Vec<Attendee>,
    #[serde(default)]
    reminders: Reminders,
    #[serde(default)]
    conference_data: Conference,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Time {
    date: Option<NaiveDate>,
    date_time: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attendee {
    #[serde(default, rename = "self")]
    me: bool,
    response_status: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Reminders {
    use_default: bool,
    overrides: Vec<Reminder>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Conference {
    entry_points: Vec<EntryPoint>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct EntryPoint {
    entry_point_type: String,
    uri: String,
}

pub struct EventList<'a> {
    calendar: &'a str,
    defaults: Vec<u32>,
    pub events: Vec<Event>,
    pub malformed: usize,
}

impl<'a> EventList<'a> {
    pub fn new(calendar: &'a str) -> Self {
        Self {
            calendar,
            defaults: Vec::new(),
            events: Vec::new(),
            malformed: 0,
        }
    }

    /// Returns the token of the next page.
    pub fn add(&mut self, page: EventPage) -> Option<String> {
        if let Some(defaults) = page.default_reminders {
            self.defaults = popups(&defaults);
        }
        for item in page.items {
            // Cancelled events can lack every other field.
            if item["status"] == "cancelled" {
                continue;
            }
            match serde_json::from_value::<EventItem>(item) {
                Ok(item) if item.declined() => {}
                Ok(item) => match self.event(item) {
                    Some(event) => self.events.push(event),
                    None => self.malformed += 1,
                },
                Err(_) => self.malformed += 1,
            }
        }
        page.next_page_token
    }

    fn event(&self, item: EventItem) -> Option<Event> {
        Some(Event {
            account: String::new(),
            calendar: self.calendar.to_owned(),
            when: when(&item.start, &item.end)?,
            join_url: item.join_url(),
            page_url: item
                .html_link
                .as_deref()
                .and_then(|link| meeting_link(&[link], &[])),
            uid: item.uid.unwrap_or_else(|| item.id.clone()),
            id: item.id,
            title: item.summary.unwrap_or_default(),
            location: item.location,
            reminders: if item.reminders.use_default {
                self.defaults.clone()
            } else {
                popups(&item.reminders.overrides)
            },
        })
    }
}

impl EventItem {
    fn declined(&self) -> bool {
        self.attendees
            .iter()
            .any(|a| a.me && a.response_status.as_deref() == Some("declined"))
    }

    fn join_url(&self) -> Option<String> {
        let videos = self
            .conference_data
            .entry_points
            .iter()
            .filter(|e| e.entry_point_type == "video")
            .map(|e| e.uri.as_str());
        let candidates: Vec<_> = videos.chain(self.hangout_link.as_deref()).collect();
        meeting_link(&candidates, &[&self.location, &self.description])
    }
}

fn when(start: &Time, end: &Time) -> Option<When> {
    match (start, end) {
        (
            Time {
                date_time: Some(start),
                ..
            },
            Time {
                date_time: Some(end),
                ..
            },
        ) if start <= end => Some(When::Timed {
            start: *start,
            end: *end,
        }),
        (
            Time {
                date: Some(first), ..
            },
            Time {
                date: Some(end), ..
            },
        ) if first <= end => Some(When::AllDay {
            first: *first,
            end: *end,
        }),
        _ => None,
    }
}

fn popups(reminders: &[Reminder]) -> Vec<u32> {
    let mut minutes: Vec<_> = reminders
        .iter()
        .filter(|r| r.method == "popup")
        .map(|r| r.minutes)
        .collect();
    minutes.sort_unstable();
    minutes.dedup();
    minutes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An hour-long event with `extra` fields on top, or `None` if it's left out.
    fn event(extra: Value) -> Option<Event> {
        let mut item = json!({
            "id": "1",
            "iCalUID": "1@example.com",
            "start": {"dateTime": "2026-01-05T12:00:00Z"},
            "end": {"dateTime": "2026-01-05T13:00:00Z"},
        });
        for (key, value) in extra.as_object().unwrap() {
            item[key] = value.clone();
        }
        let page = json!({
            "defaultReminders": [{"method": "popup", "minutes": 10}],
            "items": [item],
        });
        let mut list = EventList::new("work");
        list.add(serde_json::from_value(page).unwrap());
        list.events.pop()
    }

    fn join(extra: Value) -> Option<String> {
        event(extra).unwrap().join_url
    }

    #[test]
    fn the_best_link_wins() {
        let entry = |kind: &str, uri: &str| json!({"entryPointType": kind, "uri": uri});
        let conference = |entries: &[Value]| json!({ "entryPoints": entries });
        let (meet, zoom) = ("https://meet.google.com/a", "https://zoom.us/j/1");
        let phone = entry("phone", "https://tel.example.com/1");
        let all = json!({
            "conferenceData": conference(&[phone.clone(), entry("video", "https://v.example.com/")]),
            "hangoutLink": meet,
            "location": zoom,
        });
        assert_eq!(join(all).as_deref(), Some("https://v.example.com/"));

        let phone_only = json!({
            "conferenceData": conference(&[phone]),
            "hangoutLink": meet,
            "location": zoom,
        });
        assert_eq!(join(phone_only).as_deref(), Some(meet));

        let unsafe_video = json!({
            "conferenceData": conference(&[entry("video", "javascript:alert(1)")]),
            "description": format!("<a href=\"{zoom}\">Join</a>"),
        });
        assert_eq!(join(unsafe_video).as_deref(), Some(zoom));

        let texts = json!({"location": zoom, "description": "https://zoom.us/j/2"});
        assert_eq!(join(texts).as_deref(), Some(zoom));
        assert_eq!(join(json!({"location": "https://example.com/"})), None);
    }

    #[test]
    fn only_https_pages_are_kept() {
        let page = |link: &str| event(json!({ "htmlLink": link })).unwrap().page_url;
        assert_eq!(
            page("https://www.google.com/a").as_deref(),
            Some("https://www.google.com/a")
        );
        assert_eq!(page("http://www.google.com/a"), None);
        assert_eq!(page("file:///etc/passwd"), None);
    }

    #[test]
    fn reminders_default_only_when_asked() {
        let reminders = |r: Value| event(json!({ "reminders": r })).unwrap().reminders;
        let popup = |m: u32| json!({"method": "popup", "minutes": m});
        assert_eq!(reminders(json!({"useDefault": true})), [10]);
        assert_eq!(reminders(json!({"useDefault": false})), [0; 0]);
        assert_eq!(
            reminders(json!({"useDefault": false, "overrides": [popup(20), popup(0), popup(20)]})),
            [0, 20]
        );
        assert_eq!(event(json!({})).unwrap().reminders, [0; 0]);
    }

    #[test]
    fn only_my_own_no_hides_an_event() {
        let with = |attendees: Value| event(json!({ "attendees": attendees }));
        let no = "declined";
        assert!(with(json!([{"self": true, "responseStatus": no}])).is_none());
        assert!(with(json!([{"responseStatus": no}])).is_some());
        assert!(with(json!([{"self": true, "responseStatus": "tentative"}])).is_some());
    }

    #[test]
    fn cancelled_events_are_hidden() {
        assert!(event(json!({"status": "cancelled"})).is_none());
        assert!(event(json!({"status": "tentative"})).is_some());
    }

    #[test]
    fn malformed_times_are_skipped() {
        let (date, time) = (
            json!({"date": "2026-01-05"}),
            json!({"dateTime": "2026-01-05T09:00:00Z"}),
        );
        for (start, end) in [
            (json!({}), json!({})),
            (date.clone(), time.clone()),
            (time.clone(), date.clone()),
            (json!({"date": "2026-02-30"}), json!({"date": "2026-03-01"})),
            (json!({"date": "2026-01-06"}), date),
            (json!({"dateTime": "2026-01-05T09:00:01Z"}), time),
        ] {
            let bad = json!({"start": start, "end": end});
            assert_eq!(event(bad.clone()), None, "{bad}");
        }
    }

    #[test]
    fn a_missing_uid_falls_back_to_the_id() {
        assert_eq!(event(json!({"iCalUID": null})).unwrap().uid, "1");
    }
}
