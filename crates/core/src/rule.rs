//! How an event repeats.
//!
//! The rule is stored, never the list of dates it makes. Dates are worked out
//! on the wall clock for the stretch of time being asked about: a rule that
//! never ends costs nothing until somebody looks.

use std::fmt;
use std::ops::ControlFlow;

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

use crate::time::{When, Zone, format_date, format_wall, instant_in};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// When a rule stops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleEnd {
    Never,
    /// This many occurrences in all, the first one included.
    After(u32),
    /// The last day it may happen on.
    OnDate(Date),
    /// The last wall time it may happen at, for an event with no zone.
    AtWall(DateTime),
    /// The last instant it may happen at, for an event in a zone.
    At(Timestamp),
}

/// A weekday, with a position when it is "the third Thursday" (3) or "the
/// last Friday" (-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeekdayNumber {
    pub position: Option<i8>,
    pub weekday: Weekday,
}

impl WeekdayNumber {
    pub fn every(weekday: Weekday) -> Self {
        WeekdayNumber { position: None, weekday }
    }

    pub fn nth(position: i8, weekday: Weekday) -> Self {
        WeekdayNumber { position: Some(position), weekday }
    }
}

/// A repeat rule. Empty lists mean "as the first occurrence is".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub frequency: Frequency,
    /// Every how many days, weeks, months or years.
    pub interval: u32,
    pub end: RuleEnd,
    pub months: Vec<u8>,
    pub weeks_of_year: Vec<i8>,
    pub days_of_year: Vec<i16>,
    /// 31 is the 31st; -1 is the last day of the month.
    pub days_of_month: Vec<i8>,
    pub weekdays: Vec<WeekdayNumber>,
    pub hours: Vec<i8>,
    pub minutes: Vec<i8>,
    pub seconds: Vec<i8>,
    /// Which of the matches inside one period to keep; -1 is the last.
    pub positions: Vec<i32>,
    pub week_start: Weekday,
}

/// Why a rule in a file cannot be followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleError {
    /// Not a repeat rule at all.
    Malformed,
    /// It repeats several times a day by the hour, minute or second.
    TooOften,
    /// It repeats by another calendar, such as the Hebrew one.
    OtherCalendar,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RuleError::Malformed => "the repeat rule is not valid",
            RuleError::TooOften => "it repeats more often than daily",
            RuleError::OtherCalendar => "it repeats by a calendar that is not supported",
        })
    }
}

impl std::error::Error for RuleError {}

/// How much work a question may cost. A hostile file can describe a rule that
/// matches nothing for ten thousand years; this is what stops it.
#[derive(Clone, Debug)]
pub struct Budget {
    left: u64,
}

/// Something that is found costs more than something that is passed by: it
/// takes up memory as well.
const STEPS_PER_RESULT: u64 = 8;

impl Budget {
    pub fn new(steps: u64) -> Self {
        Budget { left: steps }
    }

    pub fn is_spent(&self) -> bool {
        self.left == 0
    }

    pub(crate) fn left(&self) -> u64 {
        self.left
    }

    fn spend(&mut self, steps: u64) -> ControlFlow<()> {
        self.left = self.left.saturating_sub(steps);
        if self.left == 0 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    }
}

/// The most times on one day that a rule may ask for.
const MAX_TIMES_A_DAY: usize = 1440;

impl Rule {
    pub fn every(interval: u32, frequency: Frequency) -> Self {
        Rule {
            frequency,
            interval: interval.max(1),
            end: RuleEnd::Never,
            months: Vec::new(),
            weeks_of_year: Vec::new(),
            days_of_year: Vec::new(),
            days_of_month: Vec::new(),
            weekdays: Vec::new(),
            hours: Vec::new(),
            minutes: Vec::new(),
            seconds: Vec::new(),
            positions: Vec::new(),
            week_start: Weekday::Monday,
        }
    }

    pub fn daily() -> Self {
        Rule::every(1, Frequency::Daily)
    }

    pub fn weekly_on(weekdays: impl IntoIterator<Item = Weekday>) -> Self {
        let weekdays = weekdays.into_iter().map(WeekdayNumber::every).collect();
        Rule { weekdays, ..Rule::every(1, Frequency::Weekly) }
    }

