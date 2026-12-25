//! When something happens: on a date, at a wall time, or at a wall time in a
//! named zone.
//!
//! An event keeps what the person wrote, "09:00 in Karachi", and the instant is
//! worked out when it is needed. If a government changes its clocks, the event
//! stays at 09:00.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp, ToSpan};

use crate::component::Component;
use crate::span::Span;
use crate::windows_zones;

/// Dates outside these years are refused. They only appear in broken files.
const YEARS: std::ops::RangeInclusive<i16> = 1..=9990;

/// A time zone, with the name it was written under.
///
/// Files name zones in several ways ("Asia/Karachi", "Pakistan Standard
/// Time", "/vendor/Asia/Karachi"). The name is kept as written so that it goes
/// back out unchanged; the rules come from the system's own zone database.
#[derive(Clone)]
pub struct Zone {
    name: Arc<str>,
    rules: TimeZone,
    /// The zone as the file spelled it out, when only the file knows it.
    spelled_out: Option<Arc<Component>>,
}

impl Zone {
    pub fn utc() -> Self {
        Zone { name: "UTC".into(), rules: TimeZone::UTC, spelled_out: None }
    }

    /// Finds a zone by any of the names calendars use for it.
    pub fn named(name: &str) -> Option<Self> {
        let clean = name.trim().trim_matches('"');
        if clean.is_empty() || clean.len() > 255 || clean.chars().any(char::is_control) {
            return None;
        }
        let rules = if matches!(clean, "UTC" | "Etc/UTC" | "Z" | "GMT" | "Etc/GMT") {
            TimeZone::UTC
        } else {
            lookup(clean).or_else(|| windows_zones::iana(clean).and_then(lookup)).or_else(|| lookup_path_tail(clean))?
        };
        Some(Zone { name: clean.into(), rules, spelled_out: None })
    }

    /// A zone whose rules were spelled out in the file itself.
    pub(crate) fn from_rules(name: &str, rules: TimeZone, block: Component) -> Self {
        Zone { name: name.into(), rules, spelled_out: Some(Arc::new(block)) }
    }

    pub(crate) fn spelled_out(&self) -> Option<&Component> {
        self.spelled_out.as_deref()
    }

    /// Whether the system knows this zone by its name, so that the name alone
    /// is enough for another program to find it again.
    pub fn is_well_known(&self) -> bool {
        self.spelled_out.is_none()
    }

    /// The name as written in the file or picked by the person.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rules(&self) -> &TimeZone {
        &self.rules
    }

    pub fn is_utc(&self) -> bool {
        self.rules == TimeZone::UTC
    }

    /// The instant at which clocks in this zone show `wall`.
    ///
    /// When clocks jump forward over `wall`, the answer is later by the size
    /// of the jump, so 02:30 becomes 03:30. When clocks go back and show
    /// `wall` twice, it is the first of the two.
    pub fn instant(&self, wall: DateTime) -> Option<Timestamp> {
        instant_in(&self.rules, wall)
    }

    pub fn wall(&self, instant: Timestamp) -> DateTime {
        self.rules.to_datetime(instant)
    }
}

fn lookup(name: &str) -> Option<TimeZone> {
    TimeZone::get(name).ok()
}

/// `/freeassociation.sourceforge.net/Europe/London` ends in the real name.
fn lookup_path_tail(name: &str) -> Option<TimeZone> {
    let mut rest = name;
    while let Some((_, tail)) = rest.split_once('/') {
        if tail.contains('/')
            && let Some(rules) = lookup(tail)
        {
            return Some(rules);
        }
        rest = tail;
    }
    None
}

pub(crate) fn instant_in(rules: &TimeZone, wall: DateTime) -> Option<Timestamp> {
    rules.to_ambiguous_timestamp(wall).compatible().ok()
}

impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.rules == other.rules
    }
}
impl Eq for Zone {}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Zone({})", self.name)
    }
}

/// A date, a wall time, or a wall time in a zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    /// A whole day, the same date everywhere. Birthdays and holidays.
    Date(Date),
    /// A wall time with no zone: 07:00 wherever the person is.
    Floating(DateTime),
    /// A wall time in a named zone.
    Zoned(DateTime, Zone),
}

