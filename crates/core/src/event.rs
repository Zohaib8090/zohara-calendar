//! One event: what it is, when it is, and how it repeats.

use std::collections::HashMap;
use std::sync::Arc;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use crate::component::{Component, Item, Line, escape, split_list, unescape};
use crate::ics::Problem;
use crate::reminder::{ReadReminder, Reminder};
use crate::rule::Rule;
use crate::span::Span;
use crate::time::{When, Zone};

/// When an event ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Nothing was said: a whole day lasts that day, anything else no time.
    Open,
    /// At a time of its own, which may be in another zone, as for a flight.
    /// Of a whole-day event this is the day after the last one.
    At(When),
    After(Span),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Confirmed,
    Tentative,
    Cancelled,
}

/// Whether the time counts as taken when somebody looks for a free hour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Availability {
    #[default]
    Busy,
    Free,
}

/// A day added to a series by hand, which may last longer or shorter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraDate {
    pub start: When,
    /// `None`: as long as the others.
    pub ending: Option<Ending>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub url: String,
    /// A CSS colour name, as the standard asks for.
    pub color: Option<String>,
    pub categories: Vec<String>,
    pub status: Status,
    pub availability: Availability,
    pub private: bool,
    pub start: When,
    pub ending: Ending,
    pub rule: Option<Rule>,
    /// Occurrences that were removed.
    pub skipped: Vec<When>,
    pub extra: Vec<ExtraDate>,
    pub reminders: Vec<Reminder>,
    /// For a changed occurrence, the start it would have had.
    pub original_start: Option<When>,
    /// The series this one was split from by "this and later".
    pub continues: Option<String>,
    pub sequence: u32,
    pub created: Option<Timestamp>,
    pub modified: Option<Timestamp>,
    /// How it was read, so that only what changes is written anew.
    origin: Option<Arc<(Component, Event)>>,
}

/// The zones that a file describes for itself, by the name it uses.
pub(crate) type FileZones = HashMap<String, Zone>;

impl Event {
    /// `uid` has to be unique in the world; a random UUID will do.
    pub fn new(uid: impl Into<String>, title: impl Into<String>, start: When, ending: Ending, now: Timestamp) -> Self {
        Event {
            uid: uid.into(),
            title: title.into(),
            description: String::new(),
            location: String::new(),
            url: String::new(),
            color: None,
            categories: Vec::new(),
            status: Status::default(),
            availability: Availability::default(),
            private: false,
            start,
            ending,
            rule: None,
            skipped: Vec::new(),
            extra: Vec::new(),
            reminders: Vec::new(),
            original_start: None,
            continues: None,
            sequence: 0,
            created: Some(whole_second(now)),
            modified: Some(whole_second(now)),
            origin: None,
        }
    }

    pub fn repeats(&self) -> bool {
        self.rule.is_some() || !self.extra.is_empty()
    }

    /// Marks a change, the way other calendars expect to see it.
    pub(crate) fn touch(&mut self, now: Timestamp) {
        self.modified = Some(whole_second(now));
        self.sequence = self.sequence.saturating_add(1);
    }

    /// When an occurrence that begins at `start` ends.
    ///
    /// The standard gives every occurrence the same exact length, so a night
    /// shift that crosses a clock change ends an hour off on that one night.
    pub(crate) fn end_of(&self, start: &When, ending: &Ending, viewer: &TimeZone) -> Option<When> {
        let one_day = |start: &When| start.plus(Span::days(1));
        match ending {
            Ending::Open if start.is_date() => one_day(start),
            Ending::Open => Some(start.clone()),
            Ending::After(span) if start.is_date() => {
                let end = start.plus(*span)?;
                if end.date() > start.date() { Some(end) } else { one_day(start) }
            }
            Ending::After(span) if span.is_negative() => Some(start.clone()),
            Ending::After(span) => start.plus(*span),
            Ending::At(end) => {
                if start == &self.start && end.compare(start).is_some_and(|order| order.is_gt()) {
                    return Some(end.clone());
                }
                if start.is_date() {
                    let days = self.start.date().duration_until(end.date()).as_hours() / 24;
                    return start.plus(Span::days(days.max(1) as i32));
                }
                let length = self.exact_length(end, viewer)?;
                let instant = start.instant(viewer)?.checked_add(length).ok()?;
                Some(end.at_wall(end.rules(viewer).to_datetime(instant)))
            }
        }
    }

