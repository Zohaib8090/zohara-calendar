//! The calendar itself, without D-Bus: every call an app can make, and what
//! it does to the store.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use zohara_calendar_client as wire;
use zohara_calendar_client::{CalendarChanges, Changes, Error, moment};
use zohara_calendar_core::ics::{Problem, ReadError};
use zohara_calendar_core::rule::Budget;
use zohara_calendar_core::{
    Availability, CalendarFile, Event, Limits, Occurrence, Series, Status, When, Window, calendar,
};
use zohara_calendar_store::{self as store, Calendar, Entry, Store};

use crate::edit::{Edit, minutes_before};

/// The most occurrences one answer holds.
const MAX_SHOWN: usize = 20_000;
const MAX_CALENDARS: usize = 200;
/// A century: more than any view shows, and few enough to work out.
const MAX_WINDOW: i64 = 100 * 366 * 86_400;

pub struct State {
    pub store: Store,
}

type Result<T> = std::result::Result<T, Error>;

/// The words for the person, and for the developer reading a log.
pub fn failure(error: store::Error) -> Error {
    match error {
        store::Error::NoSuchCalendar | store::Error::NoSuchEvent | store::Error::NoSuchChange => {
            Error::NotFound(error.to_string())
        }
        store::Error::Conflict => Error::Conflict(error.to_string()),
        store::Error::LastCalendar => Error::Invalid(error.to_string()),
        _ => Error::Failed(error.to_string()),
    }
}

fn invalid(text: impl Into<String>) -> Error {
    Error::Invalid(text.into())
}

/// What the titles of changes call an event.
fn called(event: &Event) -> String {
    let title = event.title.lines().next().unwrap_or("").trim();
    if title.is_empty() { "an event with no title".into() } else { title.chars().take(80).collect() }
}

fn status(event: &Event) -> &'static str {
    match event.status {
        Status::Confirmed => "confirmed",
        Status::Tentative => "tentative",
        Status::Cancelled => "cancelled",
    }
}

/// A colour goes into style sheets, so nothing but a colour may pass.
pub fn check_color(color: &str) -> Result<()> {
    let digits = color.strip_prefix('#').unwrap_or("");
    if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(invalid("a colour is written like #4c8dff"))
}

/// The scopes of an edit to a repeating event.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    This,
    Following,
    All,
}

impl Scope {
    fn read(text: &str) -> Result<Self> {
        match text {
            "this" => Ok(Scope::This),
            "following" => Ok(Scope::Following),
            "all" | "" => Ok(Scope::All),
            _ => Err(invalid("scope is this, following or all")),
        }
    }
}

impl State {
    pub fn viewer(&self) -> TimeZone {
        TimeZone::system()
    }

    pub fn calendars(&self) -> Result<Vec<wire::CalendarInfo>> {
        let default = self.store.default_calendar().map_err(failure)?.id;
        let all = self.store.calendars().map_err(failure)?;
        Ok(all
            .into_iter()
            .map(|calendar| wire::CalendarInfo {
                default: calendar.id == default,
                id: calendar.id,
                name: calendar.name,
                color: calendar.color,
                hidden: calendar.hidden,
                reminders: calendar.reminders,
                day_reminders: calendar.day_reminders,
            })
            .collect())
    }

    fn window(&self, start: i64, end: i64) -> Result<Window> {
        let at = |seconds| Timestamp::from_second(seconds).map_err(|_| invalid("the time is outside the calendar"));
        if end < start || end.checked_sub(start).is_none_or(|length| length > MAX_WINDOW) {
            return Err(invalid("the end is before the start, or more than a hundred years after it"));
        }
        Ok(Window::new(at(start)?, at(end)?, self.viewer()))
    }

    pub fn instances(&mut self, start: i64, end: i64, wanted: &[String]) -> Result<(Vec<wire::Instance>, bool)> {
        let window = self.window(start, end)?;
        let calendars = self.store.calendars().map_err(failure)?;
        let shown = |entry: &Entry| {
            if wanted.is_empty() {
                calendars.iter().any(|c| c.id == entry.calendar && !c.hidden)
            } else {
                wanted.contains(&entry.calendar)
            }
        };
        let mut entries = self.store.between(window.from(), window.to()).map_err(failure)?;
        entries.retain(shown);
        let series = entries.iter().map(|entry| &*entry.series);
        let (found, complete) = calendar::occurrences_of(series, &window, MAX_SHOWN);
        let found = found.iter().map(|(at, o)| instance(&entries[*at], o, &calendars)).collect();
        Ok((found, complete))
    }