    pub fn monthly_on_day(day: i8) -> Self {
        Rule { days_of_month: vec![day], ..Rule::every(1, Frequency::Monthly) }
    }

    pub fn monthly_on_nth(position: i8, weekday: Weekday) -> Self {
        Rule { weekdays: vec![WeekdayNumber::nth(position, weekday)], ..Rule::every(1, Frequency::Monthly) }
    }

    pub fn yearly() -> Self {
        Rule::every(1, Frequency::Yearly)
    }

    pub fn ending(self, end: RuleEnd) -> Self {
        Rule { end, ..self }
    }

    /// Reads `FREQ=WEEKLY;BYDAY=MO,WE`.
    pub fn parse(text: &str) -> Result<Self, RuleError> {
        use RuleError::Malformed;
        let mut rule = Rule::every(1, Frequency::Daily);
        let mut frequency = None;
        for part in text.trim().trim_end_matches(';').split(';') {
            let (key, value) = part.split_once('=').ok_or(Malformed)?;
            let value = value.trim();
            match key.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    frequency = Some(match value.to_ascii_uppercase().as_str() {
                        "DAILY" => Frequency::Daily,
                        "WEEKLY" => Frequency::Weekly,
                        "MONTHLY" => Frequency::Monthly,
                        "YEARLY" => Frequency::Yearly,
                        "HOURLY" | "MINUTELY" | "SECONDLY" => return Err(RuleError::TooOften),
                        _ => return Err(Malformed),
                    });
                }
                "INTERVAL" => rule.interval = value.parse().ok().filter(|n| *n > 0).ok_or(Malformed)?,
                // Asking for both ends is not allowed; whichever is last wins.
                "COUNT" => {
                    rule.end = RuleEnd::After(value.parse().ok().filter(|n| *n > 0).ok_or(Malformed)?);
                }
                "UNTIL" => {
                    rule.end = match When::parse(value, None).ok_or(Malformed)? {
                        When::Date(date) => RuleEnd::OnDate(date),
                        When::Floating(wall) => RuleEnd::AtWall(wall),
                        When::Zoned(wall, zone) => RuleEnd::At(zone.instant(wall).ok_or(Malformed)?),
                    };
                }
                "WKST" => rule.week_start = weekday(value).ok_or(Malformed)?,
                "BYDAY" => rule.weekdays = list(value, weekday_number)?,
                "BYMONTH" => rule.months = numbers(value, 1..=12, false)?,
                "BYMONTHDAY" => rule.days_of_month = numbers(value, 1..=31, true)?,
                "BYYEARDAY" => rule.days_of_year = numbers(value, 1..=366, true)?,
                "BYWEEKNO" => rule.weeks_of_year = numbers(value, 1..=53, true)?,
                "BYSETPOS" => rule.positions = numbers(value, 1..=366, true)?,
                "BYHOUR" => rule.hours = numbers(value, 0..=23, false)?,
                "BYMINUTE" => rule.minutes = numbers(value, 0..=59, false)?,
                // A leap second is read as the last second of its minute.
                "BYSECOND" => {
                    rule.seconds = numbers(value, 0..=60, false)?.into_iter().map(|s: i8| s.min(59)).collect();
                    rule.seconds.dedup();
                }
                "RSCALE" if value.eq_ignore_ascii_case("GREGORIAN") => {}
                "RSCALE" => return Err(RuleError::OtherCalendar),
                "SKIP" if value.eq_ignore_ascii_case("OMIT") => {}
                "SKIP" => return Err(RuleError::OtherCalendar),
                // Vendors add their own parts; the original line keeps them.
                key if key.starts_with("X-") => {}
                _ => return Err(Malformed),
            }
        }
        rule.frequency = frequency.ok_or(Malformed)?;
        rule.check()?;
        Ok(rule)
    }

    /// The combinations that the standard forbids because they mean nothing.
    fn check(&self) -> Result<(), RuleError> {
        use Frequency::{Daily, Monthly, Weekly, Yearly};
        let positioned = self.weekdays.iter().any(|w| w.position.is_some());
        let times = [&self.hours, &self.minutes, &self.seconds].iter().map(|l| l.len().max(1)).product::<usize>();
        let no_by = self.months.is_empty()
            && self.weeks_of_year.is_empty()
            && self.days_of_year.is_empty()
            && self.days_of_month.is_empty()
            && self.weekdays.is_empty()
            && self.hours.is_empty()
            && self.minutes.is_empty()
            && self.seconds.is_empty();
        let wrong = match self.frequency {
            Daily => positioned || !self.days_of_year.is_empty(),
            Weekly => positioned || !self.days_of_year.is_empty() || !self.days_of_month.is_empty(),
            Monthly => !self.days_of_year.is_empty(),
            Yearly => positioned && !self.weeks_of_year.is_empty(),
        };
        if wrong
            || self.interval == 0
            || self.frequency != Yearly && !self.weeks_of_year.is_empty()
            || !self.positions.is_empty() && no_by
        {
            return Err(RuleError::Malformed);
        }
        if times > MAX_TIMES_A_DAY { Err(RuleError::TooOften) } else { Ok(()) }
    }

    /// Visits, in order, the wall times this rule makes between `from` and
    /// `to`, both included, for an event that starts at `start`.
    ///
    /// The start itself always counts as the first occurrence, even when the
    /// rule would not have picked that day. The end of a rule by count is not
    /// looked at here; see [`Rule::last_by_count`].
    pub(crate) fn walk(
        &self,
        start: DateTime,
        whole_days: bool,
        from: DateTime,
        to: DateTime,
        budget: &mut Budget,
        visit: &mut dyn FnMut(DateTime) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        if start > to {
            return ControlFlow::Continue(());
        }
        if start >= from {
            visit(start)?;
        }
        let shape = Shape::new(self, start, whole_days);
        let mut period = self.period_near(start.date(), from.date());
        let (mut days, mut found) = (Vec::new(), Vec::new());
        loop {
            budget.spend(1)?;
            let Some(first_day) = self.period_start(start.date(), period) else {
                return ControlFlow::Continue(());
            };
            if first_day > to.date() {
                return ControlFlow::Continue(());
            }
            days.clear();
            budget.spend(self.days_in(&shape, first_day, &mut days))?;
            budget.spend((days.len() * shape.times.len()) as u64)?;
            let mut emit = |wall: DateTime| {
                if wall <= start || wall < from || wall > to {
                    return ControlFlow::Continue(());
                }
                budget.spend(STEPS_PER_RESULT)?;
                visit(wall)
            };
            if self.positions.is_empty() {
                for day in &days {
                    for time in &shape.times {
                        emit(day.to_datetime(*time))?;
                    }
                }
            } else {
                found.clear();
                found.extend(self.positions.iter().filter_map(|&position| {
                    let total = (days.len() * shape.times.len()) as i64;
                    let at = i64::from(position) + if position > 0 { -1 } else { total };
                    let at = usize::try_from(at).ok().filter(|at| (*at as i64) < total)?;
                    Some(days[at / shape.times.len()].to_datetime(shape.times[at % shape.times.len()]))
                }));
                found.sort_unstable();
                found.dedup();
                for wall in &found {
                    emit(*wall)?;
                }
            }
            period += 1;
        }
    }

    /// For a rule that ends after a number of occurrences, the last of them.
    /// `None` when the count is not reached within the budget or the calendar.
    pub(crate) fn last_by_count(
        &self,
        start: DateTime,
        whole_days: bool,
        count: u32,
        budget: &mut Budget,
    ) -> Option<DateTime> {
        let mut left = count;
        let mut last = None;
        let _ = self.walk(start, whole_days, start, DateTime::MAX, budget, &mut |wall| {
            last = Some(wall);
            left -= 1;
            if left == 0 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        if left == 0 { last } else { None }
    }

    /// Whether the rule's own end still allows an occurrence at `wall`. A rule
    /// that ends by count always says yes.
    pub(crate) fn allows(&self, wall: DateTime, zone: &TimeZone, zoned: bool) -> bool {
        match &self.end {
            RuleEnd::Never | RuleEnd::After(_) => true,
            RuleEnd::OnDate(date) => wall.date() <= *date,
            RuleEnd::AtWall(until) => wall <= *until,
            // An event with no zone cannot be compared with an instant. Such
            // files write its own wall time and add a "Z".
            RuleEnd::At(until) if !zoned => wall <= TimeZone::UTC.to_datetime(*until),
            RuleEnd::At(until) => instant_in(zone, wall).is_some_and(|instant| instant <= *until),
        }
    }

    /// The wall time after which nothing can happen, a little on the late side.
    pub(crate) fn latest(&self) -> Option<DateTime> {
        let day_after = |date: Date| Some(date.checked_add(2.days()).ok()?.to_datetime(Time::midnight()));
        match &self.end {
            RuleEnd::Never | RuleEnd::After(_) => None,
            RuleEnd::OnDate(date) => day_after(*date),
            RuleEnd::AtWall(wall) => day_after(wall.date()),
            RuleEnd::At(instant) => day_after(TimeZone::UTC.to_datetime(*instant).date()),
        }
    }

    fn period_start(&self, start: Date, period: i64) -> Option<Date> {
        let step = period.checked_mul(self.interval.into())?;
        match self.frequency {
            Frequency::Daily => add_days(start, step),
            Frequency::Weekly => add_days(self.week_of(start)?, step.checked_mul(7)?),
            Frequency::Monthly => {
                let months = (i64::from(start.year()) * 12 + i64::from(start.month()) - 1).checked_add(step)?;
                Date::new(i16::try_from(months.div_euclid(12)).ok()?, months.rem_euclid(12) as i8 + 1, 1).ok()
            }
            Frequency::Yearly => Date::new(i16::try_from(i64::from(start.year()).checked_add(step)?).ok()?, 1, 1).ok(),
        }
    }

    /// A period at or a little before the one `target` is in, so that looking
    /// at next year does not mean walking through every week until then.
    fn period_near(&self, start: Date, target: Date) -> i64 {
        if target <= start {
            return 0;
        }
        let units = match self.frequency {
            Frequency::Daily => days_between(start, target),
            Frequency::Weekly => days_between(start, target) / 7,
            Frequency::Monthly => {
                (i64::from(target.year()) - i64::from(start.year())) * 12 + i64::from(target.month())
                    - i64::from(start.month())
            }
            Frequency::Yearly => i64::from(target.year()) - i64::from(start.year()),
        };
        (units / i64::from(self.interval) - 1).max(0)
    }

    fn week_of(&self, date: Date) -> Option<Date> {
        date.checked_sub(i32::from(date.weekday().since(self.week_start)).days()).ok()
    }

    /// Collects the matching days of the period that begins on `first`, and
    /// says how many days it looked at.
    fn days_in(&self, shape: &Shape, first: Date, out: &mut Vec<Date>) -> u64 {
        let mut look = |from: Date, count: i32| {
            let mut day = from;
            for left in (0..count).rev() {
                if self.matches(shape, day) {
                    out.push(day);
                }
                match day.tomorrow() {
                    Ok(next) if left > 0 => day = next,
                    _ => break,
                }
            }
            count as u64
        };
        match self.frequency {
            Frequency::Daily => look(first, 1),
            Frequency::Weekly => look(first, 7),
            Frequency::Monthly => look(first, first.days_in_month().into()),
            Frequency::Yearly if shape.months.is_empty() => look(first, first.days_in_year().into()),
            Frequency::Yearly => shape
                .months
                .iter()
                .filter_map(|&month| Date::new(first.year(), month as i8, 1).ok())
                .map(|month| look(month, month.days_in_month().into()))
                .sum(),
        }
    }

    fn matches(&self, shape: &Shape, day: Date) -> bool {
        let from_end = |at: i16, length: i16| at - length - 1;
        if !shape.months.is_empty() && !shape.months.contains(&(day.month() as u8)) {
            return false;
        }
        if !shape.days_of_month.is_empty() {
            let (at, length) = (day.day(), day.days_in_month());
            if !shape.days_of_month.iter().any(|&d| d == at || d == at - length - 1) {
                return false;
            }
        }
        if !self.days_of_year.is_empty() {
            let (at, length) = (day.day_of_year(), day.days_in_year());
            if !self.days_of_year.iter().any(|&d| d == at || d == from_end(at, length)) {
                return false;
            }
        }
        if !shape.weekdays.is_empty() && !shape.weekdays.iter().any(|w| self.weekday_matches(shape, *w, day)) {
            return false;
        }
        self.weeks_of_year.is_empty()
            || self
                .week_number(day)
                .is_some_and(|(at, length)| self.weeks_of_year.iter().any(|&w| w == at || w == at - length - 1))
    }

    fn weekday_matches(&self, shape: &Shape, wanted: WeekdayNumber, day: Date) -> bool {
        if wanted.weekday != day.weekday() {
            return false;
        }
        let Some(position) = wanted.position else { return true };
        // "The third Thursday" counts within the month, or within the year
        // for a yearly rule that names no month.
        let (at, length) = if self.frequency == Frequency::Yearly && shape.months.is_empty() {
            (day.day_of_year(), day.days_in_year())
        } else {
            (day.day().into(), day.days_in_month().into())
        };
        let position = i16::from(position);
        position == (at - 1) / 7 + 1 || position == -((length - at) / 7 + 1)
    }

    /// The number of the week `day` is in, and how many weeks that year has.
    /// Week 1 is the first with at least four days in the year.
    fn week_number(&self, day: Date) -> Option<(i8, i8)> {
        let week = self.week_of(day)?;
        // The year of a week is the year most of its days are in.
        let year = week.checked_add(3.days()).ok()?.year();
        let first = |year| self.week_of(Date::new(year, 1, 4).ok()?);
        let (this, next) = (first(year)?, first(year.checked_add(1)?)?);
        Some(((days_between(this, week) / 7 + 1) as i8, (days_between(this, next) / 7) as i8))
    }

    /// Follows the first occurrence when a person drags a whole series to
    /// another day: "every Monday" becomes "every Tuesday", "the 5th" becomes
    /// "the 6th" and "the third Thursday" becomes "the third Friday".
    pub(crate) fn follow(&mut self, old: Date, new: Date) {
        if old == new {
            return;
        }
        let shift = days_between(old, new).rem_euclid(7);
        let positioned = self.weekdays.iter().any(|w| w.position.is_some());
        if let ([only], true) = (self.weekdays.as_mut_slice(), positioned) {
            if only.weekday == old.weekday() {
                let was_last = only.position.is_some_and(|p| p < 0);
                let is_last = new.day() + 7 > new.days_in_month();
                let position = if was_last && is_last { -1 } else { (new.day() - 1) / 7 + 1 };
                // A position inside the whole year cannot be read off a month.
                if self.frequency == Frequency::Monthly || !self.months.is_empty() {
                    *only = WeekdayNumber::nth(position, new.weekday());
                }
            }
        } else if !positioned && self.positions.is_empty() && self.frequency == Frequency::Weekly {
            for weekday in &mut self.weekdays {
                weekday.weekday = weekday.weekday.wrapping_add(shift as i32);
            }
        }
        if let [day] = self.days_of_month.as_mut_slice() {
            if *day == old.day() {
                *day = new.day();
            } else if *day == old.day() - old.days_in_month() - 1 {
                *day = if new == new.last_of_month() { -1 } else { new.day() };
            }
        }
        if let [month] = self.months.as_mut_slice()
            && *month == old.month() as u8
        {
            *month = new.month() as u8;
        }
    }
}

/// The rule with the gaps filled in from the first occurrence.
struct Shape {
    months: Vec<u8>,
    days_of_month: Vec<i8>,
    weekdays: Vec<WeekdayNumber>,
    times: Vec<Time>,
}

impl Shape {
    fn new(rule: &Rule, start: DateTime, whole_days: bool) -> Self {
        let mut months = rule.months.clone();
        months.sort_unstable();
        months.dedup();
        let mut shape = Shape {
            months,
            days_of_month: rule.days_of_month.clone(),
            weekdays: rule.weekdays.clone(),
            times: Vec::new(),
        };
        let picks_days = !rule.days_of_month.is_empty() || !rule.weekdays.is_empty() || !rule.days_of_year.is_empty();
        match rule.frequency {
            _ if picks_days => {}
            Frequency::Daily => {}
            Frequency::Weekly => shape.weekdays = vec![WeekdayNumber::every(start.weekday())],
            Frequency::Monthly => shape.days_of_month = vec![start.day()],
            Frequency::Yearly if !rule.weeks_of_year.is_empty() => {
                shape.weekdays = vec![WeekdayNumber::every(start.weekday())];
            }
            Frequency::Yearly => {
                shape.days_of_month = vec![start.day()];
                if shape.months.is_empty() {
                    shape.months = vec![start.month() as u8];
                }
            }
        }
        if whole_days {
            shape.times.push(Time::midnight());
            return shape;
        }
        let or = |list: &[i8], one: i8| if list.is_empty() { vec![one] } else { list.to_vec() };
        for hour in or(&rule.hours, start.hour()) {
            for minute in or(&rule.minutes, start.minute()) {
                for second in or(&rule.seconds, start.second()) {
                    shape.times.extend(Time::new(hour, minute, second, 0));
                }
            }
        }
        shape.times.sort_unstable();
        shape.times.dedup();
        shape
    }
}

/// Unlike a span of days, this takes any number without complaint.
fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add(SignedDuration::try_from_hours(days.checked_mul(24)?)?).ok()
}

