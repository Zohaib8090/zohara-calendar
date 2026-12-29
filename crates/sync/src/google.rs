//! Reads Google calendars. After the first time only what has changed is
//! fetched, so what is known is kept in between.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zohara_calendar_client::RemoteCalendar;

use crate::provider::{Found, Provider, pages};
use crate::text::{File, without_tags};
use crate::web::{Result, address, escape};

/// What the last answer said, and where to go on from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Known {
    token: String,
    items: BTreeMap<String, Value>,
    #[serde(default)]
    reminders: Vec<i64>,
}

fn next(first: &str, page: &Value) -> Option<String> {
    page["nextPageToken"].as_str().map(|token| format!("{first}&pageToken={}", escape(token)))
}

/// The usual reminders of each calendar come along with the list.
pub type Usual = BTreeMap<String, Vec<i64>>;

fn popups(list: &Value) -> Vec<i64> {
    let all = list.as_array().into_iter().flatten();
    all.filter(|one| one["method"] == "popup").filter_map(|one| one["minutes"].as_i64()).collect()
}

pub fn list(token: &str) -> Result<(Found, Usual)> {
    let first = address(&format!("{}/users/me/calendarList", Provider::Google.data()), &[("maxResults", "250")]);
    let (mut found, mut usual) = (Found::default(), Usual::new());
    pages(first, token, &[], next, |page| {
        for one in page["items"].as_array().into_iter().flatten() {
            let Some(id) = one["id"].as_str() else { continue };
            if one["primary"] == true {
                found.owner = id.to_owned();
            }
            if one["deleted"] == true || one["hidden"] == true {
                continue;
            }
            // The calendar shows holidays by itself, so Google's would be there twice.
            let twice = id.ends_with("#holiday@group.v.calendar.google.com");
            usual.insert(id.to_owned(), popups(&one["defaultReminders"]));
            // Google calls the first one by the address, which says nothing new.
            let name = one["summaryOverride"].as_str().or(one["summary"].as_str()).unwrap_or("");
            found.calendars.push(RemoteCalendar {
                remote: id.to_owned(),
                name: if one["primary"] == true && name == id { "Main calendar" } else { name }.to_owned(),
                color: one["backgroundColor"].as_str().unwrap_or("").to_owned(),
                hidden: twice || one["selected"] != true,
            });
        }
    })?;
    Ok((found, usual))
}

pub fn calendars(token: &str) -> Result<Found> {
    list(token).map(|(found, _)| found)
}

/// Fetches what is new since `known`. The answer is `Gone` when Google has
/// forgotten; then everything has to be fetched again. Says whether anything
/// was new.
pub fn fetch(token: &str, calendar: &str, known: &mut Known) -> Result<bool> {
    let base = format!("{}/calendars/{}/events", Provider::Google.data(), escape(calendar));
    let mut query = vec![("maxResults", "2500")];
    if !known.token.is_empty() {
        query.push(("syncToken", &known.token));
    }
    let mut news = Vec::new();
    let last = pages(address(&base, &query), token, &[], next, |page| {
        for item in page["items"].as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str() else { continue };
            // A single day that was cancelled still says that it is not there.
            let gone = item["status"] == "cancelled" && item["recurringEventId"].is_null();
            news.push((id.to_owned(), (!gone).then(|| needed(item))));
        }
    })?;
    // Only now, so that a list that broke off halfway changes nothing.
    let is_new = known.token.is_empty() || !news.is_empty();
    for (id, item) in news {
        match item {
            Some(item) => drop(known.items.insert(id, item)),
            None => drop(known.items.remove(&id)),
        }
    }
    known.token = last["nextSyncToken"].as_str().unwrap_or("").to_owned();
    Ok(is_new)
}

/// Who else is invited and the like is of no use here, so it is not kept.
fn needed(item: &Value) -> Value {
    const FIELDS: [&str; 17] = [
        "status",
        "summary",
        "description",
        "location",
        "colorId",
        "start",
        "end",
        "recurrence",
        "recurringEventId",
        "originalStartTime",
        "transparency",
        "visibility",
        "reminders",
        "hangoutLink",
        "htmlLink",
        "eventType",
        "sequence",
    ];
    let mut kept = serde_json::Map::new();
    for field in FIELDS {
        if !item[field].is_null() {
            kept.insert(field.into(), item[field].clone());
        }
    }
    let attendees = item["attendees"].as_array().into_iter().flatten();
    if attendees.filter(|one| one["self"] == true).any(|one| one["responseStatus"] == "declined") {
        kept.insert("declined".into(), json!(true));
    }
    let meeting = item["conferenceData"]["entryPoints"].as_array().into_iter().flatten();
    if let Some(link) = meeting.filter(|one| one["entryPointType"] == "video").find_map(|one| one["uri"].as_str()) {
        kept.insert("hangoutLink".into(), json!(link));
    }
    Value::Object(kept)
}