    /// Times that are taken, joined where they touch, without saying by what.
    pub fn free_busy(&mut self, start: i64, end: i64) -> Result<Vec<(i64, i64)>> {
        let window = self.window(start, end)?;
        let entries = self.store.between(window.from(), window.to()).map_err(failure)?;
        let (found, _) = calendar::occurrences_of(entries.iter().map(|e| &*e.series), &window, MAX_SHOWN);
        let mut busy: Vec<(i64, i64)> = Vec::new();
        for (_, o) in found {
            if o.event.availability == Availability::Free || o.event.status == Status::Cancelled {
                continue;
            }
            let (from, to) = (o.starts_at.as_second().max(start), o.ends_at.as_second().min(end));
            match busy.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ if from < to => busy.push((from, to)),
                _ => {}
            }
        }
        Ok(busy)
    }

    /// Finds an occurrence of an entry by its name, or the first one there is.
    fn occurrence<'a>(&self, series: &'a Series, name: &str) -> Result<Occurrence<'a>> {
        let viewer = self.viewer();
        if name.is_empty() {
            return first_from(series, Timestamp::MIN, &viewer)
                .ok_or_else(|| Error::NotFound("the event never happens".into()));
        }
        let id = moment::read_occurrence(name).ok_or_else(|| invalid("that is not the name of an occurrence"))?;
        series.find_occurrence(&id, &viewer).ok_or_else(|| Error::NotFound("the event does not happen then".into()))
    }

    pub fn event(&mut self, id: &str, occurrence: &str) -> Result<wire::Event> {
        let entry = self.store.entry(id).map_err(failure)?;
        let calendar = self.store.calendar(&entry.calendar).map_err(failure)?;
        let o = self.occurrence(&entry.series, occurrence)?;
        let event = o.event;
        let master = entry.series.event();
        let mut reminders: Vec<i32> = event.reminders.iter().filter_map(minutes_before).collect();
        reminders.sort_unstable();
        Ok(wire::Event {
            occurrence: moment::write_occurrence(&o.id),
            uid: event.uid.clone(),
            title: event.title.clone(),
            place: event.location.clone(),
            notes: event.description.clone(),
            link: event.url.clone(),
            color: event.color.clone().unwrap_or(calendar.color),
            tags: event.categories.clone(),
            start: moment::write(&o.start),
            end: moment::write(&o.end),
            all_day: o.start.is_date(),
            repeat: master.rule.as_ref().map(ToString::to_string).unwrap_or_default(),
            changed: event.original_start.is_some(),
            other_reminders: (event.reminders.len() - reminders.len()) as u32,
            reminders,
            status: status(event).into(),
            busy: event.availability == Availability::Busy,
            private: event.private,
            id: entry.id.clone(),
            calendar: entry.calendar.clone(),
            revision: entry.revision,
        })
    }

    /// Each event once, on its next day, or its last one when it is over.
    pub fn search(&mut self, text: &str, limit: u32) -> Result<Vec<wire::Instance>> {
        let limit = limit.clamp(1, 1000) as usize;
        let calendars = self.store.calendars().map_err(failure)?;
        let entries = self.store.search(text, limit).map_err(failure)?;
        let (viewer, now) = (self.viewer(), Timestamp::now());
        let mut found: Vec<(i64, wire::Instance)> = Vec::new();
        for entry in &entries {
            let next = first_from(&entry.series, now, &viewer);
            let Some(o) = next.or_else(|| first_from(&entry.series, Timestamp::MIN, &viewer)) else { continue };
            let away = o.starts_at.as_second() - now.as_second();
            // What is coming first, the soonest on top; then what is over,
            // the latest on top.
            let order = if o.ends_at >= now { away } else { i64::MAX / 2 - away };
            found.push((order, instance(entry, &o, &calendars)));
        }
        found.sort_by_key(|(order, _)| *order);
        Ok(found.into_iter().map(|(_, instance)| instance).collect())
    }

    fn calendar_or_default(&self, id: &str) -> Result<Calendar> {
        if id.is_empty() { self.store.default_calendar() } else { self.store.calendar(id) }.map_err(failure)
    }

    pub fn create_event(&mut self, app: &str, calendar: &str, changes: &Changes) -> Result<(String, u64)> {
        let edit = Edit::read(changes, None)?;
        let calendar = self.calendar_or_default(edit.calendar().unwrap_or(calendar))?;
        let now = Timestamp::now();
        let mut series = edit.create(format!("{}@zohara.os", store::new_id()), now)?;
        if !edit.has_reminders() {
            let event = series.event();
            let usual = if event.start.is_date() { &calendar.day_reminders } else { &calendar.reminders };
            let mut event = event.clone();
            event.reminders = usual.iter().map(|minutes| crate::edit::reminder(*minutes)).collect();
            series = Series::new(event);
        }
        let what = format!("Added {}", called(series.event()));
        self.store.change(app, &what, |change| change.add(&calendar.id, &series)).map_err(failure)
    }

    pub fn update_event(
        &mut self,
        app: &str,
        id: &str,
        occurrence: &str,
        scope: &str,
        revision: u64,
        changes: &Changes,
    ) -> Result<(String, u64)> {
        let mut scope = Scope::read(scope)?;
        let entry = self.current(id, revision)?;
        let shown = self.occurrence(&entry.series, occurrence)?;
        let edit = Edit::read(changes, Some(shown.event))?;
        if !entry.series.event().repeats() {
            scope = Scope::All;
        }
        let calendar = match edit.calendar() {
            Some(to) => self.store.calendar(to).map_err(failure)?.id,
            None => entry.calendar.clone(),
        };
        if scope != Scope::All && calendar != entry.calendar {
            return Err(invalid("only a whole series can move to another calendar"));
        }
        if scope == Scope::This && edit.touches_rule() {
            return Err(invalid("one occurrence cannot repeat on its own"));
        }
        let now = Timestamp::now();
        let what = format!("Changed {}", called(shown.event));
        let mut problem = Ok(());
        let series = &*entry.series;
        match scope {
            Scope::All => {
                let mut series = series.clone();
                let from = shown.start.clone();
                series.change_all(now, |event| problem = edit.apply(event, &from));
                problem?;
                let put = self.store.change(app, &what, |change| change.put(id, &calendar, &series));
                put.map(|((), revision)| (id.to_owned(), revision)).map_err(failure)
            }
            Scope::This => {
                let mut series = series.clone();
                let done = series.change_one(&shown.id, now, |event| {
                    let from = event.start.clone();
                    problem = edit.apply(event, &from);
                });
                done.map_err(|error| invalid(error.to_string()))?;
                problem?;
                let put = self.store.change(app, &what, |change| change.put(id, &calendar, &series));
                put.map(|((), revision)| (id.to_owned(), revision)).map_err(failure)
            }
            Scope::Following => {
                let uid = format!("{}@zohara.os", store::new_id());
                let split = series.change_from(&shown.id, uid, now, |event| {
                    let from = event.start.clone();
                    problem = edit.apply(event, &from);
                });
                let split = split.map_err(|error| invalid(error.to_string()))?;
                problem?;
                let put = self.store.change(app, &what, |change| match &split.before {
                    Some(before) => {
                        change.put(id, &calendar, before)?;
                        change.add(&calendar, &split.after)
                    }
                    None => change.put(id, &calendar, &split.after).map(|()| id.to_owned()),
                });
                put.map_err(failure)
            }
        }
    }

    pub fn delete_event(&mut self, app: &str, id: &str, occurrence: &str, scope: &str, revision: u64) -> Result<u64> {
        let scope = Scope::read(scope)?;
        let entry = self.current(id, revision)?;
        let series = &*entry.series;
        let what = format!("Deleted {}", called(series.event()));
        let now = Timestamp::now();
        let left = if scope == Scope::All || !series.event().repeats() {
            None
        } else {
            let shown = self.occurrence(series, occurrence)?;
            let edited = if scope == Scope::Following {
                series.end_before(&shown.id, now)
            } else {
                let mut series = series.clone();
                series.skip(&shown.id, now).map(|()| Some(series))
            };
            let left = edited.map_err(|error| invalid(error.to_string()))?;
            // An event that no longer happens would only be in the way.
            left.filter(|series| first_from(series, Timestamp::MIN, &TimeZone::UTC).is_some())
        };
        let done = self.store.change(app, &what, |change| match &left {
            Some(series) => change.put(id, &entry.calendar, series),
            None => change.remove(id),
        });
        done.map(|((), revision)| revision).map_err(failure)
    }

    /// The event, if it is still the one the app has seen. Zero means that the
    /// app does not mind.
    fn current(&mut self, id: &str, revision: u64) -> Result<Entry> {
        let entry = self.store.entry(id).map_err(failure)?;
        if revision != 0 && revision != entry.revision {
            return Err(Error::Conflict("the event has been changed in the meantime".into()));
        }
        Ok(entry)
    }

    /// A colour that no calendar has yet, so that they can be told apart.
    fn free_color(&self) -> Result<&'static str> {
        const COLORS: [&str; 6] = ["#4c8dff", "#5fbf6a", "#e0a84b", "#f0806a", "#a98bf0", "#3fb8af"];
        let calendars = self.store.calendars().map_err(failure)?;
        let used = |color: &&str| calendars.iter().filter(|c| c.color.eq_ignore_ascii_case(color)).count();
        Ok(COLORS.into_iter().min_by_key(used).unwrap_or(COLORS[0]))
    }

    pub fn put_calendar(&mut self, app: &str, id: Option<&str>, changes: &CalendarChanges) -> Result<(String, u64)> {
        let mut calendar = match id {
            Some(id) => self.store.calendar(id).map_err(failure)?,
            None if self.store.calendars().map_err(failure)?.len() >= MAX_CALENDARS => {
                return Err(invalid("there are too many calendars"));
            }
            None => Calendar::new("", self.free_color()?),
        };
        if let Some(name) = &changes.name {
            calendar.name = name.trim().chars().filter(|c| !c.is_control()).take(100).collect();
        }
        if calendar.name.is_empty() {
            return Err(invalid("a calendar needs a name"));
        }
        if let Some(color) = &changes.color {
            check_color(color)?;
            calendar.color = color.to_lowercase();
        }
        calendar.hidden = changes.hidden.unwrap_or(calendar.hidden);
        for (field, new) in
            [(&mut calendar.reminders, &changes.reminders), (&mut calendar.day_reminders, &changes.day_reminders)]
        {
            if let Some(new) = new {
                // The same limits as for an event.
                Edit::read(&Changes { reminders: Some(new.clone()), ..Changes::default() }, None)?;
                field.clone_from(new);
            }
        }
        let verb = if id.is_some() { "Changed" } else { "Added" };
        let what = format!("{verb} the calendar {}", calendar.name);
        let ((), revision) = self.store.change(app, &what, |change| change.put_calendar(&calendar)).map_err(failure)?;
        if changes.default == Some(true) {
            self.store.set_meta("default_calendar", &calendar.id).map_err(failure)?;
        }
        Ok((calendar.id, revision))
    }

    pub fn delete_calendar(&mut self, app: &str, id: &str) -> Result<u64> {
        let name = self.store.calendar(id).map_err(failure)?.name;
        let what = format!("Deleted the calendar {name}");
        self.store.change(app, &what, |change| change.remove_calendar(id)).map(|((), r)| r).map_err(failure)
    }

    /// Reads a file and says what importing it would do, or does it.
    pub fn import(&mut self, app: &str, calendar: &str, bytes: &[u8], keep: bool) -> Result<wire::FileReport> {
        let file =
            CalendarFile::read(bytes, &Limits::default()).map_err(|error: ReadError| invalid(error.to_string()))?;
        let calendar = self.calendar_or_default(calendar)?;
        let mut report = wire::FileReport {
            name: file.name.clone(),
            added: 0,
            updated: 0,
            unchanged: 0,
            titles: file.series.iter().take(50).map(|series| called(series.event())).collect(),
            notes: notes(&file),
            revision: self.store.revision().map_err(failure)?,
        };
        let mut steps: Vec<(Option<String>, &Series)> = Vec::new();
        for series in &file.series {
            let same = |entry: &Entry| {
                let (old, new) = (entry.series.event(), series.event());
                match (&old.original_start, &new.original_start) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.same_moment(new),
                    _ => false,
                }
            };
            let known = self.store.with_uid(&calendar.id, series.uid()).map_err(failure)?.into_iter().find(same);
            match known {
                None => {
                    report.added += 1;
                    steps.push((None, series));
                }
                Some(entry) => {
                    let age = |series: &Series| {
                        let all = std::iter::once(series.event()).chain(series.changed());
                        all.map(|event| (event.sequence, event.modified)).max()
                    };
                    let newer = *series != *entry.series && age(series) >= age(&entry.series);
                    if newer {
                        report.updated += 1;
                        steps.push((Some(entry.id), series));
                    } else {
                        report.unchanged += 1;
                    }
                }
            }
        }
        if keep {
            let count = steps.len();
            let what = format!("Imported {count} {}", if count == 1 { "event" } else { "events" });
            let done = self.store.change(app, &what, |change| {
                for (id, series) in steps {
                    match id {
                        Some(id) => change.put(&id, &calendar.id, series)?,
                        None => drop(change.add(&calendar.id, series)?),
                    }
                }
                Ok(())
            });
            report.revision = done.map_err(failure)?.1;
        }
        Ok(report)
    }

    pub fn export(&mut self, calendar: &str) -> Result<String> {
        let calendar = self.calendar_or_default(calendar)?;
        let entries = self.store.in_calendar(&calendar.id).map_err(failure)?;
        let mut file = CalendarFile::new(calendar.name, entries.iter().map(|e| (*e.series).clone()).collect());
        file.color = Some(calendar.color.clone());
        file.set_property("X-APPLE-CALENDAR-COLOR", &calendar.color);
        Ok(file.write())
    }

    pub fn past(&mut self, limit: u32) -> Result<Vec<wire::Past>> {
        let past = self.store.history(limit.clamp(1, 1000) as usize).map_err(failure)?;
        Ok(past.into_iter().map(|past| past_change(past, String::new(), String::new())).collect())
    }

    pub fn deleted(&mut self) -> Result<Vec<wire::Past>> {
        let deleted = self.store.deleted().map_err(failure)?;
        let show = |gone: store::Deleted| {
            let event = gone.series.event();
            past_change(gone.past, event.title.clone(), moment::write(&event.start))
        };
        Ok(deleted.into_iter().map(show).collect())
    }

    /// The calendars that a change touched are not kept track of, so a signal
    /// names them all when it matters.
    pub fn calendar_ids(&self) -> Vec<String> {
        self.store.calendars().map(|all| all.into_iter().map(|c| c.id).collect()).unwrap_or_default()
    }
}