fn days_between(from: Date, to: Date) -> i64 {
    from.duration_until(to).as_hours() / 24
}

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("MO", Weekday::Monday),
    ("TU", Weekday::Tuesday),
    ("WE", Weekday::Wednesday),
    ("TH", Weekday::Thursday),
    ("FR", Weekday::Friday),
    ("SA", Weekday::Saturday),
    ("SU", Weekday::Sunday),
];

fn weekday(text: &str) -> Option<Weekday> {
    WEEKDAYS.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)).map(|(_, day)| *day)
}

fn weekday_name(day: Weekday) -> &'static str {
    WEEKDAYS[day.to_monday_zero_offset() as usize].0
}

fn weekday_number(text: &str) -> Option<WeekdayNumber> {
    let split = text.len().checked_sub(2).filter(|at| text.is_char_boundary(*at))?;
    let (number, name) = text.split_at(split);
    let position = match number {
        "" => None,
        number => Some(number.parse::<i8>().ok().filter(|n| (1..=53).contains(&n.unsigned_abs()))?),
    };
    Some(WeekdayNumber { position, weekday: weekday(name)? })
}

fn list<T>(value: &str, read: impl Fn(&str) -> Option<T>) -> Result<Vec<T>, RuleError> {
    let list: Option<Vec<T>> = value.split(',').map(|part| read(part.trim())).collect();
    // No list can be longer than the days of a leap year, both ways round.
    list.filter(|l| l.len() <= 732).ok_or(RuleError::Malformed)
}

