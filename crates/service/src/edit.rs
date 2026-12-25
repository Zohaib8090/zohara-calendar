//! Turns what an app asks for into an edit of an event.

use jiff::civil::{Date, Time};
use jiff::{SignedDuration, Timestamp, ToSpan};
use zohara_calendar_client::{Changes, Error, moment};
use zohara_calendar_core::{
    Availability, Ending, Event, Reminder, ReminderKind, Rule, RuleEnd, Series, Span, Status, Trigger, When,
};

/// The most text one event may hold, so that one app cannot fill the disk or
/// slow every other app down.
const MAX_LINE: usize = 10_000;
const MAX_NOTES: usize = 1_000_000;
const MAX_LIST: usize = 100;
/// A year ahead, in minutes.
const MAX_MINUTES: i32 = 366 * 24 * 60;

fn invalid(text: impl Into<String>) -> Error {
    Error::Invalid(text.into())
}

/// A checked version of [`Changes`], ready to be applied.
pub struct Edit {
    changes: Changes,
    start: Option<When>,
    end: Option<When>,
    rule: Option<Option<Rule>>,
    status: Option<Status>,
}

impl Edit {
    /// `like` is the event being changed, whose own zones may be used.
    pub fn read(changes: &Changes, like: Option<&Event>) -> Result<Self, Error> {
        let too_long = |text: &Option<String>, most: usize| text.as_ref().is_some_and(|text| text.len() > most);
        let lines = [&changes.title, &changes.place, &changes.link, &changes.color];
        let tags = changes.tags.iter().flatten();
        if lines.into_iter().any(|text| too_long(text, MAX_LINE))
            || too_long(&changes.notes, MAX_NOTES)
            || changes.tags.as_ref().is_some_and(|tags| tags.len() > MAX_LIST)
            || tags.map(String::len).sum::<usize>() > MAX_LINE
        {
            return Err(invalid("the event has too much text"));
        }
        if let Some(reminders) = &changes.reminders
            && (reminders.len() > MAX_LIST || reminders.iter().any(|m| !(-MAX_MINUTES..=MAX_MINUTES).contains(m)))
        {
            return Err(invalid("reminders are minutes before the start, up to a year"));
        }
        if let Some(color) = changes.color.as_deref().filter(|color| !color.is_empty()) {
            crate::state::check_color(color)?;
        }
        let when = |name: &str, text: &Option<String>| -> Result<Option<When>, Error> {
            let Some(text) = text else { return Ok(None) };
            let own_zone = |name: &str| {
                let like = like?;
                let end = match &like.ending {
                    Ending::At(end) => end.zone(),
                    _ => None,
                };
                like.start.zone().into_iter().chain(end).find(|zone| zone.name() == name).cloned()
            };
            let read = moment::read_with(text, own_zone);
            read.map(Some).ok_or_else(|| invalid(format!("{name} is not a date or time: {text}")))
        };
        let rule = match changes.repeat.as_deref() {
            None => None,
            Some("") => Some(None),
            Some(text) => Some(Some(Rule::parse(text).map_err(|error| invalid(error.to_string()))?)),
        };
        let status = match changes.status.as_deref() {
            None => None,
            Some("confirmed") => Some(Status::Confirmed),
            Some("tentative") => Some(Status::Tentative),
            Some("cancelled") => Some(Status::Cancelled),
            Some(_) => return Err(invalid("status is confirmed, tentative or cancelled")),
        };
        let (start, end) = (when("start", &changes.start)?, when("end", &changes.end)?);
        Ok(Edit { start, end, rule, status, changes: changes.clone() })
    }

    pub fn touches_rule(&self) -> bool {
        self.rule.is_some()
    }

    pub fn has_reminders(&self) -> bool {
        self.changes.reminders.is_some()
    }

    /// A new event from nothing but the changes.
    pub fn create(&self, uid: String, now: Timestamp) -> Result<Series, Error> {
        let start = self.start.clone().ok_or_else(|| invalid("a new event needs a start"))?;
        let ending = if start.is_date() { Ending::Open } else { Ending::After(Span::hours(1)) };
        let mut event = Event::new(uid, "", start.clone(), ending, now);
        self.apply(&mut event, &start)?;
        Ok(Series::new(event))
    }

