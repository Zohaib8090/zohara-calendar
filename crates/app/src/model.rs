//! Where things go on the page, worked out without any widgets.

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use zohara_calendar_client::{Instance, moment};

/// One thing that happens, on the clock of the person looking.
#[derive(Clone, Debug)]
pub struct Item {
    pub instance: Instance,
    /// Wall times here. Whole days run from midnight to midnight.
    pub start: DateTime,
    pub end: DateTime,
}

impl Item {
    pub fn new(instance: Instance, zone: &TimeZone) -> Self {
        let wall = |at: i64| zone.to_datetime(Timestamp::from_second(at).unwrap_or(Timestamp::MIN));
        let (mut start, mut end) = (wall(instance.starts_at), wall(instance.ends_at));
        if instance.all_day {
            // The dates are the dates, whatever the zone.
            let read = |text: &str| moment::read(text).map(|when| when.wall());
            (start, end) = (read(&instance.start).unwrap_or(start), read(&instance.end).unwrap_or(end));
        }
        Item { instance, start, end: end.max(start) }
    }

    pub fn first_day(&self) -> Date {
        self.start.date()
    }

    /// The last day it touches. Ending at midnight is not touching the day.
    pub fn last_day(&self) -> Date {
        let ends_at_midnight = self.end.time() == jiff::civil::Time::midnight();
        if ends_at_midnight && self.end > self.start {
            return self.end.date().yesterday().unwrap_or(self.end.date());
        }
        self.end.date()
    }

    /// Shown as a bar across days: whole days, and what lasts a day or more.
    pub fn is_bar(&self) -> bool {
        self.instance.all_day || self.start.duration_until(self.end).as_hours() >= 24
    }

    /// The last day it takes up on a page of days. A party that ends at one in
    /// the morning belongs to the evening before.
    fn last_shown(&self) -> Date {
        if self.is_bar() { self.last_day() } else { self.first_day() }
    }

    pub fn is_over(&self, now: DateTime) -> bool {
        if self.instance.all_day { self.last_day() < now.date() } else { self.end <= now && self.start < now }
    }
}

/// The first day of the week that `date` is in.
pub fn week_start(date: Date, first: Weekday) -> Date {
    date.checked_sub(i32::from(date.weekday().since(first)).days()).unwrap_or(date)
}

/// The weeks that show the whole month of `date`.
pub fn month_weeks(date: Date, first: Weekday) -> Vec<Date> {
    let last = date.last_of_month();
    let mut weeks = vec![week_start(date.first_of_month(), first)];
    while let Some(next) = weeks.last().and_then(|week| week.checked_add(7.days()).ok()).filter(|next| *next <= last) {
        weeks.push(next);
    }
    weeks
}

/// The number of the week, as calendars print it: that of its Thursday.
pub fn week_number(week: Date) -> i8 {
    let thursday = (0..7).filter_map(|n| week.checked_add(n.days()).ok()).find(|d| d.weekday() == Weekday::Thursday);
    thursday.unwrap_or(week).iso_week_date().week()
}

/// A piece of an item on one row of days.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub item: usize,
    pub column: usize,
    pub span: usize,
    pub lane: usize,
    /// It started before this row, or goes on after it.
    pub from_before: bool,
    pub goes_on: bool,
}

/// Lays items out on `days` days from `first`, each in the highest free lane.
/// Long ones come first, so that bars stay together on top.
pub fn lanes(items: &[Item], first: Date, days: usize) -> Vec<Piece> {
    let column = |date: Date| first.duration_until(date).as_hours().div_euclid(24);
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&at| {
        let item = &items[at];
        let length = column(item.last_shown()) - column(item.first_day());
        (column(item.first_day()).max(0), !item.is_bar(), -length, item.start, at)
    });
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let mut pieces = Vec::new();
    for at in order {
        let (from, to) = (column(items[at].first_day()), column(items[at].last_shown()));
        if to < 0 || from >= days as i64 {
            continue;
        }
        let (start, end) = (from.max(0) as usize, to.min(days as i64 - 1) as usize);
        let lane = taken.iter().position(|lane| !lane[start..=end].contains(&true)).unwrap_or_else(|| {
            taken.push(vec![false; days]);
            taken.len() - 1
        });
        taken[lane][start..=end].fill(true);
        pieces.push(Piece {
            item: at,
            column: start,
            span: end - start + 1,
            lane,
            from_before: from < 0,
            goes_on: to >= days as i64,
        });
    }
    pieces
}

