//! Days, times, repeats and reminders, in words.

use jiff::ToSpan;
use jiff::civil::{Date, Time, Weekday};
use zohara_calendar_client::core::hijri::HijriDate;
use zohara_calendar_client::core::{Frequency, Rule, RuleEnd, WeekdayNumber, When};
use zohara_calendar_client::moment;

pub const DAYS: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

pub fn weekday(day: Weekday) -> &'static str {
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][day.to_monday_zero_offset() as usize]
}

/// "Fri 25 Dec 2026".
pub fn date(date: Date) -> String {
    date.strftime("%a %-d %b %Y").to_string()
}

/// "Friday 25 December 2026".
pub fn long_date(date: Date) -> String {
    date.strftime("%A %-d %B %Y").to_string()
}

/// "today", "tomorrow", or nothing for other days.
pub fn near(date: Date, today: Date) -> Option<&'static str> {
    match today.duration_until(date).as_hours() / 24 {
        0 if date == today => Some("Today"),
        1 => Some("Tomorrow"),
        -1 => Some("Yesterday"),
        _ => None,
    }
}

pub fn time(time: Time, twelve: bool) -> String {
    if !twelve {
        return time.strftime("%H:%M").to_string();
    }
    let form = if time.minute() == 0 { "%-I %p" } else { "%-I:%M %p" };
    time.strftime(form).to_string()
}

/// "16:00", "1600", "16", "4pm" or "4:30 pm".
pub fn read_time(text: &str) -> Option<Time> {
    let text = text.trim().to_lowercase().replace([' ', '.'], "");
    let (digits, half) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(rest), _) => (rest.to_owned(), Some(0)),
        (_, Some(rest)) => (rest.to_owned(), Some(12)),
        _ => (text, None),
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute),
        Some(_) => return None,
        None if digits.len() > 2 && digits.is_ascii() => digits.split_at(digits.len() - 2),
        None => (digits.as_str(), "0"),
    };
    if ![hour, minute].iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let (mut hour, minute): (i8, i8) = (hour.parse().ok()?, minute.parse().ok()?);
    if let Some(half) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + half;
    }
    Time::new(hour, minute, 0, 0).ok()
}

/// When something is, on one line: "Fri 25 Dec 2026, 16:00 to 17:00".
pub fn span(start: &When, end: &When, twelve: bool) -> String {
    if start.is_date() {
        let last = end.date().checked_sub(1.day()).unwrap_or(end.date());
        return if last <= start.date() {
            format!("{}, all day", date(start.date()))
        } else {
            format!("{} to {}", date(start.date()), date(last))
        };
    }
    let from = format!("{}, {}", date(start.date()), time(start.wall().time(), twelve));
    if end.wall() == start.wall() {
        return from;
    }
    let day = if start.date() == end.date() { String::new() } else { format!("{}, ", date(end.date())) };
    format!("{from} to {day}{}", time(end.wall().time(), twelve))
}

pub fn count(count: u32, unit: &str) -> String {
    if count == 1 { format!("1 {unit}") } else { format!("{count} {unit}s") }
}

/// "15 minutes before".
pub fn reminder(minutes: i32) -> String {
    let (size, side) = (minutes.unsigned_abs(), if minutes < 0 { "after the start" } else { "before" });
    let words = match size {
        0 => return "When it starts".into(),
        m if m % 10_080 == 0 => count(m / 10_080, "week"),
        m if m % 1440 == 0 => count(m / 1440, "day"),
        m if m % 60 == 0 => count(m / 60, "hour"),
        m => count(m, "minute"),
    };
    format!("{words} {side}")
}

/// Of a whole day, reminders count back from its midnight.
pub fn day_reminder(minutes: i32, twelve: bool) -> String {
    let at = Time::midnight().saturating_sub(0.minutes());
    let days = minutes.div_euclid(1440) + i32::from(minutes.rem_euclid(1440) != 0);
    let into = (days * 1440 - minutes) as i64;
    let clock = time(at.wrapping_add(into.minutes()), twelve);
    match days {
        ..0 => reminder(minutes),
        0 => format!("On the day at {clock}"),
        1 => format!("The day before at {clock}"),
        _ => format!("{} before at {clock}", count(days as u32, "day")),
    }
}

pub fn hijri(date: Date, adjust: i8) -> Option<String> {
    let day = HijriDate::of(date, adjust)?;
    Some(format!("{} {} {}", day.day, day.month_name(), day.year))
}

fn ordinal(n: i8) -> String {
    let end = match (n % 10, n % 100) {
        (1, r) if r != 11 => "st",
        (2, r) if r != 12 => "nd",
        (3, r) if r != 13 => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

fn nth(position: i8) -> String {
    match position {
        1 => "first".into(),
        2 => "second".into(),
        3 => "third".into(),
        4 => "fourth".into(),
        5 => "fifth".into(),
        -1 => "last".into(),
        n => ordinal(n),
    }
}

/// How the days of a repeat are chosen in the form.
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    Daily,
    Weekly(Vec<Weekday>),
    MonthlyOnDay,
    /// Such as the fourth Friday; -1 is the last one.
    MonthlyOnNth(i8),
    Yearly,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    Forever,
    Day(Date),
    Times(u32),
}

/// A repeat that the form can show. Rules it cannot show stay as they are.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    pub pattern: Pattern,
    pub every: u32,
    pub until: Until,
}