    fn exact_length(&self, end: &When, viewer: &TimeZone) -> Option<SignedDuration> {
        let length = self.start.instant(viewer)?.duration_until(end.instant(viewer)?);
        Some(length.max(SignedDuration::ZERO))
    }

    /// The length in seconds, or a little more, for widening a search.
    pub(crate) fn at_most_seconds(&self, viewer: &TimeZone) -> i64 {
        let of = |ending: &Ending| match ending {
            Ending::Open => 90_000,
            Ending::After(span) => span.at_most_seconds().max(90_000),
            Ending::At(end) => self.exact_length(end, viewer).map_or(0, |l| l.as_secs()).saturating_add(90_000),
        };
        let extra = self.extra.iter().filter_map(|extra| match extra.ending.as_ref()? {
            Ending::At(end) => {
                let length = extra.start.instant(viewer)?.duration_until(end.instant(viewer)?);
                Some(length.as_secs().saturating_add(90_000))
            }
            other => Some(of(other)),
        });
        extra.fold(of(&self.ending), i64::max)
    }

    pub(crate) fn read(component: &Component, zones: &FileZones, problems: &mut Vec<Problem>) -> Option<Self> {
        let text = |name| component.line(name).map(|line| unescape(line.value())).unwrap_or_default();
        let word = |name| component.line(name).map(|l| l.value().trim().to_ascii_uppercase()).unwrap_or_default();
        let instant = |name| {
            let line = component.line(name)?;
            When::parse(line.value(), None)?.utc_instant()
        };
        let mut read = |line: &Line| read_when(line, line.value(), zones, problems);

        let start = read(component.line("DTSTART")?)?;
        let ending = if let Some(line) = component.line("DTEND") {
            read(line).filter(|end| end.is_date() == start.is_date()).map_or(Ending::Open, Ending::At)
        } else {
            let span = component.line("DURATION").and_then(|line| Span::parse(line.value()));
            span.map_or(Ending::Open, Ending::After)
        };
        let mut skipped = Vec::new();
        for line in component.lines("EXDATE") {
            skipped.extend(line.value().split(',').filter_map(|v| read_when(line, v, zones, problems)));
        }
        let mut extra = Vec::new();
        for line in component.lines("RDATE") {
            for value in line.value().split(',') {
                let (first, last) = value.split_once('/').map_or((value, None), |(a, b)| (a, Some(b)));
                let Some(start) = read_when(line, first, zones, problems) else { continue };
                let ending = last.and_then(|last| match Span::parse(last) {
                    Some(span) => Some(Ending::After(span)),
                    None => read_when(line, last, zones, problems).map(Ending::At),
                });
                extra.push(ExtraDate { start, ending });
            }
        }
        // A day cannot be added to timed events, nor a time to whole days.
        extra.retain(|extra| extra.start.is_date() == start.is_date());

        let mut rule = None;
        for line in component.lines("RRULE").take(1) {
            match Rule::parse(line.value()) {
                Ok(read) => rule = Some(read),
                Err(error) => problems.push(Problem::Rule(error)),
            }
        }
        if component.lines("RRULE").count() > 1 || component.line("EXRULE").is_some() {
            problems.push(Problem::ExtraRules);
        }
        let mut reminders = Vec::new();
        for alarm in component.components("VALARM") {
            if let ReadReminder::Reminder(reminder) = Reminder::read(alarm) {
                reminders.push(reminder);
            }
        }
        let original_start =
            component.line("RECURRENCE-ID").and_then(|line| read_when(line, line.value(), zones, problems));
        let event = Event {
            uid: text("UID"),
            title: text("SUMMARY"),
            description: text("DESCRIPTION"),
            location: text("LOCATION"),
            url: component.line("URL").map(|line| line.value().trim().to_owned()).unwrap_or_default(),
            color: component.line("COLOR").map(|line| unescape(line.value())),
            categories: component
                .lines("CATEGORIES")
                .flat_map(|line| split_list(line.value()))
                .map(|part| unescape(part.trim()))
                .filter(|part| !part.is_empty())
                .collect(),
            status: match word("STATUS").as_str() {
                "TENTATIVE" => Status::Tentative,
                "CANCELLED" => Status::Cancelled,
                _ => Status::Confirmed,
            },
            availability: if word("TRANSP") == "TRANSPARENT" { Availability::Free } else { Availability::Busy },
            private: matches!(word("CLASS").as_str(), "PRIVATE" | "CONFIDENTIAL"),
            start,
            ending,
            rule,
            skipped,
            extra,
            reminders,
            original_start,
            continues: component.line("X-ZOHARA-CONTINUES").map(|line| unescape(line.value())),
            sequence: word("SEQUENCE").parse().unwrap_or(0),
            created: instant("CREATED"),
            modified: instant("LAST-MODIFIED").or_else(|| instant("DTSTAMP")),
            origin: None,
        };
        let origin = Some(Arc::new((component.clone(), event.clone())));
        Some(Event { origin, ..event })
    }

