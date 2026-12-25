//! An event with all its repeats, and the ways a person changes them.

use std::collections::HashSet;
use std::fmt;
use std::ops::ControlFlow;
use std::sync::OnceLock;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

use crate::event::{Ending, Event, Status};
use crate::reminder::{Reminder, Trigger};
use crate::rule::{Budget, Rule, RuleEnd};
use crate::span::Span;
use crate::time::{When, Window};

/// One event and, if it repeats, everything about its repeats: the rule, the
/// days left out and the occurrences that were changed on their own.
#[derive(Clone, Debug)]
pub struct Series {
    master: Event,
    changed: Vec<Event>,
    /// The last occurrence of a rule that ends after a count, worked out once.
    last: OnceLock<Option<DateTime>>,
}

impl PartialEq for Series {
    fn eq(&self, other: &Self) -> bool {
        self.master == other.master && self.changed == other.changed
    }
}

/// One time that an event happens.
#[derive(Clone, Debug)]
pub struct Occurrence<'a> {
    /// Names this occurrence within its series, wherever it was moved to.
    pub id: When,
    pub start: When,
    pub end: When,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    /// The event as it is on this day.
    pub event: &'a Event,
}

/// A reminder and the moment it goes off.
#[derive(Clone, Debug)]
pub struct Due<'a> {
    pub at: Timestamp,
    pub reminder: &'a Reminder,
    pub occurrence: Occurrence<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The series does not happen then.
    NoSuchOccurrence,
    /// The event happens only once.
    DoesNotRepeat,
    /// A day that was added by hand has no "later ones" to follow it.
    AddedByHand,
    /// The result would fall outside the calendar.
    OutOfRange,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EditError::NoSuchOccurrence => "the event does not happen at that time",
            EditError::DoesNotRepeat => "the event does not repeat",
            EditError::AddedByHand => "that day was added by hand and is not part of the repeat",
            EditError::OutOfRange => "the date is outside the calendar",
        })
    }
}

impl std::error::Error for EditError {}

/// What "this and later" leaves behind: the old series, ending the day before,
/// and a new one that carries on from it.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    /// `None` when nothing is left before the change.
    pub before: Option<Series>,
    pub after: Series,
    original: Series,
}

impl Split {
    /// The series as it was, in one piece.
    pub fn undo(self) -> Series {
        self.original
    }
}

/// Enough for thousands of years of daily events.
const EDIT_STEPS: u64 = 5_000_000;

impl Series {
    pub fn new(event: Event) -> Self {
        Series { master: event, changed: Vec::new(), last: OnceLock::new() }
    }

    pub(crate) fn with_changes(master: Event, mut changed: Vec<Event>) -> Self {
        changed.sort_by_key(|event| event.original_start.as_ref().map(When::wall));
        Series { master, changed, last: OnceLock::new() }
    }

    pub fn uid(&self) -> &str {
        &self.master.uid
    }

    /// The event the repeats are made from.
    pub fn event(&self) -> &Event {
        &self.master
    }

    /// The occurrences that were changed on their own.
    pub fn changed(&self) -> &[Event] {
        &self.changed
    }