/// Which one of its weekday in the month a date is.
pub fn position(date: Date) -> i8 {
    (date.day() - 1) / 7 + 1
}

pub fn is_last(date: Date) -> bool {
    date.day() + 7 > date.days_in_month()
}

impl Repeat {
    pub fn read(text: &str, start: Date) -> Option<Self> {
        let rule = Rule::parse(text).ok()?;
        let until = match &rule.end {
            RuleEnd::Never => Until::Forever,
            RuleEnd::OnDate(date) => Until::Day(*date),
            RuleEnd::AtWall(wall) => Until::Day(wall.date()),
            RuleEnd::At(at) => Until::Day(jiff::tz::TimeZone::system().to_datetime(*at).date()),
            RuleEnd::After(times) => Until::Times(*times),
        };
        let pattern = match (rule.frequency, rule.weekdays.as_slice(), rule.days_of_month.as_slice()) {
            (Frequency::Daily, [], []) => Pattern::Daily,
            (Frequency::Weekly, days, []) if days.iter().all(|day| day.position.is_none()) => {
                Pattern::Weekly(if days.is_empty() {
                    vec![start.weekday()]
                } else {
                    days.iter().map(|day| day.weekday).collect()
                })
            }
            (Frequency::Monthly, [], []) => Pattern::MonthlyOnDay,
            (Frequency::Monthly, [], [day]) if *day == start.day() => Pattern::MonthlyOnDay,
            (Frequency::Monthly, [WeekdayNumber { position: Some(n), weekday }], []) if *weekday == start.weekday() => {
                Pattern::MonthlyOnNth(*n)
            }
            (Frequency::Yearly, [], []) => Pattern::Yearly,
            _ => return None,
        };
        let repeat = Repeat { pattern, every: rule.interval, until };
        // Anything the form has no place for would be lost on saving.
        let plain = Rule { week_start: Rule::daily().week_start, end: RuleEnd::Never, ..rule };
        let mine = Rule::parse(&Repeat { until: Until::Forever, ..repeat.clone() }.write(start)).ok()?;
        let same = |a: &Rule, b: &Rule| {
            (&a.months, &a.weeks_of_year, &a.days_of_year, &a.hours, &a.minutes, &a.seconds, &a.positions)
                == (&b.months, &b.weeks_of_year, &b.days_of_year, &b.hours, &b.minutes, &b.seconds, &b.positions)
        };
        same(&plain, &mine).then_some(repeat)
    }

    /// As the iCalendar standard writes it.
    pub fn write(&self, start: Date) -> String {
        let code = |day: &Weekday| ["MO", "TU", "WE", "TH", "FR", "SA", "SU"][day.to_monday_zero_offset() as usize];
        let mut text = match &self.pattern {
            Pattern::Daily => "FREQ=DAILY".to_owned(),
            Pattern::Weekly(days) => {
                let days: Vec<_> = days.iter().map(code).collect();
                format!("FREQ=WEEKLY;BYDAY={}", days.join(","))
            }
            Pattern::MonthlyOnDay => "FREQ=MONTHLY".to_owned(),
            Pattern::MonthlyOnNth(n) => format!("FREQ=MONTHLY;BYDAY={n}{}", code(&start.weekday())),
            Pattern::Yearly => "FREQ=YEARLY".to_owned(),
        };
        if self.every > 1 {
            text.push_str(&format!(";INTERVAL={}", self.every));
        }
        match &self.until {
            Until::Forever => {}
            Until::Day(date) => text.push_str(&format!(";UNTIL={}", date.strftime("%Y%m%d"))),
            Until::Times(times) => text.push_str(&format!(";COUNT={times}")),
        }
        text
    }