    pub(crate) fn to_component(&self) -> Component {
        let (mut out, old) = match self.origin.as_deref() {
            Some((component, old)) => (component.clone(), Some(old)),
            None => (Component::new("VEVENT"), None),
        };
        // Times that did not suit a whole day were ignored when they were read.
        // They must not come to life because the event has a time now.
        let other_kind = old.is_some_and(|old| old.start.is_date() != self.start.is_date());
        // Writes a property only when it differs from what was read.
        macro_rules! put {
            ($field:ident => $name:literal, $lines:expr) => {
                put!($field; false => $name, $lines)
            };
            ($field:ident; $always:expr => $name:literal, $lines:expr) => {
                if $always || old.is_none_or(|old| old.$field != self.$field) {
                    out.replace($name, $lines);
                }
            };
        }
        let text = |name, value: &str| (!value.is_empty()).then(|| Line::text(name, value));
        let instant = |name, at: Option<Timestamp>| at.map(|at| Line::new(name, &[], &When::utc(at).value()));

        put!(uid => "UID", text("UID", &self.uid));
        put!(modified => "DTSTAMP", instant("DTSTAMP", self.modified));
        put!(created => "CREATED", instant("CREATED", self.created));
        put!(modified => "LAST-MODIFIED", instant("LAST-MODIFIED", self.modified));
        put!(sequence => "SEQUENCE", (self.sequence > 0).then(|| Line::new("SEQUENCE", &[], &self.sequence.to_string())));
        put!(original_start => "RECURRENCE-ID", self.original_start.as_ref().map(|at| when_line("RECURRENCE-ID", at)));
        put!(start => "DTSTART", [when_line("DTSTART", &self.start)]);
        put!(ending ; other_kind => "DTEND", match &self.ending {
            Ending::At(end) => Some(when_line("DTEND", end)),
            _ => None,
        });
        put!(ending ; other_kind => "DURATION", match &self.ending {
            Ending::After(span) => Some(Line::new("DURATION", &[], &span.to_string())),
            _ => None,
        });
        put!(rule => "RRULE", self.rule.as_ref().map(|rule| Line::new("RRULE", &[], &rule.to_string())));
        put!(skipped => "EXDATE", self.skipped.iter().map(|at| when_line("EXDATE", at)));
        put!(extra ; other_kind => "RDATE", self.extra.iter().map(extra_line));
        put!(title => "SUMMARY", text("SUMMARY", &self.title));
        put!(description => "DESCRIPTION", text("DESCRIPTION", &self.description));
        put!(location => "LOCATION", text("LOCATION", &self.location));
        put!(url => "URL", (!self.url.is_empty()).then(|| Line::new("URL", &[], &self.url)));
        put!(color => "COLOR", self.color.as_deref().map(|color| Line::text("COLOR", color)));
        put!(categories => "CATEGORIES", (!self.categories.is_empty()).then(|| {
            let list: Vec<String> = self.categories.iter().map(|c| escape(c)).collect();
            Line::new("CATEGORIES", &[], &list.join(","))
        }));
        if old.map_or(Status::Confirmed, |old| old.status) != self.status {
            let status = match self.status {
                Status::Confirmed => "CONFIRMED",
                Status::Tentative => "TENTATIVE",
                Status::Cancelled => "CANCELLED",
            };
            out.replace("STATUS", [Line::new("STATUS", &[], status)]);
        }
        if old.map_or(Availability::Busy, |old| old.availability) != self.availability {
            let free = self.availability == Availability::Free;
            out.replace("TRANSP", [Line::new("TRANSP", &[], if free { "TRANSPARENT" } else { "OPAQUE" })]);
        }
        if old.is_some_and(|old| old.private) != self.private {
            out.replace("CLASS", [Line::new("CLASS", &[], if self.private { "PRIVATE" } else { "PUBLIC" })]);
        }
        put!(continues => "X-ZOHARA-CONTINUES", self.continues.iter().map(|uid| Line::text("X-ZOHARA-CONTINUES", uid)));
        if old.is_none_or(|old| old.reminders != self.reminders) {
            // Alarms that were not understood are not the person's to lose.
            let unknown: Vec<Component> = out
                .components("VALARM")
                .filter(|alarm| matches!(Reminder::read(alarm), ReadReminder::Unknown))
                .cloned()
                .collect();
            let known = self.reminders.iter().map(|reminder| reminder.to_component(&self.title));
            let all: Vec<Component> = known.chain(unknown).collect();
            out.replace_components("VALARM", all);
        }
        out
    }
}

