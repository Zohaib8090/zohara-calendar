//! Dates and times as the API writes them.
//!
//! * `2027-01-05` is a whole day.
//! * `2027-01-05T16:00:00` is a wall time, wherever the person is.
//! * `2027-01-05T16:00:00[Asia/Karachi]` is a wall time in a zone.

use jiff::civil::{Date, DateTime};
use zohara_calendar_core::{When, Zone};

pub fn write(when: &When) -> String {
    match when {
        When::Date(date) => date.to_string(),
        When::Floating(wall) => format!("{}", wall.strftime("%Y-%m-%dT%H:%M:%S")),
        When::Zoned(wall, zone) => format!("{}[{}]", wall.strftime("%Y-%m-%dT%H:%M:%S"), zone.name()),
    }
}

pub fn read(text: &str) -> Option<When> {
    read_with(text, |_| None)
}

/// Like [`read`], with a last chance to find a zone that only one event knows.
pub fn read_with(text: &str, zone: impl FnOnce(&str) -> Option<Zone>) -> Option<When> {
    let text = text.trim();
    if let Some((wall, name)) = text.strip_suffix(']').and_then(|text| text.split_once('[')) {
        let wall = read_wall(wall)?;
        return Some(When::Zoned(wall, Zone::named(name).or_else(|| zone(name))?));
    }
    if text.len() == 10 {
        let date: Date = text.parse().ok()?;
        return in_range(date).then_some(When::Date(date));
    }
    read_wall(text).map(When::Floating)
}

fn read_wall(text: &str) -> Option<DateTime> {
    // An offset or a "Z" would be dropped without a word, so refuse it.
    let time = text.get(10..)?;
    if !time.starts_with(['T', ' ']) || time[1..].contains(['+', '-', 'Z', 'z']) {
        return None;
    }
    let wall: DateTime = text.parse().ok()?;
    in_range(wall.date()).then(|| wall.with().subsec_nanosecond(0).build().ok())?
}

fn in_range(date: Date) -> bool {
    (1..=9990).contains(&date.year())
}

/// The name of an occurrence. It stays the same when the occurrence is moved.
/// Zoned times are written in UTC, so that a clock change cannot confuse them.
pub fn write_occurrence(id: &When) -> String {
    match id {
        When::Date(date) => date.strftime("%Y%m%d").to_string(),
        When::Floating(wall) => wall.strftime("%Y%m%dT%H%M%S").to_string(),
        When::Zoned(wall, zone) => match zone.instant(*wall) {
            Some(at) => at.strftime("%Y%m%dT%H%M%SZ").to_string(),
            None => String::new(),
        },
    }
}

pub fn read_occurrence(text: &str) -> Option<When> {
    if let Some(utc) = text.strip_suffix('Z') {
        return Some(When::Zoned(DateTime::strptime("%Y%m%dT%H%M%S", utc).ok()?, Zone::utc()));
    }
    if text.contains('T') {
        return DateTime::strptime("%Y%m%dT%H%M%S", text).ok().map(When::Floating);
    }
    Date::strptime("%Y%m%d", text).ok().map(When::Date)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_back() {
        for text in
            ["2027-01-05", "2027-01-05T16:00:00", "2027-01-05T16:00:00[Asia/Karachi]", "2027-01-05T11:00:00[UTC]"]
        {
            assert_eq!(write(&read(text).unwrap()), text);
        }
        assert_eq!(write(&read("2027-01-05 16:00").unwrap()), "2027-01-05T16:00:00");
        for bad in [
            "",
            "soon",
            "2027-02-30",
            "2027-01-05T16:00:00Z",
            "2027-01-05T16:00+05:00",
            "2027-01-05T16:00[Mars]",
            "-000001-01-01",
            "سلام دنیا",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn occurrences_read_back() {
        for text in ["20270105", "20270105T160000", "20270105T110000Z"] {
            assert_eq!(write_occurrence(&read_occurrence(text).unwrap()), text);
        }
        let karachi = read("2027-01-05T16:00:00[Asia/Karachi]").unwrap();
        assert_eq!(write_occurrence(&karachi), "20270105T110000Z");
        assert_eq!(read_occurrence("x"), None);
    }
}