    /// Every occurrence that touches the window, in order of time. Stops
    /// early, with some missing, when the budget runs out.
    pub fn occurrences(&self, window: &Window, budget: &mut Budget) -> Vec<Occurrence<'_>> {
        let mut out = Vec::new();
        self.collect(window, budget, &mut out);
        out.sort_by_key(|o| (o.starts_at, o.ends_at));
        out
    }

    pub(crate) fn collect<'a>(&'a self, window: &Window, budget: &mut Budget, out: &mut Vec<Occurrence<'a>>) {
        let (master, viewer) = (&self.master, window.viewer());
        let first_of_mine = out.len();
        let skipped = Ids::new(&master.start, &master.skipped);
        let changed = Ids::new(&master.start, self.changed.iter().filter_map(|event| event.original_start.as_ref()));
        self.walk(window, budget, &mut |start, ending| {
            if skipped.contains(&start) || changed.contains(&start) {
                return;
            }
            let ending = ending.unwrap_or(&master.ending);
            if let Some(found) = occurrence(master, start.clone(), start, ending, viewer)
                && window.touches(found.starts_at, found.ends_at)
            {
                out.push(found);
            }
        });
        if !master.extra.is_empty() {
            out[first_of_mine..].sort_by_key(|o| o.starts_at);
            // The same day can come from the rule and from the list.
            let mut previous = None;
            let mut kept = out.split_off(first_of_mine);
            kept.retain(|o| previous.replace(o.starts_at) != Some(o.starts_at));
            out.append(&mut kept);
        }
        for event in &self.changed {
            if event.original_start.as_ref().is_some_and(|id| !skipped.contains(id))
                && let Some(found) = changed_occurrence(event, viewer)
                && window.touches(found.starts_at, found.ends_at)
            {
                out.push(found);
            }
        }
    }

    /// Visits every start in and around the window, skipped ones included.
    fn walk<'a>(&'a self, window: &Window, budget: &mut Budget, visit: &mut dyn FnMut(When, Option<&'a Ending>)) {
        let (master, viewer) = (&self.master, window.viewer());
        let rules = master.start.rules(viewer);
        let (from, to) = window.on_wall(rules, master.at_most_seconds(viewer));
        self.walk_wall(from, to, rules, budget, &mut |wall| {
            visit(master.start.at_wall(wall), None);
            ControlFlow::Continue(())
        });
        for extra in &master.extra {
            visit(extra.start.clone(), extra.ending.as_ref());
        }
    }

    /// Visits the wall times made by the rule, or the one start without it.
    fn walk_wall(
        &self,
        from: DateTime,
        to: DateTime,
        zone: &TimeZone,
        budget: &mut Budget,
        visit: &mut dyn FnMut(DateTime) -> ControlFlow<()>,
    ) {
        let start = self.master.start.wall();
        let Some(rule) = &self.master.rule else {
            if start >= from && start <= to {
                let _ = visit(start);
            }
            return;
        };
        let mut to = rule.latest().map_or(to, |latest| to.min(latest.max(start)));
        // The end by count is only worth finding once it could matter.
        if let RuleEnd::After(_) = rule.end
            && to > start
        {
            match self.last_by_count(rule, budget) {
                Some(Some(last)) => to = to.min(last),
                Some(None) => {}
                None => return,
            }
        }
        let zoned = self.master.start.zone().is_some();
        let _ = rule.walk(start, self.master.start.is_date(), from, to, budget, &mut |wall| {
            // The first occurrence stands, whatever the rule's end says.
            if wall != start && !rule.allows(wall, zone, zoned) {
                return ControlFlow::Break(());
            }
            visit(wall)
        });
    }

    /// The end of a rule by count. `Some(None)` when the calendar itself ends
    /// first; `None` when the budget ran out before the answer was known.
    fn last_by_count(&self, rule: &Rule, budget: &mut Budget) -> Option<Option<DateTime>> {
        if let Some(known) = self.last.get() {
            return Some(*known);
        }
        let RuleEnd::After(count) = rule.end else { return Some(None) };
        let found = rule.last_by_count(self.master.start.wall(), self.master.start.is_date(), count, budget);
        if found.is_none() && budget.is_spent() {
            return None;
        }
        Some(*self.last.get_or_init(|| found))
    }

    fn is_skipped(&self, start: &When) -> bool {
        self.master.skipped.iter().any(|skipped| names(skipped, start))
    }

    fn change_at(&self, start: &When) -> Option<usize> {
        self.changed.iter().position(|event| event.original_start.as_ref().is_some_and(|id| names(id, start)))
    }

    /// The start of the occurrence that `id` names, as this series writes it.
    /// Says whether the rule makes it, or somebody added it by hand.
    fn find(&self, id: &When) -> Option<(When, bool)> {
        let start = &self.master.start;
        let wall = match (id, start) {
            (When::Zoned(wall, from), When::Zoned(_, zone)) => zone.wall(from.instant(*wall)?),
            _ => id.wall(),
        };
        // A start inside a clock change is written as it was asked for, not
        // as it turned out, so look a little to both sides.
        let around = |hours: i64| wall.checked_add(SignedDuration::from_hours(hours)).unwrap_or(wall);
        let mut found = None;
        let mut look = |wall| {
            let candidate = start.at_wall(wall);
            if names(id, &candidate) {
                found = Some(candidate);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        };
        let from = if id.is_date() { id.wall() } else { around(-3) };
        self.walk_wall(from, around(24), start.rules(&TimeZone::UTC), &mut Budget::new(EDIT_STEPS), &mut look);
        found.map(|at| (at, true)).or_else(|| {
            let extra = self.master.extra.iter().find(|extra| names(id, &extra.start))?;
            Some((extra.start.clone(), false))
        })
    }

    /// The occurrence that `id` names, wherever it was moved to.
    pub fn find_occurrence(&self, id: &When, viewer: &TimeZone) -> Option<Occurrence<'_>> {
        if !self.master.repeats() && self.changed.is_empty() {
            // An event that happens once goes by its own start.
            let id = self
                .master
                .original_start
                .clone()
                .filter(|own| names(id, own))
                .or_else(|| names(id, &self.master.start).then(|| self.master.start.clone()))?;
            return occurrence(&self.master, id, self.master.start.clone(), &self.master.ending, viewer);
        }
        if let Some(at) = self.change_at(id) {
            return changed_occurrence(&self.changed[at], viewer).filter(|o| !self.is_skipped(&o.id));
        }
        let (start, by_rule) = self.find_visible(id).ok()?;
        let extra = self.master.extra.iter().find(|extra| !by_rule && names(&extra.start, &start));
        let ending = extra.and_then(|extra| extra.ending.as_ref()).unwrap_or(&self.master.ending);
        occurrence(&self.master, start.clone(), start, ending, viewer)
    }

    fn find_visible(&self, id: &When) -> Result<(When, bool), EditError> {
        self.find(id).filter(|(at, _)| !self.is_skipped(at)).ok_or(EditError::NoSuchOccurrence)
    }

    /// Changes one occurrence and leaves the others alone.
    pub fn change_one(&mut self, id: &When, now: Timestamp, edit: impl FnOnce(&mut Event)) -> Result<(), EditError> {
        if !self.master.repeats() {
            return Err(EditError::DoesNotRepeat);
        }
        let at = match self.change_at(id) {
            Some(at) => at,
            None => {
                let (start, _) = self.find_visible(id)?;
                let mut event = self.master.clone();
                event.ending = moved_ending(&self.master, &start)?;
                event.original_start = Some(start.clone());
                event.start = start;
                self.changed.push(event);
                self.changed.len() - 1
            }
        };
        let event = &mut self.changed[at];
        let original_start = event.original_start.clone();
        edit(event);
        event.original_start = original_start;
        event.uid.clone_from(&self.master.uid);
        event.rule = None;
        event.skipped.clear();
        event.extra.clear();
        event.touch(now);
        let changed = std::mem::take(&mut self.changed);
        *self = Series::with_changes(self.master.clone(), changed);
        Ok(())
    }

    /// Removes one occurrence.
    pub fn skip(&mut self, id: &When, now: Timestamp) -> Result<(), EditError> {
        if !self.master.repeats() {
            return Err(EditError::DoesNotRepeat);
        }
        let start = match self.change_at(id) {
            Some(at) => self.changed.remove(at).original_start.ok_or(EditError::NoSuchOccurrence)?,
            None => self.find_visible(id)?.0,
        };
        self.master.skipped.push(start);
        self.master.touch(now);
        Ok(())
    }

    /// Brings a removed occurrence back.
    pub fn restore(&mut self, id: &When, now: Timestamp) -> Result<(), EditError> {
        let before = self.master.skipped.len();
        self.master.skipped.retain(|skipped| !names(skipped, id));
        if self.master.skipped.len() == before {
            return Err(EditError::NoSuchOccurrence);
        }
        self.master.touch(now);
        Ok(())
    }

    /// Changes every occurrence.
    ///
    /// Moving the first one moves all of them. Occurrences that were changed
    /// on their own keep what was special about them and take the rest.
    pub fn change_all(&mut self, now: Timestamp, edit: impl FnOnce(&mut Event)) {
        let old = self.clone();
        edit(&mut self.master);
        self.master.uid.clone_from(&old.master.uid);
        self.master.original_start.clone_from(&old.master.original_start);
        self.last = OnceLock::new();
        if self.master.start != old.master.start && self.master.rule == old.master.rule {
            let (from, to) = (old.master.start.wall(), self.master.start.wall());
            if let Some(rule) = &mut self.master.rule {
                rule.follow(from.date(), to.date());
                shift_end(rule, from.duration_until(to));
            }
        }
        self.carry_over(&old);
        self.master.touch(now);
    }

    /// Makes the days left out and the changed occurrences fit again after
    /// the event they belong to has changed.
    fn carry_over(&mut self, old: &Series) {
        if !self.master.repeats() {
            self.changed.clear();
            self.master.skipped.clear();
            return;
        }
        let (was, is) = (&old.master, self.master.clone());
        let moved = was.start != is.start;
        let move_id = |id: &When| -> Option<When> {
            if !moved {
                return Some(id.clone());
            }
            let (id, _) = old.find(id)?;
            let shift = was.start.wall().duration_until(is.start.wall());
            Some(is.start.at_wall(id.wall().checked_add(shift).ok()?))
        };
        let same_times = !moved && was.rule == is.rule && was.extra == is.extra;
        // What never fitted the series before is not made worse by this.
        let still_there = |new: &Series, before: &When, after: &When| {
            same_times || new.find(after).is_some() || old.find(before).is_none()
        };
        if self.master.extra == was.extra {
            for extra in &mut self.master.extra {
                if let Some(start) = move_id(&extra.start) {
                    if let Some(Ending::At(end)) = &extra.ending {
                        let length = extra.start.instant(&TimeZone::UTC).zip(end.instant(&TimeZone::UTC));
                        let seconds = length.map_or(0, |(from, to)| from.duration_until(to).as_secs().max(0));
                        extra.ending = Some(Ending::After(Span { days: 0, seconds }));
                    }
                    extra.start = start;
                }
            }
        }
        if self.master.skipped == was.skipped {
            let new = self.clone();
            self.master.skipped = was
                .skipped
                .iter()
                .map(|id| (id, move_id(id).unwrap_or_else(|| id.clone())))
                .filter(|(before, after)| still_there(&new, before, after))
                .map(|(_, after)| after)
                .collect();
        }
        let new = self.clone();
        self.changed.retain_mut(|event| {
            let Some(before) = event.original_start.clone() else { return false };
            let Some(after) = move_id(&before) else { return true };
            if !still_there(&new, &before, &after) {
                return false;
            }
            inherit(event, was, &is, &before, &after);
            event.original_start = Some(after);
            event.uid.clone_from(&is.uid);
            true
        });
    }

    /// Changes one occurrence and every later one, by ending this series
    /// before it and starting a new one there under `new_uid`.
    pub fn change_from(
        &self,
        id: &When,
        new_uid: impl Into<String>,
        now: Timestamp,
        edit: impl FnOnce(&mut Event),
    ) -> Result<Split, EditError> {
        let start = self.rule_start(id)?;
        let mut after = self.clone();
        let before = if names(&start, &self.master.start) { None } else { Some(self.ended_before(&start, now)?) };
        if before.is_some() {
            let earlier = self.count_before(&start);
            after.master.uid = new_uid.into();
            after.master.continues = Some(self.master.uid.clone());
            after.master.sequence = 0;
            after.master.created = Timestamp::from_second(now.as_second()).ok();
            after.master.ending = moved_ending(&self.master, &start)?;
            after.master.start = start.clone();
            if let Some(Rule { end: RuleEnd::After(count), .. }) = &mut after.master.rule {
                *count = count.saturating_sub(earlier).max(1);
            }
            let keep = |at: &When| !is_before(at, &start);
            after.master.skipped.retain(keep);
            after.master.extra.retain(|extra| keep(&extra.start));
            after.changed.retain(|event| event.original_start.as_ref().is_some_and(keep));
            for event in &mut after.changed {
                event.uid.clone_from(&after.master.uid);
            }
            after.last = OnceLock::new();
        }
        after.change_all(now, edit);
        let before = before.filter(Series::is_visible);
        Ok(Split { before, after, original: self.clone() })
    }

    /// Removes one occurrence and every later one. `None` when nothing is
    /// left, and the event itself should go.
    pub fn end_before(&self, id: &When, now: Timestamp) -> Result<Option<Series>, EditError> {
        let start = self.rule_start(id)?;
        if names(&start, &self.master.start) {
            return Ok(None);
        }
        let rest = self.ended_before(&start, now)?;
        Ok(rest.is_visible().then_some(rest))
    }

    /// The occurrence `id` names, if the rule makes it.
    fn rule_start(&self, id: &When) -> Result<When, EditError> {
        if self.master.rule.is_none() {
            return Err(if self.master.repeats() { EditError::AddedByHand } else { EditError::DoesNotRepeat });
        }
        match self.find_visible(id)? {
            (start, true) => Ok(start),
            (_, false) => Err(EditError::AddedByHand),
        }
    }

    fn ended_before(&self, start: &When, now: Timestamp) -> Result<Series, EditError> {
        let mut series = self.clone();
        series.last = OnceLock::new();
        let second = SignedDuration::from_secs(1);
        let end = match start {
            When::Date(date) => date.yesterday().ok().map(RuleEnd::OnDate),
            When::Floating(wall) => wall.checked_sub(second).ok().map(RuleEnd::AtWall),
            When::Zoned(wall, zone) => zone.instant(*wall).and_then(|at| at.checked_sub(second).ok()).map(RuleEnd::At),
        };
        if let Some(rule) = &mut series.master.rule {
            rule.end = end.ok_or(EditError::OutOfRange)?;
        }
        let keep = |at: &When| is_before(at, start);
        series.master.skipped.retain(keep);
        series.master.extra.retain(|extra| keep(&extra.start));
        series.changed.retain(|event| event.original_start.as_ref().is_some_and(keep));
        series.master.touch(now);
        Ok(series)
    }

    fn count_before(&self, start: &When) -> u32 {
        let mut count = 0;
        let utc = TimeZone::UTC;
        let zone = self.master.start.rules(&utc);
        self.walk_wall(DateTime::MIN, start.wall(), zone, &mut Budget::new(EDIT_STEPS), &mut |wall| {
            if wall < start.wall() {
                count += 1;
            }
            ControlFlow::Continue(())
        });
        count
    }

    /// Whether anything of the series can still be seen.
    fn is_visible(&self) -> bool {
        if self.changed.iter().filter_map(|event| event.original_start.as_ref()).any(|id| !self.is_skipped(id)) {
            return true;
        }
        let utc = TimeZone::UTC;
        let zone = self.master.start.rules(&utc);
        let mut visible = self.master.extra.iter().any(|extra| !self.is_skipped(&extra.start));
        self.walk_wall(DateTime::MIN, DateTime::MAX, zone, &mut Budget::new(EDIT_STEPS), &mut |wall| {
            if self.is_skipped(&self.master.start.at_wall(wall)) {
                return ControlFlow::Continue(());
            }
            visible = true;
            ControlFlow::Break(())
        });
        visible
    }

    /// The first and last moments this can touch, for finding it again in a
    /// database. They are a little generous, because whole days and wall times
    /// happen at another moment for each person. `None` as the end means that
    /// it never ends, or not soon enough to work out.
    pub fn bounds(&self) -> (Timestamp, Option<Timestamp>) {
        let viewer = TimeZone::UTC;
        let day = SignedDuration::from_hours(26);
        let all = || std::iter::once(&self.master).chain(&self.changed);
        let extras = self.master.extra.iter().map(|extra| &extra.start);
        let starts = || all().map(|event| &event.start).chain(extras.clone()).filter_map(|at| at.instant(&viewer));
        let first = starts().min().unwrap_or(Timestamp::MIN);
        let length = all().map(|event| event.at_most_seconds(&viewer)).max().unwrap_or(0);
        let mut last = starts().max();
        if let Some(rule) = &self.master.rule {
            let until = match rule.end {
                RuleEnd::Never => None,
                RuleEnd::After(_) => self.last_by_count(rule, &mut Budget::new(100_000)).flatten(),
                _ => rule.latest(),
            };
            last = last
                .zip(until.and_then(|wall| self.master.start.at_wall(wall).instant(&viewer)))
                .map(|(a, b)| a.max(b));
        }
        let last = last.and_then(|last| last.checked_add(day + SignedDuration::from_secs(length)).ok());
        (first.checked_sub(day).unwrap_or(Timestamp::MIN), last)
    }

    /// How far from the event its furthest reminder goes off, in seconds.
    /// `None` without reminders. One at a fixed moment can be anywhere.
    pub fn reminder_reach(&self) -> Option<i64> {
        let all = std::iter::once(&self.master).chain(&self.changed).flat_map(|event| &event.reminders);
        all.map(|reminder| match reminder.trigger {
            Trigger::Start(span) | Trigger::End(span) => span.at_most_seconds(),
            Trigger::At(_) => 100 * 366 * 86_400,
        })
        .max()
    }

    /// The reminders that go off inside the window, in order. Cancelled
    /// occurrences and reminders already dealt with are left out.
    pub fn due(&self, window: &Window, budget: &mut Budget) -> Vec<Due<'_>> {
        let viewer = window.viewer();
        let all = || std::iter::once(&self.master).chain(&self.changed);
        let (mut ahead, mut behind) = (0, 0);
        for reminder in all().flat_map(|event| &event.reminders) {
            if let Trigger::Start(span) | Trigger::End(span) = reminder.trigger {
                let seconds = span.at_most_seconds();
                if span.is_negative() { ahead = ahead.max(seconds) } else { behind = behind.max(seconds) }
            }
        }
        let mut due = Vec::new();
        if all().all(|event| event.reminders.is_empty()) {
            return Vec::new();
        }
        // Reminders after the start or the end look back past the length.
        let longest = all().map(|event| event.at_most_seconds(viewer)).max().unwrap_or(0);
        let reach =
            |at: Timestamp, seconds: i64, limit| at.checked_add(SignedDuration::from_secs(seconds)).unwrap_or(limit);
        let wide = Window::new(
            reach(window.from, -(behind.saturating_add(longest)), Timestamp::MIN),
            reach(window.to, ahead.saturating_add(1), Timestamp::MAX),
            viewer.clone(),
        );
        let in_window = |at: Timestamp| at >= window.from && at < window.to;
        for occurrence in self.occurrences(&wide, budget) {
            for reminder in &occurrence.event.reminders {
                if matches!(reminder.trigger, Trigger::At(_)) || occurrence.event.status == Status::Cancelled {
                    continue;
                }
                if let Some(at) =
                    reminder.moment(&occurrence.start, &occurrence.end, viewer).filter(|at| in_window(*at))
                {
                    due.push((at, reminder, occurrence.clone()));
                }
            }
        }
        // A reminder at a fixed moment goes off once, not once per repeat.
        for event in all().filter(|event| event.status != Status::Cancelled) {
            let id = event.original_start.clone().unwrap_or_else(|| event.start.clone());
            for reminder in event.reminders.iter().filter(|r| matches!(r.trigger, Trigger::At(_))) {
                if let Some(occurrence) = occurrence(event, id.clone(), event.start.clone(), &event.ending, viewer)
                    && let Some(at) = reminder.moment(&event.start, &event.start, viewer).filter(|at| in_window(*at))
                    && (std::ptr::eq(event, &self.master) || !event.reminders_come_from(&self.master))
                {
                    due.push((at, reminder, occurrence));
                }
            }
        }
        let mut due: Vec<Due<'_>> =
            due.into_iter().map(|(at, reminder, occurrence)| Due { at, reminder, occurrence }).collect();
        due.sort_by_key(|due| (due.at, due.occurrence.starts_at));
        due
    }
}

