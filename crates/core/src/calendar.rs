//! Many series, asked for one stretch of time.

use jiff::{SignedDuration, Timestamp};

use crate::rule::Budget;
use crate::series::{Due, Occurrence, Series};
use crate::time::{When, Window};

/// All the events of one calendar, in memory.
#[derive(Clone, Debug, Default)]
pub struct Calendar {
    series: Vec<Series>,
}

/// What a window shows.
#[derive(Clone, Debug)]
pub struct View<'a> {
    pub occurrences: Vec<Occurrence<'a>>,
    /// False when there was more than could be worked out or shown. Real
    /// calendars do not get there; files made to do harm do.
    pub complete: bool,
}

/// Work allowed for one question, and for any one series in it.
const STEPS: u64 = 20_000_000;
const STEPS_PER_SERIES: u64 = 2_000_000;
/// What every series gets even after others have used up the rest, so that a
/// harmful one cannot hide the ordinary ones. Enough for a year of days.
const STEPS_AT_LEAST: u64 = 5_000;

impl Calendar {
    pub fn new(series: impl IntoIterator<Item = Series>) -> Self {
        Calendar { series: series.into_iter().collect() }
    }

    pub fn series(&self) -> &[Series] {
        &self.series
    }

    pub fn find(&self, uid: &str) -> Option<&Series> {
        self.series.iter().find(|series| series.uid() == uid)
    }

    /// Adds a series, or replaces the one it is a newer version of.
    pub fn put(&mut self, series: Series) {
        let same = |old: &&mut Series| {
            old.uid() == series.uid() && old.event().original_start == series.event().original_start
        };
        match self.series.iter_mut().find(same) {
            Some(old) => *old = series,
            None => self.series.push(series),
        }
    }

    pub fn remove(&mut self, uid: &str) -> Option<Series> {
        let at = self.series.iter().position(|series| series.uid() == uid)?;
        Some(self.series.remove(at))
    }

    /// Everything that happens in the window, in order. When there is more
    /// than `limit`, the earliest are kept.
    pub fn view(&self, window: &Window, limit: usize) -> View<'_> {
        let key = |o: &Occurrence<'_>| (o.starts_at, o.ends_at);
        let (occurrences, complete) =
            self.earliest(window, limit, key, |series, window, budget, out| series.collect(window, budget, out));
        View { occurrences, complete }
    }

    /// The reminders that go off in the window, in order. When there are more
    /// than `limit`, the earliest are kept.
    pub fn due(&self, window: &Window, limit: usize) -> Vec<Due<'_>> {
        let key = |due: &Due<'_>| (due.at, due.occurrence.starts_at);
        self.earliest(window, limit, key, |series, window, budget, out| out.extend(series.due(window, budget))).0
    }

    /// Gathers from every series without ever holding much more than `limit`.
    fn earliest<'a, T>(
        &'a self,
        window: &Window,
        limit: usize,
        key: impl Fn(&T) -> (Timestamp, Timestamp),
        mut gather: impl FnMut(&'a Series, &Window, &mut Budget, &mut Vec<T>),
    ) -> (Vec<T>, bool) {
        let (mut window, mut found, mut fits) = (window.clone(), Vec::new(), true);
        let complete = self.each(|series, budget| {
            gather(series, &window, budget, &mut found);
            if found.len() > limit.saturating_mul(2).max(1000) {
                found.sort_by_key(&key);
                found.truncate(limit);
                fits = false;
                // Nothing later than the last one kept can still get in.
                if let Some(last) = found.last() {
                    let just_after = key(last).0.checked_add(SignedDuration::from_nanos(1));
                    window.to = just_after.unwrap_or(window.to).clamp(window.from, window.to);
                }
            }
            true
        });
        found.sort_by_key(key);
        fits &= found.len() <= limit;
        found.truncate(limit);
        (found, complete && fits)
    }

    /// Asks every series in turn, sharing one budget between them.
    fn each<'a>(&'a self, mut ask: impl FnMut(&'a Series, &mut Budget) -> bool) -> bool {
        let (mut left, mut complete) = (STEPS, true);
        for series in &self.series {
            let share = left.clamp(STEPS_AT_LEAST, STEPS_PER_SERIES);
            let mut budget = Budget::new(share);
            let go_on = ask(series, &mut budget);
            complete &= !budget.is_spent();
            left = left.saturating_sub(share - budget.left());
            if !go_on {
                return false;
            }
        }
        complete
    }

    /// Whether any event other than `except` takes up time in the window.
    pub fn is_busy(&self, window: &Window, except: Option<(&str, &When)>) -> bool {
        use crate::event::{Availability, Status};
        let mut found = Vec::new();
        let mut busy = false;
        self.each(|series, budget| {
            found.clear();
            series.collect(window, budget, &mut found);
            busy = found.iter().any(|o| {
                let is_except = except.is_some_and(|(uid, id)| o.event.uid == uid && o.id.same_moment(id));
                !is_except
                    && o.event.availability == Availability::Busy
                    && o.event.status != Status::Cancelled
                    && o.ends_at > o.starts_at
            });
            !busy
        });
        busy
    }
}

impl Occurrence<'_> {
    pub fn overlaps(&self, from: Timestamp, to: Timestamp) -> bool {
        self.starts_at < to && self.ends_at > from
    }
}