/// `DTSTART;TZID=Asia/Karachi:20270105T160000`
fn moment(name: &str, at: &Value) -> Option<String> {
    if let Some(date) = at["date"].as_str() {
        let date: jiff::civil::Date = date.parse().ok()?;
        return Some(format!("{name};VALUE=DATE:{}", date.strftime("%Y%m%d")));
    }
    let instant: jiff::Timestamp = at["dateTime"].as_str()?.parse().ok()?;
    Some(crate::microsoft::zoned(name, instant, at["timeZone"].as_str().unwrap_or("UTC")))
}

/// Google's own colours for single events.
fn color(id: &str) -> Option<&'static str> {
    Some(match id {
        "1" => "#7986cb",
        "2" => "#33b679",
        "3" => "#8e24aa",
        "4" => "#e67c73",
        "5" => "#f6bf26",
        "6" => "#f4511e",
        "7" => "#039be5",
        "8" => "#616161",
        "9" => "#3f51b5",
        "10" => "#0b8043",
        "11" => "#d50000",
        _ => return None,
    })
}

fn is_left_out(item: &Value) -> bool {
    // Where somebody works today is not an event.
    item["status"] == "cancelled" || item["declined"] == true || item["eventType"] == "workingLocation"
}

pub fn file(known: &Known, usual: &[i64]) -> Vec<u8> {
    let mut file = File::new();
    let mut parts: BTreeMap<&str, Vec<(&String, &Value)>> = BTreeMap::new();
    for (id, item) in &known.items {
        if let Some(series) = item["recurringEventId"].as_str() {
            parts.entry(series).or_default().push((id, item));
        }
    }
    let shown = |id: &str| known.items.get(id).is_some_and(|item| !is_left_out(item));
    for (id, item) in &known.items {
        let of = item["recurringEventId"].as_str();
        if of.is_some_and(shown) || is_left_out(item) {
            continue;
        }
        // Somebody invited to one day of a series has that day and no series.
        let days = if of.is_none() { parts.remove(id.as_str()).unwrap_or_default() } else { Vec::new() };
        let gone: Vec<String> = days
            .iter()
            .filter(|(_, day)| is_left_out(day))
            .filter_map(|(_, day)| moment("EXDATE", &day["originalStartTime"]))
            .collect();
        event(&mut file, id, item, usual, None, &gone);
        for (_, day) in days.iter().filter(|(_, day)| !is_left_out(day)) {
            let Some(original) = moment("RECURRENCE-ID", &day["originalStartTime"]) else { continue };
            event(&mut file, id, day, usual, Some(&original), &[]);
        }
    }
    file.done()
}

fn event(file: &mut File, uid: &str, item: &Value, usual: &[i64], original: Option<&str>, gone: &[String]) {
    let text = |name: &str| item[name].as_str().unwrap_or("");
    let (Some(start), Some(end)) = (moment("DTSTART", &item["start"]), moment("DTEND", &item["end"])) else { return };
    file.raw("BEGIN:VEVENT");
    file.raw(&format!("UID:{}@google.com", uid));
    file.raw(&start);
    file.raw(&end);
    if let Some(original) = original {
        file.raw(original);
    } else {
        for line in item["recurrence"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if ["RRULE", "EXDATE", "RDATE"].iter().any(|name| line.starts_with(name)) {
                file.raw(line);
            }
        }
        gone.iter().for_each(|line| file.raw(line));
    }
    // It says only that the time is taken.
    let title = if item["summary"].is_null() && item["visibility"] == "private" { "Busy" } else { text("summary") };
    file.words("SUMMARY", title);
    file.words("DESCRIPTION", &without_tags(text("description")));
    file.words("LOCATION", text("location"));
    file.link(item["hangoutLink"].as_str().unwrap_or(text("htmlLink")));
    if let Some(name) = color(text("colorId")) {
        file.raw(&format!("COLOR:{name}"));
    }
    if item["status"] == "tentative" {
        file.raw("STATUS:TENTATIVE");
    }
    if item["transparency"] == "transparent" {
        file.raw("TRANSP:TRANSPARENT");
    }
    if matches!(text("visibility"), "private" | "confidential") {
        file.raw("CLASS:PRIVATE");
    }
    let own = popups(&item["reminders"]["overrides"]);
    let all_day = !item["start"]["date"].is_null();
    // A calendar's usual reminders are for events with a time.
    let reminders = if item["reminders"]["useDefault"] == true && !all_day { usual } else { &own };
    reminders.iter().for_each(|minutes| file.reminder(*minutes));
    file.raw("END:VEVENT");
}

