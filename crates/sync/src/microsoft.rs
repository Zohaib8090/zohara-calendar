//! Reads Outlook calendars. Microsoft is asked for every day that something
//! happens in a window of time, so that its repeat rules, which are not the
//! usual ones, need no guessing.

use std::collections::BTreeMap;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zohara_calendar_client::RemoteCalendar;
use zohara_calendar_core::Zone;

use crate::provider::{Found, Provider, pages};
use crate::text::File;
use crate::web::{Result, Trouble, address, escape};

/// How far back and ahead events are fetched.
const MONTHS_BACK: i32 = 12;
const MONTHS_AHEAD: i32 = 24;

const FIELDS: &str = "id,subject,body,location,start,end,isAllDay,isCancelled,type,seriesMasterId,originalStart,\
originalStartTimeZone,showAs,sensitivity,isReminderOn,reminderMinutesBeforeStart,responseStatus,onlineMeeting,\
onlineMeetingUrl,webLink,categories";

/// The sign-in goes along to an address, so it must not go anywhere else.
fn ours(address: Option<&str>) -> Option<String> {
    address.filter(|address| address.starts_with(&format!("{}/", Provider::Microsoft.data()))).map(str::to_owned)
}

fn next(_: &str, page: &Value) -> Option<String> {
    ours(page["@odata.nextLink"].as_str())
}

pub fn calendars(token: &str) -> Result<Found> {
    let fields = "id,name,color,hexColor,isDefaultCalendar,canEdit,owner";
    let first =
        address(&format!("{}/me/calendars", Provider::Microsoft.data()), &[("$top", "100"), ("$select", fields)]);
    let mut found = Found::default();
    pages(first, token, &[], next, |page| {
        for one in page["value"].as_array().into_iter().flatten() {
            let Some(id) = one["id"].as_str() else { continue };
            if one["isDefaultCalendar"] == true {
                let owner = &one["owner"];
                found.owner = owner["address"].as_str().or(owner["name"].as_str()).unwrap_or("").to_owned();
            }
            let name = one["name"].as_str().unwrap_or("");
            // The calendar shows holidays by itself.
            let twice = one["canEdit"] == false && name.to_lowercase().contains("holiday");
            let own = one["hexColor"].as_str().filter(|color| !color.is_empty());
            found.calendars.push(RemoteCalendar {
                remote: id.to_owned(),
                name: name.to_owned(),
                color: own.unwrap_or(color(one["color"].as_str().unwrap_or(""))).to_owned(),
                hidden: twice,
            });
        }
    })?;
    Ok(found)
}

fn color(name: &str) -> &'static str {
    match name {
        "lightGreen" => "#5fbf6a",
        "lightOrange" => "#f0806a",
        "lightGray" => "#8a8f98",
        "lightYellow" => "#e0a84b",
        "lightTeal" => "#3fb8af",
        "lightPink" => "#e57aa8",
        "lightBrown" => "#a87c5a",
        "lightRed" => "#e05a5a",
        _ => "#4c8dff",
    }
}

/// Beginning with a month, so that the window is not another one every day.
fn window(today: Date) -> Option<(Date, Date)> {
    let month = today.first_of_month();
    Some((month.checked_sub(MONTHS_BACK.months()).ok()?, month.checked_add((MONTHS_AHEAD + 1).months()).ok()?))
}

pub fn fetch(token: &str, calendar: &str, today: Date) -> Result<Vec<Value>> {
    let base = format!("{}/me/calendars/{}/calendarView", Provider::Microsoft.data(), escape(calendar));
    let (from, to) = window(today).unwrap_or((today, today));
    let (from, to) = (format!("{from}T00:00:00Z"), format!("{to}T00:00:00Z"));
    let query = [("startDateTime", &*from), ("endDateTime", &*to), ("$top", "250"), ("$select", FIELDS)];
    let prefer = ["outlook.timezone=\"UTC\"", "outlook.body-content-type=\"text\""];
    let mut all = Vec::new();
    pages(address(&base, &query), token, &prefer, next, |page| {
        all.extend(page["value"].as_array().into_iter().flatten().cloned());
    })?;
    Ok(all)
}

/// Where Microsoft tells what has changed in a calendar since it was last
/// asked there. A look at it is one small request while nothing has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    address: String,
    /// The first day of it.
    from: String,
}

impl Link {
    /// Whether it is about the time that events are fetched for now.
    pub fn fits(&self, today: Date) -> bool {
        window(today).is_some_and(|(from, _)| from.to_string() == self.from)
    }

    /// Reads up to where it goes on from. Says whether there was anything.
    fn follow(address: String, from: String, token: &str) -> Result<(Self, bool)> {
        let mut any = false;
        let last = pages(address, token, &["odata.maxpagesize=250"], next, |page| {
            any |= page["value"].as_array().is_some_and(|value| !value.is_empty());
        })?;
        let address = ours(last["@odata.deltaLink"].as_str());
        let address = address.ok_or_else(|| Trouble::Failed("Microsoft does not tell changes here".into()))?;
        Ok((Link { address, from }, any))
    }