/// How many items a day has in lanes that do not fit.
pub fn hidden(pieces: &[Piece], column: usize, lanes: usize) -> usize {
    pieces.iter().filter(|p| p.lane >= lanes && (p.column..p.column + p.span).contains(&column)).count()
}

/// A block in a day of hours. Everything is in minutes from midnight.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub item: usize,
    pub from: i32,
    pub to: i32,
    /// Its share of the width, from 0 to 1.
    pub left: f64,
    pub width: f64,
}

/// Shorter ones would be too small to read or to hit.
const SHORTEST: i32 = 20;

/// Lays out the timed items of one day, side by side where they overlap.
pub fn blocks(items: &[Item], day: Date) -> Vec<Block> {
    let minutes = |at: DateTime| {
        let from_midnight = day.to_datetime(jiff::civil::Time::midnight()).duration_until(at);
        from_midnight.as_mins().clamp(0, 1440) as i32
    };
    let mut found: Vec<Block> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.is_bar() && item.first_day() <= day && item.last_day() >= day)
        .map(|(at, item)| {
            let from = minutes(item.start).min(1440 - SHORTEST);
            Block { item: at, from, to: minutes(item.end).max(from + SHORTEST), left: 0.0, width: 1.0 }
        })
        .collect();
    found.sort_by_key(|block| (block.from, -block.to, block.item));
    // Blocks that touch each other, directly or through others, share columns.
    let mut start = 0;
    while start < found.len() {
        let (mut end, mut reach) = (start + 1, found[start].to);
        while end < found.len() && found[end].from < reach {
            reach = reach.max(found[end].to);
            end += 1;
        }
        let mut columns: Vec<i32> = Vec::new();
        let mut places = Vec::new();
        for block in &found[start..end] {
            let column = columns.iter().position(|free| *free <= block.from).unwrap_or_else(|| {
                columns.push(0);
                columns.len() - 1
            });
            columns[column] = block.to;
            places.push(column);
        }
        let count = columns.len();
        for (nth, column) in places.iter().enumerate() {
            // Grow into the columns on the right that are free all along.
            let (from, to) = (found[start + nth].from, found[start + nth].to);
            let blocked = |c: usize| {
                let others = places.iter().enumerate().filter(|(_, other)| **other == c);
                others.map(|(n, _)| &found[start + n]).any(|b| b.from < to && b.to > from)
            };
            let span = 1 + (column + 1..count).take_while(|c| !blocked(*c)).count();
            found[start + nth].left = *column as f64 / count as f64;
            found[start + nth].width = span as f64 / count as f64;
        }
        start = end;
    }
    found
}

/// Rounds to a quarter of an hour, as dragging does.
pub fn snap(minutes: f64) -> i32 {
    ((minutes / 15.0).round() as i32 * 15).clamp(0, 1440)
}