impl Event {
    fn reminders_come_from(&self, master: &Event) -> bool {
        self.reminders == master.reminders
    }
}

fn changed_occurrence<'a>(event: &'a Event, viewer: &TimeZone) -> Option<Occurrence<'a>> {
    occurrence(event, event.original_start.clone()?, event.start.clone(), &event.ending, viewer)
}

/// Many occurrence names, for looking one up without going through them all.
struct Ids {
    days: HashSet<Date>,
    moments: HashSet<Timestamp>,
    walls: HashSet<DateTime>,
}

impl Ids {
    fn new<'a>(start: &When, ids: impl IntoIterator<Item = &'a When>) -> Self {
        let mut set = Ids { days: HashSet::new(), moments: HashSet::new(), walls: HashSet::new() };
        for id in ids {
            match (id, start.zone()) {
                _ if id.is_date() || start.is_date() => {
                    set.days.insert(id.date());
                }
                (When::Zoned(wall, zone), Some(_)) => set.moments.extend(zone.instant(*wall)),
                _ => {
                    set.walls.insert(id.wall());
                }
            }
        }
        set
    }

    /// The same question as [`names`] asks, of all of them.
    fn contains(&self, start: &When) -> bool {
        self.days.contains(&start.date())
            || !self.walls.is_empty() && self.walls.contains(&start.wall())
            || !self.moments.is_empty()
                && matches!(start, When::Zoned(wall, zone) if zone.instant(*wall).is_some_and(|at| self.moments.contains(&at)))
    }
}