    pub fn new(token: &str, calendar: &str, today: Date) -> Result<Self> {
        let base = format!("{}/me/calendars/{}/calendarView/delta", Provider::Microsoft.data(), escape(calendar));
        let (from, to) = window(today).unwrap_or((today, today));
        let (start, end) = (format!("{from}T00:00:00Z"), format!("{to}T00:00:00Z"));
        let first = address(&base, &[("startDateTime", &*start), ("endDateTime", &*end)]);
        Ok(Self::follow(first, from.to_string(), token)?.0)
    }

    /// Where to go on from the next time, and whether anything has changed.
    pub fn look(self, token: &str) -> Result<(Self, bool)> {
        // It may come from a file.
        let address = ours(Some(&self.address)).ok_or(Trouble::Gone)?;
        Self::follow(address, self.from, token)
    }
}

/// An instant as a line, in the zone it was planned in when that is known.
pub fn zoned(name: &str, instant: Timestamp, zone: &str) -> String {
    let instant = instant.round(jiff::Unit::Second).unwrap_or(instant);
    let zone = Zone::named(zone).filter(|zone| !zone.is_utc());
    match zone {
        Some(zone) => format!("{name};TZID={}:{}", zone.name(), zone.wall(instant).strftime("%Y%m%dT%H%M%S")),
        None => format!("{name}:{}Z", TimeZone::UTC.to_datetime(instant).strftime("%Y%m%dT%H%M%S")),
    }
}

/// Written like `2027-01-05T11:00:00.0000000`, and in UTC as asked for.
fn instant(at: &Value) -> Option<Timestamp> {
    let wall: DateTime = at["dateTime"].as_str()?.trim_end_matches('Z').parse().ok()?;
    TimeZone::UTC.to_timestamp(wall).ok()
}

struct Day<'a> {
    item: &'a Value,
    start: Timestamp,
    end: Timestamp,
    whole: bool,
    zone: &'a str,
}

impl<'a> Day<'a> {
    fn read(item: &'a Value) -> Option<Self> {
        let whole = item["isAllDay"] == true;
        let (start, end) = (instant(&item["start"])?, instant(&item["end"])?);
        Some(Day { item, start, end, whole, zone: item["originalStartTimeZone"].as_str().unwrap_or("UTC") })
    }

    fn line(&self, name: &str, at: Timestamp) -> String {
        if self.whole {
            // A whole day begins at midnight in whatever zone was asked for.
            return format!("{name};VALUE=DATE:{}", TimeZone::UTC.to_datetime(at).strftime("%Y%m%d"));
        }
        zoned(name, at, self.zone)
    }

    /// Everything but when it is, to see which days are like the others.
    fn looks(&self) -> [&Value; 11] {
        const SAME: [&str; 11] = [
            "subject",
            "body",
            "location",
            "isAllDay",
            "isCancelled",
            "showAs",
            "sensitivity",
            "isReminderOn",
            "reminderMinutesBeforeStart",
            "onlineMeeting",
            "originalStartTimeZone",
        ];
        SAME.map(|name| &self.item[name])
    }
}

pub fn file(items: &[Value]) -> Vec<u8> {
    let mut file = File::new();
    let mut series: BTreeMap<&str, Vec<Day<'_>>> = BTreeMap::new();
    for item in items {
        if item["responseStatus"]["response"] == "declined" {
            continue;
        }
        let Some(day) = Day::read(item) else { continue };
        let own = item["id"].as_str().unwrap_or("");
        series.entry(item["seriesMasterId"].as_str().unwrap_or(own)).or_default().push(day);
    }
    for (id, mut days) in series {
        days.sort_by_key(|day| day.start);
        // The first ordinary day stands for the series, and the others are
        // added to it one by one.
        let first = days.iter().position(|day| day.item["type"] == "occurrence").unwrap_or(0);
        let first = days.remove(first);
        let mut more = Vec::new();
        let mut changed = Vec::new();
        for day in &days {
            let original = day.item["originalStart"].as_str().and_then(|at| at.parse::<Timestamp>().ok());
            let original = original.unwrap_or(day.start);
            more.push(first.line("RDATE", original));
            let same = original == day.start && day.end - day.start == first.end - first.start;
            if !same || day.looks() != first.looks() {
                changed.push((day, first.line("RECURRENCE-ID", original)));
            }
        }
        event(&mut file, id, &first, &more);
        for (day, original) in &changed {
            event(&mut file, id, day, std::slice::from_ref(original));
        }
    }
    file.done()
}