impl When {
    pub fn utc(instant: Timestamp) -> Self {
        When::Zoned(TimeZone::UTC.to_datetime(instant), Zone::utc())
    }

    pub fn is_date(&self) -> bool {
        matches!(self, When::Date(_))
    }

    pub fn zone(&self) -> Option<&Zone> {
        match self {
            When::Zoned(_, zone) => Some(zone),
            _ => None,
        }
    }

    pub fn date(&self) -> Date {
        match self {
            When::Date(date) => *date,
            When::Floating(wall) | When::Zoned(wall, _) => wall.date(),
        }
    }

    /// The wall time; midnight for a whole day.
    pub fn wall(&self) -> DateTime {
        match self {
            When::Date(date) => date.to_datetime(Time::midnight()),
            When::Floating(wall) | When::Zoned(wall, _) => *wall,
        }
    }

    /// The same kind of time, in the same zone, at another wall time.
    pub fn at_wall(&self, wall: DateTime) -> Self {
        match self {
            When::Date(_) => When::Date(wall.date()),
            When::Floating(_) => When::Floating(wall),
            When::Zoned(_, zone) => When::Zoned(wall, zone.clone()),
        }
    }

    /// The instant, for a person whose own clock is in `viewer`.
    pub fn instant(&self, viewer: &TimeZone) -> Option<Timestamp> {
        instant_in(self.rules(viewer), self.wall())
    }

    /// The instant of a time written in UTC; nothing for any other.
    pub(crate) fn utc_instant(&self) -> Option<Timestamp> {
        let zone = self.zone().filter(|zone| zone.is_utc())?;
        zone.instant(self.wall())
    }

    /// A whole day as the midnight it begins with, so that "15 minutes
    /// before" means something.
    pub(crate) fn anchor(&self) -> Self {
        match self {
            When::Date(_) => When::Floating(self.wall()),
            _ => self.clone(),
        }
    }

    pub(crate) fn rules<'a>(&'a self, viewer: &'a TimeZone) -> &'a TimeZone {
        self.zone().map_or(viewer, Zone::rules)
    }

    /// Moves by wall-clock days first and exact seconds second.
    pub fn plus(&self, span: Span) -> Option<Self> {
        let wall = self.wall().checked_add(span.days.days()).ok()?;
        match self {
            When::Date(_) => {
                let days = i32::try_from(span.seconds.div_euclid(86_400)).ok()?;
                Some(When::Date(wall.date().checked_add(days.days()).ok()?))
            }
            When::Floating(_) => Some(When::Floating(wall.checked_add(span.exact()).ok()?)),
            When::Zoned(_, zone) if span.seconds == 0 => Some(When::Zoned(wall, zone.clone())),
            When::Zoned(_, zone) => {
                let end = zone.instant(wall)?.checked_add(span.exact()).ok()?;
                Some(When::Zoned(zone.wall(end), zone.clone()))
            }
        }
    }

    /// Whether two times name the same occurrence. Zoned times are compared
    /// as instants, so 04:00 UTC and 09:00 in Karachi are the same.
    pub fn same_moment(&self, other: &Self) -> bool {
        self.compare(other) == Some(Ordering::Equal)
    }