fn past_change(past: store::Past, title: String, start: String) -> wire::Past {
    wire::Past { revision: past.revision, at: past.at.as_second(), app: past.app, what: past.what, title, start }
}

fn instance(entry: &Entry, o: &Occurrence<'_>, calendars: &[Calendar]) -> wire::Instance {
    let color = o.event.color.clone().or_else(|| {
        let calendar = calendars.iter().find(|calendar| calendar.id == entry.calendar)?;
        Some(calendar.color.clone())
    });
    wire::Instance {
        id: entry.id.clone(),
        occurrence: moment::write_occurrence(&o.id),
        calendar: entry.calendar.clone(),
        revision: entry.revision,
        title: o.event.title.clone(),
        place: o.event.location.clone(),
        color: color.unwrap_or_default(),
        start: moment::write(&o.start),
        end: moment::write(&o.end),
        starts_at: o.starts_at.as_second(),
        ends_at: o.ends_at.as_second(),
        all_day: o.start.is_date(),
        repeats: entry.series.event().repeats(),
        reminds: !o.event.reminders.is_empty(),
        status: status(o.event).into(),
        busy: o.event.availability == Availability::Busy,
    }
}

/// The first occurrence that is not over at `from`.
pub fn first_from<'a>(series: &'a Series, from: Timestamp, viewer: &TimeZone) -> Option<Occurrence<'a>> {
    let (first, last) = series.bounds();
    let mut start = from.max(first);
    // Look a little further each time: most events are near, and some repeat
    // only once in many years.
    for days in [40, 400, 4_000, 40_000, 400_000] {
        if last.is_some_and(|last| start > last) {
            return None;
        }
        let end = start.checked_add(crate::edit::hours(days * 24)).unwrap_or(Timestamp::MAX);
        let window = Window::new(start, end, viewer.clone());
        let found = series.occurrences(&window, &mut Budget::new(1_000_000)).into_iter().next();
        if found.is_some() {
            return found;
        }
        start = end;
    }
    None
}

/// What to tell the person about a file that could not be read in full.
fn notes(file: &CalendarFile) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    for note in file.notes.iter().filter(|note| note.problem != Problem::Repeated).take(50) {
        let title = note.title.lines().next().unwrap_or("").trim();
        let title = if title.is_empty() { "An event with no title" } else { title };
        notes.push(format!("{title}: {}", note.problem));
    }
    if file.broken_lines > 0 {
        notes.push(format!("{} lines were not calendar lines and were left out", file.broken_lines));
    }
    if file.broken_text {
        notes.push("Some letters could not be read".into());
    }
    notes
}

/// The occurrence name that signals and notifications use.
pub fn name_of(id: &When) -> String {
    moment::write_occurrence(id)
}
