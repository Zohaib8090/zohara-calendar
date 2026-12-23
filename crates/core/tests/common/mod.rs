#![allow(dead_code)]

use zohara_calendar_core::jiff::Timestamp;
use zohara_calendar_core::jiff::civil::Date;
use zohara_calendar_core::jiff::tz::TimeZone;
use zohara_calendar_core::rule::Budget;
use zohara_calendar_core::*;

pub fn now() -> Timestamp {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

pub fn karachi() -> TimeZone {
    TimeZone::get("Asia/Karachi").unwrap()
}

/// A time such as "2026-01-05T09:00 Asia/Karachi", "2026-01-05T09:00" or
/// "2026-01-05".
pub fn when(text: &str) -> When {
    match text.split_once(' ') {
        Some((wall, zone)) => When::Zoned(wall.parse().unwrap(), Zone::named(zone).unwrap()),
        None if text.contains('T') => When::Floating(text.parse().unwrap()),
        None => When::Date(text.parse().unwrap()),
    }
}

pub fn hour(start: &str) -> Event {
    let ending = if start.contains('T') { Ending::After(Span::hours(1)) } else { Ending::Open };
    Event::new("one@test", "Class", when(start), ending, now())
}

pub fn repeating(start: &str, rule: &str) -> Series {
    let mut event = hour(start);
    event.rule = Some(Rule::parse(rule).unwrap());
    Series::new(event)
}

pub fn days(first: &str, last: &str, viewer: &TimeZone) -> Window {
    Window::days(first.parse::<Date>().unwrap(), last.parse().unwrap(), viewer.clone()).unwrap()
}

/// The starts between two days, on the event's own clock.
pub fn starts(series: &Series, first: &str, last: &str) -> Vec<String> {
    let found = series.occurrences(&days(first, last, &karachi()), &mut Budget::new(1_000_000));
    found.iter().map(|o| show(&o.start)).collect()
}

pub fn show(at: &When) -> String {
    if at.is_date() { at.date().to_string() } else { at.wall().strftime("%Y-%m-%dT%H:%M").to_string() }
}

pub fn read(text: &str) -> CalendarFile {
    CalendarFile::read(text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes(), &Limits::default()).unwrap()
}

pub fn file(events: &str) -> CalendarFile {
    read(&format!("BEGIN:VCALENDAR\nVERSION:2.0\nPRODID:-//Test//EN\n{events}\nEND:VCALENDAR\n"))
}