    /// Compares two times of the same kind. A zoned and a floating time are
    /// compared by what the clock on the wall shows.
    pub(crate) fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (When::Date(a), When::Date(b)) => Some(a.cmp(b)),
            (When::Date(_), _) | (_, When::Date(_)) => None,
            (When::Zoned(a, za), When::Zoned(b, zb)) => Some(za.instant(*a)?.cmp(&zb.instant(*b)?)),
            _ => Some(self.wall().cmp(&other.wall())),
        }
    }

    /// Reads `20260101` or `20260101T090000`, with an optional `Z`.
    pub(crate) fn parse(text: &str, zone: Option<Zone>) -> Option<Self> {
        let text = text.trim();
        let (date, time) = match text.split_once(['T', 't']) {
            Some((date, time)) => (date, Some(time)),
            None => (text, None),
        };
        let date = parse_date(date)?;
        let Some(time) = time else { return Some(When::Date(date)) };
        let (time, utc) = match time.strip_suffix(['Z', 'z']) {
            Some(time) => (time, true),
            None => (time, false),
        };
        let wall = date.to_datetime(parse_time(time)?);
        Some(match (utc, zone) {
            (true, _) => When::Zoned(wall, Zone::utc()),
            (false, Some(zone)) => When::Zoned(wall, zone),
            (false, None) => When::Floating(wall),
        })
    }

    /// The value as a calendar file writes it, without its zone name.
    pub(crate) fn value(&self) -> String {
        match self {
            When::Date(date) => format_date(*date),
            When::Floating(wall) => format_wall(*wall),
            When::Zoned(wall, zone) if zone.name() == "UTC" => format!("{}Z", format_wall(*wall)),
            When::Zoned(wall, _) => format_wall(*wall),
        }
    }
}

pub(crate) fn parse_date(text: &str) -> Option<Date> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i16 = text[..4].parse().ok()?;
    if !YEARS.contains(&year) {
        return None;
    }
    Date::new(year, text[4..6].parse().ok()?, text[6..].parse().ok()?).ok()
}

fn parse_time(text: &str) -> Option<Time> {
    if !matches!(text.len(), 4 | 6) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let second: i8 = if text.len() == 6 { text[4..].parse().ok()? } else { 0 };
    // Some files write a leap second. No clock here shows one.
    Time::new(text[..2].parse().ok()?, text[2..4].parse().ok()?, second.min(59), 0).ok()
}

pub(crate) fn format_date(date: Date) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

pub(crate) fn format_wall(wall: DateTime) -> String {
    format!("{}T{:02}{:02}{:02}", format_date(wall.date()), wall.hour(), wall.minute(), wall.second())
}