    /// "Every 2 weeks on Monday and Friday, until Thu 31 Dec 2026".
    pub fn words(&self, start: Date) -> String {
        let every = |unit: &str| {
            if self.every == 1 { format!("Every {unit}") } else { format!("Every {} {unit}s", self.every) }
        };
        let mut text = match &self.pattern {
            Pattern::Daily => every("day"),
            Pattern::Weekly(days) if self.every == 1 && *days == DAYS[..5] => "Every weekday".into(),
            Pattern::Weekly(days) => {
                let names: Vec<_> = days.iter().map(|day| weekday(*day)).collect();
                let names = match names.as_slice() {
                    [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
                    names => names.join(""),
                };
                format!("{} on {names}", every("week"))
            }
            Pattern::MonthlyOnDay => format!("{} on the {}", every("month"), ordinal(start.day())),
            Pattern::MonthlyOnNth(n) => {
                format!("{} on the {} {}", every("month"), nth(*n), weekday(start.weekday()))
            }
            Pattern::Yearly => format!("{} on {}", every("year"), start.strftime("%-d %B")),
        };
        match &self.until {
            Until::Forever => {}
            Until::Day(day) => text.push_str(&format!(", until {}", date(*day))),
            Until::Times(times) => text.push_str(&format!(", {}", count(*times, "time"))),
        }
        text
    }
}

pub fn repeat(rule: &str, start: &str) -> String {
    let start = moment::read(start).map(|when| when.date());
    let known = start.and_then(|start| Repeat::read(rule, start).map(|repeat| repeat.words(start)));
    known.unwrap_or_else(|| "Repeats by a rule from another app".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date as day;

    #[test]
    fn times_as_people_type_them() {
        let read = |text| read_time(text).map(|t| time(t, false));
        for (text, expected) in [
            ("16:00", "16:00"),
            ("1630", "16:30"),
            ("9", "09:00"),
            ("4pm", "16:00"),
            ("4:30 PM", "16:30"),
            ("12am", "00:00"),
            ("12 p.m.", "12:00"),
            ("0:05", "00:05"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
        for bad in ["", "25", "13pm", "9:5", "9:60", "noon", "-1", "+9", "99999", "é9"] {
            assert_eq!(read(bad), None, "{bad}");
        }
        let half = Time::constant(16, 30, 0, 0);
        assert_eq!((time(half, true), time(Time::midnight(), true)), ("4:30 PM".into(), "12 AM".into()));
    }

    #[test]
    fn repeats_say_what_they_do() {
        let start = day(2026, 12, 25);
        let words = |rule| Repeat::read(rule, start).map(|repeat| repeat.words(start));
        for (rule, expected) in [
            ("FREQ=DAILY", "Every day"),
            ("FREQ=WEEKLY", "Every week on Friday"),
            ("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR", "Every weekday"),
            ("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR", "Every 2 weeks on Monday, Wednesday and Friday"),
            ("FREQ=MONTHLY", "Every month on the 25th"),
            ("FREQ=MONTHLY;BYDAY=4FR", "Every month on the fourth Friday"),
            ("FREQ=MONTHLY;BYDAY=-1FR;COUNT=3", "Every month on the last Friday, 3 times"),
            ("FREQ=YEARLY;UNTIL=20301231", "Every year on 25 December, until Tue 31 Dec 2030"),
        ] {
            assert_eq!(words(rule).as_deref(), Some(expected), "{rule}");
        }
    }

    #[test]
    fn a_repeat_reads_back_as_it_was_written() {
        let start = day(2026, 12, 25);
        let patterns = [
            Pattern::Daily,
            Pattern::Weekly(vec![Weekday::Monday, Weekday::Friday]),
            Pattern::MonthlyOnDay,
            Pattern::MonthlyOnNth(4),
            Pattern::MonthlyOnNth(-1),
            Pattern::Yearly,
        ];
        for pattern in patterns {
            for every in [1, 3] {
                for until in [Until::Forever, Until::Day(day(2028, 2, 29)), Until::Times(10)] {
                    let repeat = Repeat { pattern: pattern.clone(), every, until };
                    assert_eq!(Repeat::read(&repeat.write(start), start), Some(repeat));
                }
            }
        }
    }

    #[test]
    fn rules_the_form_cannot_show_are_left_alone() {
        let start = day(2026, 12, 25);
        for rule in [
            "FREQ=MONTHLY;BYMONTHDAY=1,15",
            "FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1",
            "FREQ=YEARLY;BYMONTH=1,6",
            "FREQ=DAILY;BYHOUR=9,15",
            "FREQ=HOURLY",
            "FREQ=DAILY;BYMONTH=12",
            "nonsense",
        ] {
            assert_eq!(Repeat::read(rule, start), None, "{rule}");
        }
    }

    #[test]
    fn reminders_in_words() {
        assert_eq!([reminder(0), reminder(15)], ["When it starts", "15 minutes before"]);
        assert_eq!([reminder(60), reminder(20_160)], ["1 hour before", "2 weeks before"]);
        assert_eq!(day_reminder(-540, false), "On the day at 09:00");
        assert_eq!(day_reminder(360, false), "The day before at 18:00");
        assert_eq!(day_reminder(1440, false), "The day before at 00:00");
        assert_eq!(day_reminder(1800, false), "2 days before at 18:00");
    }

    #[test]
    fn spans() {
        let read = |a, b| span(&moment::read(a).unwrap(), &moment::read(b).unwrap(), false);
        assert_eq!(read("2026-12-25", "2026-12-26"), "Fri 25 Dec 2026, all day");
        assert_eq!(read("2026-12-25", "2026-12-28"), "Fri 25 Dec 2026 to Sun 27 Dec 2026");
        assert_eq!(read("2026-12-25T16:00:00", "2026-12-25T17:30:00"), "Fri 25 Dec 2026, 16:00 to 17:30");
        assert_eq!(
            read("2026-12-31T20:00:00", "2027-01-01T01:00:00"),
            "Thu 31 Dec 2026, 20:00 to Fri 1 Jan 2027, 01:00"
        );
    }
}
