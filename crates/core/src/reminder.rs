//! Reminders: when to tell the person that something is coming.

use std::sync::Arc;

use jiff::Timestamp;

use crate::component::{Component, Line, unescape};
use crate::span::Span;
use crate::time::When;

/// When a reminder goes off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// Counted from the start; negative is before it.
    Start(Span),
    /// Counted from the end.
    End(Span),
    /// At one fixed moment, whatever the event does.
    At(Timestamp),
}

/// What a reminder does. There is no way to ask for a program to be run:
/// files can contain that, and it is dropped on the way in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReminderKind {
    Notice,
    Sound,
    Email,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reminder {
    pub trigger: Trigger,
    pub kind: ReminderKind,
    pub uid: Option<String>,
    /// The person has dealt with everything up to this moment.
    pub acknowledged: Option<Timestamp>,
    origin: Option<Arc<(Component, Reminder)>>,
}

pub(crate) enum ReadReminder {
    Reminder(Reminder),
    /// It wanted to start a program.
    Program,
    /// Not understood; it stays in the file but does nothing.
    Unknown,
}

impl Reminder {
    /// A notice `span` before the start.
    pub fn before(span: Span) -> Self {
        Reminder::new(Trigger::Start(Span { days: -span.days, seconds: -span.seconds }))
    }

    pub fn new(trigger: Trigger) -> Self {
        Reminder { trigger, kind: ReminderKind::Notice, uid: None, acknowledged: None, origin: None }
    }

    pub(crate) fn read(component: &Component) -> ReadReminder {
        let action = component.line("ACTION").map_or("DISPLAY", Line::value).trim().to_ascii_uppercase();
        let kind = match action.as_str() {
            "DISPLAY" => ReminderKind::Notice,
            "AUDIO" => ReminderKind::Sound,
            "EMAIL" => ReminderKind::Email,
            "PROCEDURE" => return ReadReminder::Program,
            _ => return ReadReminder::Unknown,
        };
        let Some(trigger) = component.line("TRIGGER").and_then(read_trigger) else {
            return ReadReminder::Unknown;
        };
        let instant = |name| component.line(name).and_then(|line| When::parse(line.value(), None)?.utc_instant());
        let reminder = Reminder {
            trigger,
            kind,
            uid: component.line("UID").map(|line| unescape(line.value())),
            acknowledged: instant("ACKNOWLEDGED"),
            origin: None,
        };
        let origin = Some(Arc::new((component.clone(), reminder.clone())));
        ReadReminder::Reminder(Reminder { origin, ..reminder })
    }

    pub(crate) fn to_component(&self, title: &str) -> Component {
        let (mut component, old) = match self.origin.as_deref() {
            Some((component, old)) => (component.clone(), Some(old)),
            None => (Component::new("VALARM"), None),
        };
        if old.is_none_or(|old| old.uid != self.uid) {
            component.replace("UID", self.uid.iter().map(|uid| Line::text("UID", uid)));
        }
        if old.is_none_or(|old| old.kind != self.kind) {
            let action = match self.kind {
                ReminderKind::Notice => "DISPLAY",
                ReminderKind::Sound => "AUDIO",
                ReminderKind::Email => "EMAIL",
            };
            component.replace("ACTION", [Line::new("ACTION", &[], action)]);
        }
        if old.is_none_or(|old| old.trigger != self.trigger) {
            component.replace(
                "TRIGGER",
                [match self.trigger {
                    Trigger::Start(span) => Line::new("TRIGGER", &[], &span.to_string()),
                    Trigger::End(span) => Line::new("TRIGGER", &[("RELATED", "END")], &span.to_string()),
                    Trigger::At(at) => Line::new("TRIGGER", &[("VALUE", "DATE-TIME")], &When::utc(at).value()),
                }],
            );
        }
        if old.is_none_or(|old| old.acknowledged != self.acknowledged) {
            let line = self.acknowledged.map(|at| Line::new("ACKNOWLEDGED", &[], &When::utc(at).value()));
            component.replace("ACKNOWLEDGED", line);
        }
        // Other programs insist on some text.
        if old.is_none() && self.kind != ReminderKind::Sound {
            component.replace("DESCRIPTION", [Line::text("DESCRIPTION", title)]);
        }
        component
    }

    /// The moment this goes off for an occurrence, unless it was dealt with.
    pub(crate) fn moment(&self, start: &When, end: &When, viewer: &jiff::tz::TimeZone) -> Option<Timestamp> {
        let at = match self.trigger {
            Trigger::Start(span) => start.anchor().plus(span)?.instant(viewer)?,
            Trigger::End(span) => end.anchor().plus(span)?.instant(viewer)?,
            Trigger::At(at) => at,
        };
        (self.acknowledged.is_none_or(|done| at > done)).then_some(at)
    }
}

fn read_trigger(line: &Line) -> Option<Trigger> {
    if let Some(span) = Span::parse(line.value()) {
        let from_end = line.param("RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END"));
        return Some(if from_end { Trigger::End(span) } else { Trigger::Start(span) });
    }
    When::parse(line.value(), None)?.utc_instant().map(Trigger::At)
}