    /// Changes `event`. The start and end that were asked for are those of the
    /// occurrence that began at `shown`; the event moves as far as that did.
    pub fn apply(&self, event: &mut Event, shown: &When) -> Result<(), Error> {
        let changes = &self.changes;
        let set = |field: &mut String, new: &Option<String>| {
            if let Some(new) = new {
                field.clone_from(new);
            }
        };
        set(&mut event.title, &changes.title);
        set(&mut event.location, &changes.place);
        set(&mut event.description, &changes.notes);
        set(&mut event.url, &changes.link);
        if let Some(color) = &changes.color {
            event.color = (!color.is_empty()).then(|| color.clone());
        }
        if let Some(tags) = &changes.tags {
            event.categories = tags.iter().filter(|tag| !tag.trim().is_empty()).cloned().collect();
        }
        if let Some(status) = self.status {
            event.status = status;
        }
        if let Some(busy) = changes.busy {
            event.availability = if busy { Availability::Busy } else { Availability::Free };
        }
        event.private = changes.private.unwrap_or(event.private);
        if let Some(minutes) = &changes.reminders {
            event.reminders.retain(|reminder| minutes_before(reminder).is_none());
            event.reminders.extend(minutes.iter().map(|minutes| reminder(*minutes)));
        }
        self.apply_times(event, shown)?;
        if let Some(rule) = &self.rule {
            event.rule = rule.clone();
        }
        if let Some(rule) = &mut event.rule {
            fit_end(rule, &event.start);
        }
        Ok(())
    }

    fn apply_times(&self, event: &mut Event, shown: &When) -> Result<(), Error> {
        if self.start.is_none() && self.end.is_none() {
            return Ok(());
        }
        let out_of_range = || invalid("the date is outside the calendar");
        let old = event.start.clone();
        let new = self.start.clone().unwrap_or_else(|| shown.clone());
        let to_event = shown.wall().duration_until(old.wall());
        let start = new.at_wall(new.wall().checked_add(to_event).map_err(|_| out_of_range())?);
        event.ending = match (&self.end, &event.ending) {
            (Some(end), _) => {
                let utc = jiff::tz::TimeZone::UTC;
                let order = end.instant(&utc).zip(new.instant(&utc)).ok_or_else(out_of_range)?;
                if end.is_date() != new.is_date() {
                    return Err(invalid("start and end are both days, or both times"));
                }
                if order.0 < order.1 || end.is_date() && order.0 == order.1 {
                    return Err(invalid("the event ends before it starts"));
                }
                Ending::At(end.at_wall(end.wall().checked_add(to_event).map_err(|_| out_of_range())?))
            }
            (None, _) if start.is_date() != old.is_date() => {
                if start.is_date() {
                    Ending::Open
                } else {
                    Ending::After(Span::hours(1))
                }
            }
            (None, Ending::At(end)) => {
                let moved =
                    end.wall().checked_add(old.wall().duration_until(start.wall())).map_err(|_| out_of_range())?;
                // An end in the zone of the start follows it to a new zone.
                if end.zone() == old.zone() { Ending::At(start.at_wall(moved)) } else { Ending::At(end.at_wall(moved)) }
            }
            (None, other) => other.clone(),
        };
        event.start = start;
        Ok(())
    }

    pub fn calendar(&self) -> Option<&str> {
        self.changes.calendar.as_deref()
    }
}

/// Other programs expect the end of a rule to be the same kind of time as the
/// start, and in UTC when the event has a zone.
fn fit_end(rule: &mut Rule, start: &When) {
    let last_second = |date: Date| date.to_datetime(Time::constant(23, 59, 59, 0));
    rule.end = match (&rule.end, start) {
        (RuleEnd::OnDate(date), When::Floating(_)) => RuleEnd::AtWall(last_second(*date)),
        (RuleEnd::OnDate(date), When::Zoned(_, zone)) => match zone.instant(last_second(*date)) {
            Some(at) => RuleEnd::At(at),
            None => return,
        },
        (RuleEnd::AtWall(wall), When::Date(_)) => RuleEnd::OnDate(wall.date()),
        (RuleEnd::At(at), When::Date(_)) => RuleEnd::OnDate(jiff::tz::TimeZone::UTC.to_datetime(*at).date()),
        (RuleEnd::AtWall(wall), When::Zoned(_, zone)) => match zone.instant(*wall) {
            Some(at) => RuleEnd::At(at),
            None => return,
        },
        _ => return,
    };
}

pub fn reminder(minutes: i32) -> Reminder {
    if minutes % 1440 == 0 {
        // "A day before" is the same time the day before, whatever the clocks
        // do in between.
        Reminder::before(Span::days(minutes / 1440))
    } else {
        Reminder::before(Span::minutes(minutes.into()))
    }
}

/// How the API shows a reminder, if it is of the kind that it can show.
pub fn minutes_before(reminder: &Reminder) -> Option<i32> {
    match reminder.trigger {
        Trigger::Start(span) if reminder.kind == ReminderKind::Notice && span.seconds % 60 == 0 => {
            i32::try_from(-(i64::from(span.days) * 1440 + span.seconds / 60)).ok()
        }
        _ => None,
    }
}

/// The last day of something that ends at the start of the day after.
pub fn last_day(end: Date) -> Date {
    end.checked_sub(1.day()).unwrap_or(end)
}

pub fn hours(hours: i64) -> SignedDuration {
    SignedDuration::from_hours(hours)
}