/// The wall time `minutes` after the midnight that starts `day`.
pub fn at_minute(day: Date, minutes: i32) -> DateTime {
    let midnight = day.to_datetime(jiff::civil::Time::midnight());
    midnight.checked_add(minutes.minutes()).unwrap_or(midnight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn item(start: &str, end: &str) -> Item {
        let all_day = !start.contains('T');
        let zone = TimeZone::get("Asia/Karachi").unwrap();
        let at = |text: &str| {
            let wall = moment::read(text).unwrap().wall();
            zone.to_timestamp(wall).unwrap().as_second()
        };
        let instance = Instance {
            id: String::new(),
            occurrence: String::new(),
            calendar: String::new(),
            revision: 0,
            title: String::new(),
            place: String::new(),
            color: String::new(),
            starts_at: at(start),
            ends_at: at(end),
            start: start.into(),
            end: end.into(),
            all_day,
            repeats: false,
            reminds: false,
            status: String::new(),
            busy: true,
            read_only: false,
            background: false,
        };
        Item::new(instance, &zone)
    }

    fn timed(day: &str, from: &str, to: &str) -> Item {
        item(&format!("{day}T{from}:00"), &format!("{day}T{to}:00"))
    }

    #[test]
    fn months_take_the_weeks_they_need() {
        // February 2027 begins on a Monday and has 28 days.
        assert_eq!(month_weeks(date(2027, 2, 10), Weekday::Monday).len(), 4);
        assert_eq!(month_weeks(date(2027, 2, 10), Weekday::Sunday).len(), 5);
        assert_eq!(month_weeks(date(2026, 8, 10), Weekday::Monday).len(), 6);
        assert_eq!(month_weeks(date(2026, 12, 25), Weekday::Monday)[0], date(2026, 11, 30));
        assert_eq!(week_start(date(2026, 12, 25), Weekday::Saturday), date(2026, 12, 19));
    }

    #[test]
    fn week_numbers_change_with_the_year() {
        assert_eq!(week_number(date(2026, 12, 28)), 53);
        assert_eq!(week_number(date(2027, 1, 4)), 1);
        assert_eq!(week_number(date(2026, 12, 27)), 53);
    }

    #[test]
    fn an_all_day_event_ends_on_its_last_day() {
        let trip = item("2026-12-28", "2026-12-31");
        assert_eq!((trip.first_day(), trip.last_day()), (date(2026, 12, 28), date(2026, 12, 30)));
        let party = item("2026-12-31T20:00:00", "2027-01-01T01:00:00");
        assert!(!party.is_bar());
        let to_midnight = item("2026-12-31T20:00:00", "2027-01-01T00:00:00");
        assert_eq!(to_midnight.last_day(), date(2026, 12, 31));
    }

    #[test]
    fn bars_stay_on_top_and_never_cross() {
        let items = [
            timed("2026-12-29", "09:00", "10:00"),
            item("2026-12-28", "2026-12-31"),
            item("2026-12-30", "2027-01-08"),
            item("2026-12-01", "2026-12-29"),
        ];
        let found = lanes(&items, date(2026, 12, 28), 7);
        let place = |at: usize| {
            let p = found.iter().find(|p| p.item == at).unwrap();
            (p.column, p.span, p.lane, p.from_before, p.goes_on)
        };
        assert_eq!(place(1), (0, 3, 1, false, false));
        assert_eq!(place(3), (0, 1, 0, true, false));
        assert_eq!(place(0), (1, 1, 0, false, false));
        assert_eq!(place(2), (2, 5, 0, false, true));
        assert_eq!((hidden(&found, 0, 1), hidden(&found, 2, 1), hidden(&found, 2, 2)), (1, 1, 0));
    }

    #[test]
    fn overlapping_events_share_the_width() {
        let day = "2027-01-05";
        let items = [
            timed(day, "09:00", "11:00"),
            timed(day, "09:30", "10:00"),
            timed(day, "10:00", "10:30"),
            timed(day, "12:00", "12:05"),
            item("2027-01-04T23:00:00", "2027-01-05T01:00:00"),
        ];
        let found = blocks(&items, date(2027, 1, 5));
        let of = |at: usize| found.iter().find(|b| b.item == at).unwrap();
        assert_eq!((of(0).left, of(0).width), (0.0, 0.5));
        assert_eq!((of(1).left, of(2).left), (0.5, 0.5));
        assert_eq!((of(3).width, of(3).to - of(3).from), (1.0, SHORTEST));
        assert_eq!((of(4).from, of(4).to), (0, 60));
    }

    #[test]
    fn blocks_never_overlap_and_never_leave_the_day() {
        // Many shapes, from a simple generator.
        let mut seed = 7u32;
        let mut next = |most: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % most
        };
        for _ in 0..200 {
            let items: Vec<Item> = (0..12)
                .map(|_| {
                    let from = next(1430);
                    let to = (from + next(300)).min(1439);
                    let clock = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
                    timed("2027-01-05", &clock(from), &clock(to))
                })
                .collect();
            let found = blocks(&items, date(2027, 1, 5));
            assert_eq!(found.len(), 12);
            for (n, a) in found.iter().enumerate() {
                assert!(a.from >= 0 && a.to <= 1440 && a.left >= 0.0 && a.left + a.width <= 1.000_1);
                for b in &found[n + 1..] {
                    let apart_in_time = a.to <= b.from || b.to <= a.from;
                    let apart = a.left + a.width <= b.left + 1e-9 || b.left + b.width <= a.left + 1e-9;
                    assert!(apart_in_time || apart, "{a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn dragging_snaps_to_quarters() {
        assert_eq!([snap(7.0), snap(8.0), snap(-50.0), snap(5000.0)], [0, 15, 0, 1440]);
        assert_eq!(at_minute(date(2026, 12, 31), 1440), date(2027, 1, 1).to_datetime(jiff::civil::Time::midnight()));
    }
}