fn event(file: &mut File, uid: &str, day: &Day<'_>, lines: &[String]) {
    let item = day.item;
    let text = |name: &str| item[name].as_str().unwrap_or("");
    file.raw("BEGIN:VEVENT");
    file.raw(&format!("UID:{uid}@outlook.com"));
    file.raw(&day.line("DTSTART", day.start));
    file.raw(&day.line("DTEND", day.end));
    lines.iter().for_each(|line| file.raw(line));
    file.words("SUMMARY", text("subject"));
    file.words("DESCRIPTION", item["body"]["content"].as_str().unwrap_or("").trim());
    file.words("LOCATION", item["location"]["displayName"].as_str().unwrap_or(""));
    let meeting = item["onlineMeeting"]["joinUrl"].as_str().or(item["onlineMeetingUrl"].as_str());
    file.link(meeting.filter(|link| !link.is_empty()).unwrap_or(text("webLink")));
    let categories = item["categories"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let categories: Vec<String> = categories.map(crate::text::words).collect();
    if !categories.is_empty() {
        file.raw(&format!("CATEGORIES:{}", categories.join(",")));
    }
    if item["isCancelled"] == true {
        file.raw("STATUS:CANCELLED");
    } else if item["showAs"] == "tentative" {
        file.raw("STATUS:TENTATIVE");
    }
    if matches!(text("showAs"), "free" | "workingElsewhere") {
        file.raw("TRANSP:TRANSPARENT");
    }
    if matches!(text("sensitivity"), "private" | "confidential") {
        file.raw("CLASS:PRIVATE");
    }
    if item["isReminderOn"] == true && item["isCancelled"] != true {
        file.reminder(item["reminderMinutesBeforeStart"].as_i64().unwrap_or(15));
    }
    file.raw("END:VEVENT");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zohara_calendar_core::rule::Budget;
    use zohara_calendar_core::{CalendarFile, Limits, Window};

    fn day(id: &str, series: Option<&str>, kind: &str, start: &str, end: &str) -> Value {
        json!({
            "id": id, "seriesMasterId": series, "type": kind, "subject": "Stand-up", "isAllDay": false,
            "start": { "dateTime": format!("{start}.0000000"), "timeZone": "UTC" },
            "end": { "dateTime": format!("{end}.0000000"), "timeZone": "UTC" },
            "originalStartTimeZone": "Pakistan Standard Time", "isReminderOn": true, "reminderMinutesBeforeStart": 5,
            "body": { "contentType": "text", "content": "Bring news\r\n" }, "showAs": "busy",
        })
    }

    fn read(items: &[Value]) -> CalendarFile {
        CalendarFile::read(&file(items), &Limits::default()).unwrap()
    }

    #[test]
    fn days_of_a_series_belong_together() {
        let mut moved = day("3", Some("s"), "exception", "2027-01-06T08:00:00", "2027-01-06T09:00:00");
        moved["originalStart"] = json!("2027-01-06T04:00:00Z");
        moved["subject"] = json!("Stand-up, late");
        let found = read(&[
            moved,
            day("1", Some("s"), "occurrence", "2027-01-04T04:00:00", "2027-01-04T04:15:00"),
            day("2", Some("s"), "occurrence", "2027-01-05T04:00:00", "2027-01-05T04:15:00"),
            day("9", None, "singleInstance", "2027-01-05T10:00:00", "2027-01-05T11:00:00"),
        ]);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        assert_eq!(found.series.len(), 2);
        let series = found.series.iter().find(|series| series.event().repeats()).unwrap();
        let window =
            Window::days(jiff::civil::date(2027, 1, 1), jiff::civil::date(2027, 1, 20), TimeZone::UTC).unwrap();
        let shown: Vec<String> = series
            .occurrences(&window, &mut Budget::new(100_000))
            .iter()
            .map(|o| format!("{}-{} {}", o.starts_at.strftime("%d %H:%M"), o.ends_at.strftime("%H:%M"), o.event.title))
            .collect();
        assert_eq!(shown, ["04 04:00-04:15 Stand-up", "05 04:00-04:15 Stand-up", "06 08:00-09:00 Stand-up, late"]);
        assert_eq!(series.event().start.wall().hour(), 9);
        assert_eq!(series.event().description, "Bring news");
    }

    #[test]
    fn whole_days_and_what_was_declined() {
        let mut whole = day("a", None, "singleInstance", "2027-01-05T00:00:00", "2027-01-06T00:00:00");
        whole["isAllDay"] = json!(true);
        whole["showAs"] = json!("free");
        let mut no = day("b", None, "singleInstance", "2027-01-05T00:00:00", "2027-01-06T00:00:00");
        no["responseStatus"] = json!({ "response": "declined" });
        let found = read(&[whole, no]);
        assert_eq!(found.series.len(), 1);
        assert_eq!(found.series[0].event().start.to_owned().date(), jiff::civil::date(2027, 1, 5));
        assert!(found.series[0].event().start.is_date());
    }

    #[test]
    fn the_next_page_is_only_at_microsoft() {
        assert!(next("", &json!({ "@odata.nextLink": "https://graph.microsoft.com/v1.0/me?x" })).is_some());
        assert!(next("", &json!({ "@odata.nextLink": "https://graph.microsoft.com.example.org/v1.0/me" })).is_none());
        let (from, to) = window(jiff::civil::date(2026, 12, 26)).unwrap();
        assert_eq!((from.to_string(), to.to_string()), ("2025-12-01".into(), "2029-01-01".into()));
    }
}