/// `+0500`, `-023000`.
pub(crate) fn parse_offset(text: &str) -> Option<Offset> {
    let text = text.trim();
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &text[1..];
    if !matches!(digits.len(), 4 | 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |at: usize| digits.get(at..at + 2).map_or(Some(0), |d| d.parse::<i32>().ok());
    Offset::from_seconds(sign * (part(0)? * 3600 + part(2)? * 60 + part(4)?)).ok()
}

pub(crate) fn format_offset(offset: Offset) -> String {
    let total = offset.seconds();
    let (sign, s) = (if total < 0 { '-' } else { '+' }, total.abs());
    let mut text = format!("{sign}{:02}{:02}", s / 3600, s / 60 % 60);
    if s % 60 != 0 {
        text.push_str(&format!("{:02}", s % 60));
    }
    text
}

/// The stretch of time being looked at, by a person in a given zone.
#[derive(Clone, Debug)]
pub struct Window {
    pub(crate) from: Timestamp,
    pub(crate) to: Timestamp,
    pub(crate) viewer: TimeZone,
}

impl Window {
    /// From `from` up to, and not including, `to`.
    pub fn new(from: Timestamp, to: Timestamp, viewer: TimeZone) -> Self {
        Window { from, to: to.max(from), viewer }
    }

    /// The whole days from `first` to `last`, both included, on the clock of
    /// the person looking.
    pub fn days(first: Date, last: Date, viewer: TimeZone) -> Option<Self> {
        let start = |date: Date| instant_in(&viewer, date.to_datetime(Time::midnight()));
        let (from, to) = (start(first)?, start(last.tomorrow().ok()?)?);
        Some(Window::new(from, to, viewer))
    }

    pub fn from(&self) -> Timestamp {
        self.from
    }

    pub fn to(&self) -> Timestamp {
        self.to
    }

    pub fn viewer(&self) -> &TimeZone {
        &self.viewer
    }

    /// Something that lasts no time belongs to the window it starts in.
    pub(crate) fn touches(&self, start: Timestamp, end: Timestamp) -> bool {
        start < self.to && (end > self.from || start >= self.from)
    }

    /// The window on the wall clock of `rules`, widened by `seconds` at the
    /// front and by a day at both ends so that nothing near an edge is missed.
    pub(crate) fn on_wall(&self, rules: &TimeZone, seconds: i64) -> (DateTime, DateTime) {
        let back = SignedDuration::from_secs(seconds.saturating_add(86_400));
        let from = self.from.checked_sub(back).unwrap_or(Timestamp::MIN);
        let to = self.to.checked_add(SignedDuration::from_hours(24)).unwrap_or(Timestamp::MAX);
        (rules.to_datetime(from), rules.to_datetime(to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{date, datetime};

    fn zone(name: &str) -> Zone {
        Zone::named(name).unwrap()
    }

    #[test]
    fn karachi_is_five_hours_ahead_all_year() {
        for month in 1..=12 {
            let wall = datetime(2026, month, 10, 9, 0, 0, 0);
            assert_eq!(zone("Asia/Karachi").instant(wall), Zone::utc().instant(datetime(2026, month, 10, 4, 0, 0, 0)));
        }
    }

    #[test]
    fn a_time_the_clocks_skip_moves_forward() {
        // New York jumps from 02:00 to 03:00 on 8 March 2026.
        let ny = zone("America/New_York");
        let instant = ny.instant(datetime(2026, 3, 8, 2, 30, 0, 0)).unwrap();
        assert_eq!(ny.wall(instant), datetime(2026, 3, 8, 3, 30, 0, 0));
    }

    #[test]
    fn a_time_the_clocks_show_twice_is_the_first() {
        // New York goes back from 02:00 to 01:00 on 1 November 2026.
        let instant = zone("America/New_York").instant(datetime(2026, 11, 1, 1, 30, 0, 0)).unwrap();
        assert_eq!(instant, "2026-11-01T05:30:00Z".parse().unwrap());
    }

    #[test]
    fn finds_zones_under_the_names_other_programs_use() {
        for name in [
            "Asia/Karachi",
            "Pakistan Standard Time",
            "/freeassociation.sourceforge.net/Asia/Karachi",
            "\"Asia/Karachi\"",
        ] {
            let found = zone(name);
            assert_eq!(found.wall(Timestamp::UNIX_EPOCH).date(), date(1970, 1, 1), "{name}");
            assert_eq!(
                found.instant(datetime(2026, 1, 1, 9, 0, 0, 0)),
                Zone::utc().instant(datetime(2026, 1, 1, 4, 0, 0, 0))
            );
        }
        for name in ["", "Nowhere/Land", "../../etc/passwd", "a\nb", "/"] {
            assert_eq!(Zone::named(name), None, "{name:?}");
        }
    }

    #[test]
    fn reads_only_real_dates_and_times() {
        assert_eq!(When::parse("20280229", None), Some(When::Date(date(2028, 2, 29))));
        for bad in [
            "20260229",
            "20261301",
            "00000101",
            "2026-01-01",
            "20260101T250000",
            "20260101T09",
            "2026010१",
            "",
            "T",
            "20260101TZ",
        ] {
            assert_eq!(When::parse(bad, None), None, "{bad}");
        }
        let utc = When::parse("20260101T040000Z", Some(zone("Asia/Karachi"))).unwrap();
        assert!(utc.zone().unwrap().is_utc());
        assert_eq!(utc.value(), "20260101T040000Z");
        assert!(utc.same_moment(&When::parse("20260101T090000", Some(zone("Asia/Karachi"))).unwrap()));
    }

    #[test]
    fn a_day_later_is_the_same_wall_time() {
        let before = When::Zoned(datetime(2026, 3, 7, 9, 0, 0, 0), zone("America/New_York"));
        assert_eq!(before.plus(Span::days(1)).unwrap().wall(), datetime(2026, 3, 8, 9, 0, 0, 0));
        assert_eq!(before.plus(Span::hours(24)).unwrap().wall(), datetime(2026, 3, 8, 10, 0, 0, 0));
    }

    #[test]
    fn offsets_round_trip() {
        for text in ["+0500", "-0330", "+0545", "+043628"] {
            assert_eq!(format_offset(parse_offset(text).unwrap()), text);
        }
        for bad in ["0500", "+5", "+05:00", "", "+९९९९"] {
            assert_eq!(parse_offset(bad), None);
        }
    }
}