#[cfg(test)]
mod tests {
    use super::*;
    use zohara_calendar_core::jiff::tz::TimeZone;
    use zohara_calendar_core::rule::Budget;
    use zohara_calendar_core::{CalendarFile, Limits, When, Window};

    fn read(items: Value, usual: &[i64]) -> CalendarFile {
        let mut known = Known::default();
        for item in items.as_array().unwrap() {
            known.items.insert(item["id"].as_str().unwrap().into(), needed(item));
        }
        CalendarFile::read(&file(&known, usual), &Limits::default()).unwrap()
    }

    fn at(date: &str, zone: &str) -> Value {
        json!({ "dateTime": date, "timeZone": zone })
    }

    #[test]
    fn a_series_with_a_day_moved_and_days_gone() {
        let day = |id: &str, date: &str, more: Value| {
            let mut item = json!({
                "id": id, "recurringEventId": "s", "status": "confirmed", "summary": "Class (moved)",
                "originalStartTime": at(&format!("{date}T09:00:00-05:00"), "America/New_York"),
                "start": at(&format!("{date}T11:00:00-05:00"), "America/New_York"),
                "end": at(&format!("{date}T12:00:00-05:00"), "America/New_York"),
            });
            item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            item
        };
        let found = read(
            json!([
                { "id": "s", "status": "confirmed", "summary": "Class", "recurrence": ["RRULE:FREQ=DAILY;COUNT=6", "EXDATE;TZID=America/New_York:20270108T090000"],
                  "start": at("2027-01-04T09:00:00-05:00", "America/New_York"), "end": at("2027-01-04T10:00:00-05:00", "America/New_York"),
                  "reminders": { "useDefault": true } },
                day("s_1", "2027-01-05", json!({})),
                { "id": "s_2", "recurringEventId": "s", "status": "cancelled", "originalStartTime": at("2027-01-06T09:00:00-05:00", "America/New_York") },
                day("s_3", "2027-01-07", json!({ "attendees": [{ "self": true, "responseStatus": "declined" }] })),
            ]),
            &[10],
        );
        assert_eq!(found.series.len(), 1);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        let days = |day: i8| jiff::civil::date(2027, 1, day);
        let window = Window::days(days(1), days(20), TimeZone::UTC).unwrap();
        let found = found.series[0].occurrences(&window, &mut Budget::new(100_000));
        let shown: Vec<String> =
            found.iter().map(|o| format!("{} {}", o.starts_at.strftime("%d %H"), o.event.title)).collect();
        assert_eq!(shown, ["04 14 Class", "05 16 Class (moved)", "09 14 Class"]);
        assert_eq!(found[0].event.reminders.len(), 1);
    }

    #[test]
    fn the_odd_ones() {
        let times = |mut item: Value| {
            let whole = json!({ "date": "2027-01-05" });
            item["start"] = whole.clone();
            item["end"] = json!({ "date": "2027-01-07" });
            item
        };
        let found = read(
            json!([
                times(json!({ "id": "a", "summary": "Trip, with; signs", "colorId": "11", "transparency": "transparent", "description": "One<br>two", "reminders": { "useDefault": true } })),
                times(json!({ "id": "b", "visibility": "private" })),
                times(json!({ "id": "c", "summary": "Office", "eventType": "workingLocation" })),
                times(json!({ "id": "d_1", "recurringEventId": "d", "summary": "Only this day", "originalStartTime": { "date": "2027-01-05" } })),
                times(json!({ "id": "e", "status": "cancelled" })),
                { "id": "f", "summary": "no times" },
            ]),
            &[10],
        );
        let titles: Vec<&str> = found.series.iter().map(|s| s.event().title.as_str()).collect();
        assert_eq!(titles, ["Trip, with; signs", "Busy", "Only this day"]);
        let trip = found.series[0].event();
        assert_eq!((trip.color.as_deref(), trip.description.as_str()), (Some("#d50000"), "One\ntwo"));
        assert!(trip.reminders.is_empty() && matches!(trip.start, When::Date(_)));
        assert!(found.series[1].event().private);
    }
}