/// Files store whole seconds, so anything finer would be lost on the way.
fn whole_second(at: Timestamp) -> Timestamp {
    Timestamp::from_second(at.as_second()).unwrap_or(at)
}

fn read_when(line: &Line, value: &str, zones: &FileZones, problems: &mut Vec<Problem>) -> Option<When> {
    let mut zone = None;
    if let Some(name) = line.param("TZID") {
        zone = Zone::named(name).or_else(|| zones.get(name).cloned());
        let needs_zone =
            !line.is_value_type("DATE") && value.contains(['T', 't']) && !value.trim_end().ends_with(['Z', 'z']);
        if zone.is_none() && needs_zone {
            let problem = Problem::Zone(name.to_owned());
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    }
    let when = When::parse(value, zone)?;
    // "VALUE=DATE" with a time after it is a common mistake.
    Some(if line.is_value_type("DATE") { When::Date(when.date()) } else { when })
}

fn when_params(when: &When) -> Vec<(&str, &str)> {
    match when {
        When::Date(_) => vec![("VALUE", "DATE")],
        When::Zoned(_, zone) if zone.name() != "UTC" => vec![("TZID", zone.name())],
        _ => Vec::new(),
    }
}

fn when_line(name: &str, when: &When) -> Line {
    Line::new(name, &when_params(when), &when.value())
}

fn extra_line(extra: &ExtraDate) -> Line {
    let last = match &extra.ending {
        // A whole day cannot be written with an end of its own.
        _ if extra.start.is_date() => None,
        Some(Ending::After(span)) => Some(span.to_string()),
        // Both ends share one zone on the line, so a length is safer.
        Some(Ending::At(end)) => extra
            .start
            .instant(&TimeZone::UTC)
            .zip(end.instant(&TimeZone::UTC))
            .map(|(from, to)| Span { days: 0, seconds: from.duration_until(to).as_secs().max(0) }.to_string()),
        Some(Ending::Open) | None => None,
    };
    match last {
        None => when_line("RDATE", &extra.start),
        Some(last) => {
            let mut params = when_params(&extra.start);
            params.insert(0, ("VALUE", "PERIOD"));
            Line::new("RDATE", &params, &format!("{}/{last}", extra.start.value()))
        }
    }
}

/// Removes every alarm that would start a program, and says how many.
pub(crate) fn drop_programs(component: &mut Component) -> usize {
    let before = component.items.len();
    component.items.retain(|item| match item {
        Item::Component(inner) => !(inner.name == "VALARM" && matches!(Reminder::read(inner), ReadReminder::Program)),
        Item::Line(_) => true,
    });
    before - component.items.len()
}
