//! The core of Zohara Calendar: events, repeats, time zones and `.ics` files.
//!
//! This crate does no input or output of its own. It never opens a file, a
//! network connection or a link, and it never reads the clock: the caller
//! passes in the text, the window to look at and the current moment. That is
//! what makes every rule in here testable.
//!
//! * [`time`]: a moment on the wall, a date, and the zone it belongs to
//! * [`rule`]: how an event repeats
//! * [`event`] and [`reminder`]: one event and its reminders
//! * [`series`]: an event with all its repeats, and the edits a person makes
//! * [`calendar`]: many series, asked for one window of time
//! * [`ics`]: reading and writing `.ics` files without losing anything
//! * [`hijri`]: the Hijri date of a day

pub mod calendar;
mod component;
pub mod event;
pub mod hijri;
pub mod ics;
pub mod reminder;
pub mod rule;
pub mod series;
mod span;
pub mod time;
mod windows_zones;

pub use calendar::{Calendar, View};
pub use event::{Availability, Ending, Event, ExtraDate, Status};
pub use ics::{CalendarFile, Limits};
pub use reminder::{Reminder, ReminderKind, Trigger};
pub use rule::{Frequency, Rule, RuleEnd, WeekdayNumber};
pub use series::{EditError, Occurrence, Series, Split};
pub use span::Span;
pub use time::{When, Window, Zone};

// Callers need the same date and time types that this crate speaks.
pub use jiff;