fn occurrence<'a>(
    event: &'a Event,
    id: When,
    start: When,
    ending: &Ending,
    viewer: &TimeZone,
) -> Option<Occurrence<'a>> {
    let end = event.end_of(&start, ending, viewer)?;
    let starts_at = start.instant(viewer)?;
    let ends_at = end.instant(viewer)?.max(starts_at);
    Some(Occurrence { id, start, end, starts_at, ends_at, event })
}

/// Whether `id` names the occurrence that starts at `start`. An id that is
/// only a date names whatever happens on that day.
fn names(id: &When, start: &When) -> bool {
    if id.is_date() || start.is_date() { id.date() == start.date() } else { id.same_moment(start) }
}

fn is_before(at: &When, start: &When) -> bool {
    if at.is_date() || start.is_date() {
        return at.date() < start.date();
    }
    at.compare(start).is_some_and(|order| order.is_lt())
}

/// The end that `event` would have if it started at `start`.
fn moved_ending(event: &Event, start: &When) -> Result<Ending, EditError> {
    match &event.ending {
        Ending::At(_) => {
            event.end_of(start, &event.ending, &TimeZone::UTC).map(Ending::At).ok_or(EditError::OutOfRange)
        }
        other => Ok(other.clone()),
    }
}

/// Gives a changed occurrence everything new from the series except what had
/// been changed about it.
fn inherit(event: &mut Event, was: &Event, is: &Event, before: &When, after: &When) {
    macro_rules! take {
        ($($field:ident),+ $(,)?) => {$(
            if event.$field == was.$field {
                event.$field.clone_from(&is.$field);
            }
        )+};
    }
    take!(title, description, location, url, color, categories, status, availability, private, reminders);
    let old_ending = moved_ending(was, before).ok();
    let own_length = old_ending.as_ref() != Some(&event.ending);
    if event.start.same_moment(before) || event.start == *before {
        if own_length && let Ending::At(end) = &event.ending {
            // Its own length stays; the time moves with the series.
            let shift = before.wall().duration_until(after.wall());
            if let Ok(wall) = end.wall().checked_add(shift) {
                event.ending = Ending::At(end.at_wall(wall));
            }
        }
        event.start = after.clone();
        if !own_length && let Ok(ending) = moved_ending(is, after) {
            event.ending = ending;
        }
    }
}

/// Moves the end of a rule along with its occurrences, so that a series moved
/// to a later hour does not lose its last day.
fn shift_end(rule: &mut Rule, by: SignedDuration) {
    match &mut rule.end {
        RuleEnd::Never | RuleEnd::After(_) => {}
        RuleEnd::OnDate(date) => {
            let days = by.as_hours().div_euclid(24) as i32;
            *date = date.checked_add(days.days()).unwrap_or(Date::MAX);
        }
        RuleEnd::AtWall(wall) => *wall = wall.checked_add(by).unwrap_or(*wall),
        RuleEnd::At(at) => *at = at.checked_add(by).unwrap_or(*at),
    }
}