fn numbers<T>(value: &str, range: std::ops::RangeInclusive<i32>, negative: bool) -> Result<Vec<T>, RuleError>
where
    T: TryFrom<i32> + Ord,
{
    let mut numbers = list(value, |part| {
        let number: i32 = part.parse().ok()?;
        let size = if negative { number.checked_abs()? } else { number };
        if range.contains(&size) { T::try_from(number).ok() } else { None }
    })?;
    numbers.sort_unstable();
    numbers.dedup();
    Ok(numbers)
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn part<T: fmt::Display>(f: &mut fmt::Formatter<'_>, name: &str, list: &[T]) -> fmt::Result {
            for (at, item) in list.iter().enumerate() {
                if at == 0 { write!(f, ";{name}={item}")? } else { write!(f, ",{item}")? }
            }
            Ok(())
        }
        f.write_str(match self.frequency {
            Frequency::Daily => "FREQ=DAILY",
            Frequency::Weekly => "FREQ=WEEKLY",
            Frequency::Monthly => "FREQ=MONTHLY",
            Frequency::Yearly => "FREQ=YEARLY",
        })?;
        if self.interval != 1 {
            write!(f, ";INTERVAL={}", self.interval)?;
        }
        match &self.end {
            RuleEnd::Never => {}
            RuleEnd::After(count) => write!(f, ";COUNT={count}")?,
            RuleEnd::OnDate(date) => write!(f, ";UNTIL={}", format_date(*date))?,
            RuleEnd::AtWall(wall) => write!(f, ";UNTIL={}", format_wall(*wall))?,
            RuleEnd::At(at) => write!(f, ";UNTIL={}Z", format_wall(Zone::utc().wall(*at)))?,
        }
        part(f, "BYMONTH", &self.months)?;
        part(f, "BYWEEKNO", &self.weeks_of_year)?;
        part(f, "BYYEARDAY", &self.days_of_year)?;
        part(f, "BYMONTHDAY", &self.days_of_month)?;
        let weekdays: Vec<String> = self
            .weekdays
            .iter()
            .map(|w| format!("{}{}", w.position.map(|p| p.to_string()).unwrap_or_default(), weekday_name(w.weekday)))
            .collect();
        part(f, "BYDAY", &weekdays)?;
        part(f, "BYHOUR", &self.hours)?;
        part(f, "BYMINUTE", &self.minutes)?;
        part(f, "BYSECOND", &self.seconds)?;
        part(f, "BYSETPOS", &self.positions)?;
        if self.week_start != Weekday::Monday {
            write!(f, ";WKST={}", weekday_name(self.week_start))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    /// The first `count` days of a rule that starts on `start`.
    fn days(rule: &str, start: Date, count: usize) -> Vec<String> {
        let rule = Rule::parse(rule).unwrap();
        let mut found = Vec::new();
        let _ = rule.walk(
            start.to_datetime(Time::midnight()),
            true,
            DateTime::MIN,
            DateTime::MAX,
            &mut Budget::new(1_000_000),
            &mut |wall| {
                found.push(wall.date().to_string());
                if found.len() == count { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
            },
        );
        found
    }

    #[test]
    fn the_last_day_of_every_month() {
        assert_eq!(
            days("FREQ=MONTHLY;BYMONTHDAY=-1", date(2028, 1, 31), 5),
            ["2028-01-31", "2028-02-29", "2028-03-31", "2028-04-30", "2028-05-31"]
        );
    }

    #[test]
    fn the_31st_skips_short_months() {
        assert_eq!(
            days("FREQ=MONTHLY", date(2026, 1, 31), 4),
            ["2026-01-31", "2026-03-31", "2026-05-31", "2026-07-31"]
        );
    }

    #[test]
    fn a_leap_day_birthday() {
        assert_eq!(days("FREQ=YEARLY", date(2024, 2, 29), 3), ["2024-02-29", "2028-02-29", "2032-02-29"]);
        // 2100 is not a leap year.
        assert_eq!(days("FREQ=YEARLY", date(2096, 2, 29), 2), ["2096-02-29", "2104-02-29"]);
    }

    #[test]
    fn the_third_thursday_and_the_last_friday() {
        assert_eq!(days("FREQ=MONTHLY;BYDAY=3TH", date(2026, 1, 15), 3), ["2026-01-15", "2026-02-19", "2026-03-19"]);
        assert_eq!(days("FREQ=MONTHLY;BYDAY=-1FR", date(2026, 1, 30), 3), ["2026-01-30", "2026-02-27", "2026-03-27"]);
    }

    #[test]
    fn the_last_working_day_of_the_month() {
        assert_eq!(
            days("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1", date(2026, 1, 30), 5),
            ["2026-01-30", "2026-02-27", "2026-03-31", "2026-04-30", "2026-05-29"]
        );
    }

    #[test]
    fn the_first_day_of_the_week_changes_every_second_week() {
        // The example from the standard, where only WKST differs.
        let start = date(1997, 8, 5);
        let rule = "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,SU;WKST=";
        assert_eq!(days(&format!("{rule}MO"), start, 4), ["1997-08-05", "1997-08-10", "1997-08-19", "1997-08-24"]);
        assert_eq!(days(&format!("{rule}SU"), start, 4), ["1997-08-05", "1997-08-17", "1997-08-19", "1997-08-31"]);
    }

    #[test]
    fn a_week_number_with_no_weekday_keeps_the_weekday_of_the_start() {
        assert_eq!(days("FREQ=YEARLY;BYWEEKNO=20", date(1997, 5, 12), 3), ["1997-05-12", "1998-05-11", "1999-05-17"]);
    }

    #[test]
    fn a_start_the_rule_would_not_pick_still_counts() {
        assert_eq!(days("FREQ=WEEKLY;BYDAY=MO", date(2026, 1, 1), 3), ["2026-01-01", "2026-01-05", "2026-01-12"]);
    }

    #[test]
    fn a_rule_that_never_matches_gives_up() {
        let rule = Rule::parse("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30").unwrap();
        let mut budget = Budget::new(10_000);
        let start = date(2026, 1, 1).to_datetime(Time::midnight());
        assert_eq!(rule.last_by_count(start, true, 5, &mut budget), None);
        assert!(budget.is_spent());
    }

    #[test]
    fn writes_back_what_it_reads() {
        for text in [
            "FREQ=DAILY",
            "FREQ=WEEKLY;INTERVAL=2;COUNT=10;BYDAY=MO,WE;WKST=SU",
            "FREQ=MONTHLY;UNTIL=20270101T040000Z;BYDAY=-1FR",
            "FREQ=YEARLY;UNTIL=20300101;BYMONTH=1,6;BYMONTHDAY=-1,15",
            "FREQ=DAILY;UNTIL=20300101T090000;BYHOUR=9,15;BYMINUTE=0,30;BYSECOND=0;BYSETPOS=1,-1",
        ] {
            let rule = Rule::parse(text).unwrap();
            assert_eq!(Rule::parse(&rule.to_string()), Ok(rule), "{text}");
        }
    }

    #[test]
    fn refuses_rules_that_mean_nothing() {
        for bad in [
            "",
            "FREQ",
            "BYDAY=MO",
            "FREQ=SOMETIMES",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;COUNT=0",
            "FREQ=DAILY;COUNT=-1",
            "FREQ=DAILY;UNTIL=soon",
            "FREQ=WEEKLY;BYDAY=3MO",
            "FREQ=WEEKLY;BYMONTHDAY=3",
            "FREQ=MONTHLY;BYWEEKNO=3",
            "FREQ=MONTHLY;BYMONTHDAY=0",
            "FREQ=MONTHLY;BYMONTHDAY=32",
            "FREQ=MONTHLY;BYDAY=ہفتہ",
            "FREQ=DAILY;BYSETPOS=1",
            "FREQ=YEARLY;BYMONTHDAY=-2147483648",
        ] {
            assert_eq!(Rule::parse(bad), Err(RuleError::Malformed), "{bad}");
        }
        assert_eq!(Rule::parse("FREQ=SECONDLY"), Err(RuleError::TooOften));
        assert_eq!(Rule::parse("RSCALE=HEBREW;FREQ=YEARLY"), Err(RuleError::OtherCalendar));
    }

    #[test]
    fn a_moved_series_takes_its_rule_along() {
        let follow = |rule: &str, old, new| {
            let mut rule = Rule::parse(rule).unwrap();
            rule.follow(old, new);
            rule.to_string()
        };
        assert_eq!(follow("FREQ=WEEKLY;BYDAY=MO,WE", date(2026, 1, 5), date(2026, 1, 6)), "FREQ=WEEKLY;BYDAY=TU,TH");
        assert_eq!(follow("FREQ=WEEKLY;BYDAY=MO", date(2026, 1, 5), date(2026, 1, 4)), "FREQ=WEEKLY;BYDAY=SU");
        assert_eq!(
            follow("FREQ=MONTHLY;BYMONTHDAY=5", date(2026, 1, 5), date(2026, 1, 6)),
            "FREQ=MONTHLY;BYMONTHDAY=6"
        );
        assert_eq!(
            follow("FREQ=MONTHLY;BYMONTHDAY=-1", date(2026, 1, 31), date(2026, 1, 20)),
            "FREQ=MONTHLY;BYMONTHDAY=20"
        );
        assert_eq!(follow("FREQ=MONTHLY;BYDAY=3TH", date(2026, 1, 15), date(2026, 1, 16)), "FREQ=MONTHLY;BYDAY=3FR");
        assert_eq!(follow("FREQ=MONTHLY;BYDAY=-1FR", date(2026, 1, 30), date(2026, 1, 29)), "FREQ=MONTHLY;BYDAY=-1TH");
        assert_eq!(
            follow("FREQ=YEARLY;BYMONTH=1;BYMONTHDAY=5", date(2026, 1, 5), date(2026, 2, 6)),
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=6"
        );
    }
}
