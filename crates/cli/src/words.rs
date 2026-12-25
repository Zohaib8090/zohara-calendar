//! Days, times and lengths the way people type and read them.

use jiff::ToSpan;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use zohara_calendar_client::moment;
use zohara_calendar_core::{When, Zone};

pub fn day(text: &str, today: Date) -> Option<Date> {
    match text.to_lowercase().as_str() {
        "today" => Some(today),
        "tomorrow" => today.tomorrow().ok(),
        // A date alone; the library would skip over a time after it.
        text if text.len() == 10 => text.parse().ok(),
        _ => None,
    }
}

/// "2027-01-05", "2027-01-05 16:00", "tomorrow 9:00", or "9:00" on `on`.
pub fn when(text: &str, on: Date, zone: &TimeZone) -> Option<When> {
    let text = text.trim();
    if let Some(date) = day(text, on) {
        return Some(When::Date(date));
    }
    let (date, clock) = match text.rsplit_once(' ').or_else(|| text.split_once('T')) {
        Some((date, clock)) => (day(date, on)?, clock.trim()),
        None => (on, text),
    };
    let (hour, minute) = clock.split_once(':')?;
    let time = Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()?;
    let wall = date.to_datetime(time);
    Some(match zone.iana_name().and_then(Zone::named) {
        Some(zone) => When::Zoned(wall, zone),
        None => When::Floating(wall),
    })
}

/// "45m", "2h", "1d" or "1h30m", in minutes.
pub fn length(text: &str) -> Option<i32> {
    let (mut total, mut number) = (0i32, String::new());
    for c in text.trim().to_lowercase().chars() {
        let size = match c {
            '0'..='9' => {
                number.push(c);
                continue;
            }
            'm' => 1,
            'h' => 60,
            'd' => 1440,
            'w' => 10_080,
            _ => return None,
        };
        total = total.checked_add(number.parse::<i32>().ok()?.checked_mul(size)?)?;
        number.clear();
    }
    (number.is_empty() && !text.trim().is_empty()).then_some(total)
}

pub fn minutes(minutes: i32) -> String {
    let (size, side) = (minutes.unsigned_abs(), if minutes < 0 { "after" } else { "before" });
    let (count, unit) = match size {
        0 => return "at the start".into(),
        m if m % 1440 == 0 => (m / 1440, "day"),
        m if m % 60 == 0 => (m / 60, "hour"),
        m => (m, "minute"),
    };
    format!("{count} {unit}{} {side}", if count == 1 { "" } else { "s" })
}

pub fn date_of(moment: &str) -> Option<Date> {
    moment::read(moment).map(|when| when.date())
}

pub fn day_of(moment: &str) -> String {
    date_of(moment).map(|date| date.strftime("%a %-d %b %Y").to_string()).unwrap_or_default()
}

/// "Tue 5 Jan 2027, 16:00 to 17:00".
pub fn span(start: &str, end: &str) -> String {
    let (Some(from), Some(to)) = (moment::read(start), moment::read(end)) else { return start.to_owned() };
    if from.is_date() {
        let last = to.date().checked_sub(1.day()).unwrap_or(to.date());
        return if last <= from.date() {
            day_of(start)
        } else {
            format!("{} to {}", day_of(start), last.strftime("%a %-d %b %Y"))
        };
    }
    let clock = |when: &When| when.wall().strftime("%H:%M").to_string();
    let zone = |when: &When| when.zone().map(|zone| zone.name().to_owned());
    let mut text = format!("{}, {}", day_of(start), clock(&from));
    if from != to {
        let day = if from.date() == to.date() { String::new() } else { format!("{}, ", day_of(end)) };
        text.push_str(&format!(" to {day}{}", clock(&to)));
    }
    let home = TimeZone::system().iana_name().map(str::to_owned);
    if let Some(name) = zone(&from).filter(|name| Some(name) != home.as_ref()) {
        text.push_str(&format!(" ({name})"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_people_type() {
        let today: Date = "2026-12-25".parse().unwrap();
        let zone = TimeZone::get("Asia/Karachi").unwrap();
        let read = |text| when(text, today, &zone).map(|when| moment::write(&when));
        assert_eq!(read("2027-01-05").unwrap(), "2027-01-05");
        assert_eq!(read("2027-01-05 16:00").unwrap(), "2027-01-05T16:00:00[Asia/Karachi]");
        assert_eq!(read("Tomorrow 9:05").unwrap(), "2026-12-26T09:05:00[Asia/Karachi]");
        assert_eq!(read("9:05").unwrap(), "2026-12-25T09:05:00[Asia/Karachi]");
        for bad in ["", "soon", "25:00", "2027-01-05 noon", "2027-02-30"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn lengths() {
        for (text, minutes) in [("45m", 45), ("2h", 120), ("1h30m", 90), ("1d", 1440)] {
            assert_eq!(length(text), Some(minutes));
        }
        for bad in ["", "45", "h", "-5m", "99999999999m", "5x"] {
            assert_eq!(length(bad), None, "{bad}");
        }
        assert_eq!(
            [minutes(0), minutes(60), minutes(2880), minutes(-5)],
            ["at the start", "1 hour before", "2 days before", "5 minutes after"]
        );
    }
}
