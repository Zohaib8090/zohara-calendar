//! Reading and writing `.ics` files.
//!
//! A file comes from a stranger until shown otherwise. Reading one runs
//! nothing, opens nothing and has a limit on everything. Nothing is stored
//! either: the caller gets the events and a list of what could not be used,
//! and can show both before keeping anything.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use jiff::Timestamp;
use jiff::civil::Weekday;
use jiff::tz::{Dst, TimeZone};

use crate::component::{Component, Item, Line, unescape};
use crate::event::{Ending, Event, FileZones, drop_programs};
use crate::rule::{Frequency, Rule, RuleEnd, RuleError};
use crate::series::Series;
use crate::time::{When, Zone, format_offset, format_wall, parse_offset};

/// The most that a file may contain.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub bytes: usize,
    pub events: usize,
    /// Lines and blocks together.
    pub items: usize,
    pub depth: usize,
}

impl Default for Limits {
    /// Room for decades of a busy person's life.
    fn default() -> Self {
        Limits { bytes: 64 << 20, events: 100_000, items: 4_000_000, depth: 8 }
    }
}

/// Why a file could not be read at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    NotACalendar,
    /// The format from 1996, which only shares its name with today's.
    OldFormat,
    TooLarge,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ReadError::NotACalendar => "this is not a calendar file",
            ReadError::OldFormat => "this calendar file is in an old format that is not supported",
            ReadError::TooLarge => "this calendar file is too large",
        })
    }
}

impl std::error::Error for ReadError {}

/// Something about an event that could not be used as it was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The rule cannot be followed, so only the first occurrence shows.
    Rule(RuleError),
    /// More than one rule; only the first is followed.
    ExtraRules,
    /// Nobody knows this zone, so the person's own clock is used.
    Zone(String),
    /// An alarm wanted to start a program. It was removed.
    ProgramRemoved,
    /// No start, or one that is not a date.
    NoStart,
    /// The same event is in the file twice; the newer one was kept.
    Repeated,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Rule(error) => write!(f, "only the first date is shown, because {error}"),
            Problem::ExtraRules => f.write_str("it has more than one repeat rule and only the first is used"),
            Problem::Zone(name) => write!(f, "the time zone \"{name}\" is unknown, so your own is used"),
            Problem::ProgramRemoved => f.write_str("an alarm that would start a program was removed"),
            Problem::NoStart => f.write_str("it was left out, because it has no valid start"),
            Problem::Repeated => f.write_str("it is in the file twice, so the newer one was kept"),
        }
    }
}

/// A problem and the title of the event that has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub problem: Problem,
}

/// What a file holds.
#[derive(Clone, Debug, Default)]
pub struct CalendarFile {
    pub name: String,
    pub color: Option<String>,
    pub series: Vec<Series>,
    pub notes: Vec<Note>,
    /// Lines that are not calendar lines and were left out.
    pub broken_lines: usize,
    /// Some letters were not valid and show as a replacement mark.
    pub broken_text: bool,
    /// Tasks, journals, zones and properties of the file, kept to be written
    /// back.
    lines: Vec<Line>,
    zones: Vec<Component>,
    others: Vec<Component>,
}

const PRODUCT: &str = "-//Zohara OS//Zohara Calendar//EN";

impl CalendarFile {
    pub fn new(name: impl Into<String>, series: Vec<Series>) -> Self {
        CalendarFile { name: name.into(), series, ..CalendarFile::default() }
    }

    pub fn read(bytes: &[u8], limits: &Limits) -> Result<Self, ReadError> {
        if bytes.len() > limits.bytes {
            return Err(ReadError::TooLarge);
        }
        let mut file = CalendarFile::default();
        let mut events = Vec::new();
        let roots = file.blocks(bytes, limits)?;
        if roots.is_empty() {
            return Err(ReadError::NotACalendar);
        }
        for (at, root) in roots.into_iter().enumerate() {
            if root.line("VERSION").is_some_and(|line| line.value().trim() == "1.0") {
                return Err(ReadError::OldFormat);
            }
            for item in root.items {
                match item {
                    // Several calendars in one file: the first one names it.
                    Item::Line(line) if at == 0 => file.lines.push(line),
                    Item::Line(_) => {}
                    Item::Component(inner) => match inner.name.as_str() {
                        "VEVENT" => events.push(inner),
                        "VTIMEZONE" => file.zones.push(inner),
                        _ => file.others.push(inner),
                    },
                }
            }
        }
        if events.len() > limits.events {
            return Err(ReadError::TooLarge);
        }
        for task in &mut file.others {
            let removed = drop_programs(task);
            let title = task.line("SUMMARY").map(|line| unescape(line.value())).unwrap_or_default();
            file.notes.extend((0..removed).map(|_| Note { title: title.clone(), problem: Problem::ProgramRemoved }));
        }
        let named = |name: &str| file.lines.iter().find(|line| line.name() == name).map(|line| unescape(line.value()));
        file.name = named("NAME").or_else(|| named("X-WR-CALNAME")).unwrap_or_default();
        file.color = named("COLOR").or_else(|| named("X-APPLE-CALENDAR-COLOR"));
        file.gather(events);
        Ok(file)
    }

    /// Splits the bytes into lines and the lines into blocks.
    fn blocks(&mut self, bytes: &[u8], limits: &Limits) -> Result<Vec<Component>, ReadError> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let mut roots = Vec::new();
        let mut open: Vec<Component> = Vec::new();
        let mut items = 0;
        for line in unfold(bytes) {
            let text = String::from_utf8_lossy(&line);
            self.broken_text |= matches!(text, std::borrow::Cow::Owned(_));
            if text.trim().is_empty() {
                continue;
            }
            items += 1;
            if items > limits.items {
                return Err(ReadError::TooLarge);
            }
            let Some(line) = Line::parse(&text) else {
                self.broken_lines += 1;
                continue;
            };
            match line.name() {
                "BEGIN" => {
                    let name = line.value().trim().to_ascii_uppercase();
                    let is_name = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
                    if !is_name || open.is_empty() && name != "VCALENDAR" {
                        self.broken_lines += 1;
                    } else if open.len() >= limits.depth {
                        return Err(ReadError::TooLarge);
                    } else {
                        open.push(Component::new(&name));
                    }
                }
                "END" => {
                    // A block that was never closed ends with the one around it.
                    let name = line.value().trim().to_ascii_uppercase();
                    if open.iter().any(|block| block.name == name) {
                        while let Some(block) = open.pop() {
                            let found = block.name == name;
                            close(block, &mut open, &mut roots);
                            if found {
                                break;
                            }
                        }
                    } else {
                        self.broken_lines += 1;
                    }
                }
                _ => match open.last_mut() {
                    Some(block) => block.items.push(Item::Line(line)),
                    None => self.broken_lines += 1,
                },
            }
        }
        // The file stops early: keep what arrived.
        while let Some(block) = open.pop() {
            close(block, &mut open, &mut roots);
        }
        Ok(roots)
    }

    /// Reads the events and puts each changed occurrence with its series.
    fn gather(&mut self, events: Vec<Component>) {
        let mut zones = FileZones::new();
        for zone in &self.zones {
            let name = zone.line("TZID").map(Line::value);
            if let Some(name) = name
                && let Some(rules) = zone_rules(zone)
            {
                zones.insert(name.to_owned(), Zone::from_rules(name, rules, zone.clone()));
            }
        }
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<Event>> = HashMap::new();
        for mut component in events {
            let mut problems: Vec<Problem> = Vec::new();
            problems.extend((0..drop_programs(&mut component)).map(|_| Problem::ProgramRemoved));
            let title = component.line("SUMMARY").map(|line| unescape(line.value())).unwrap_or_default();
            match Event::read(&component, &zones, &mut problems) {
                Some(mut event) => {
                    if event.uid.is_empty() {
                        event.uid = made_up_uid(&component);
                    }
                    let group = groups.entry(event.uid.clone()).or_insert_with(|| {
                        order.push(event.uid.clone());
                        Vec::new()
                    });
                    group.push(event);
                }
                None => problems.push(Problem::NoStart),
            }
            self.notes.extend(problems.into_iter().map(|problem| Note { title: title.clone(), problem }));
        }
        for uid in order {
            let mut group = groups.remove(&uid).unwrap_or_default();
            // Newest first, so that the first of two is the one to keep.
            group.sort_by_key(|event| std::cmp::Reverse((event.sequence, event.modified)));
            let mut master = None;
            let mut changed: BTreeMap<String, Event> = BTreeMap::new();
            for event in group {
                let title = event.title.clone();
                let is_repeated = match &event.original_start {
                    None if master.is_none() => {
                        master = Some(event);
                        false
                    }
                    None => true,
                    Some(id) => {
                        let key = id.instant(&TimeZone::UTC).map_or_else(|| id.value(), |at| at.to_string());
                        let is_new = !changed.contains_key(&key);
                        if is_new {
                            changed.insert(key, event);
                        }
                        !is_new
                    }
                };
                if is_repeated {
                    self.notes.push(Note { title, problem: Problem::Repeated });
                }
            }
            let changed = changed.into_values();
            match master {
                Some(master) => self.series.push(Series::with_changes(master, changed.collect())),
                // Only a changed occurrence was sent, as in an invitation to
                // one meeting out of many. It stands on its own.
                None => self.series.extend(changed.map(Series::new)),
            }
        }
    }

    /// The whole file as text, ready to be saved or sent.
    pub fn write(&self) -> String {
        let mut root = Component::new("VCALENDAR");
        root.items.push(Item::Line(Line::new("VERSION", &[], "2.0")));
        root.items.push(Item::Line(Line::new("PRODID", &[], PRODUCT)));
        // METHOD would turn a saved calendar into an invitation.
        let ours = |line: &&Line| !matches!(line.name(), "VERSION" | "PRODID" | "METHOD");
        root.items.extend(self.lines.iter().filter(ours).cloned().map(Item::Line));
        let named = |name| root.line(name).map(|line| unescape(line.value()));
        if named("NAME").or_else(|| named("X-WR-CALNAME")).unwrap_or_default() != self.name {
            for name in ["NAME", "X-WR-CALNAME"] {
                root.replace(name, [Line::text(name, &self.name)]);
            }
        }
        let named = |name| root.line(name).map(|line| unescape(line.value()));
        if named("COLOR").or_else(|| named("X-APPLE-CALENDAR-COLOR")) != self.color {
            root.replace("COLOR", self.color.as_deref().map(|color| Line::text("COLOR", color)));
        }
        root.items.extend(self.zones.iter().cloned().map(Item::Component));
        for (name, (zone, first)) in self.zones_used() {
            let has_it = |z: &Component| z.line("TZID").is_some_and(|line| line.value() == name);
            if !self.zones.iter().any(has_it) {
                let block = zone.spelled_out().cloned();
                root.items.push(Item::Component(block.unwrap_or_else(|| zone_component(&zone, first))));
            }
        }
        for series in &self.series {
            for event in std::iter::once(series.event()).chain(series.changed()) {
                root.items.push(Item::Component(event.to_component()));
            }
        }
        root.items.extend(self.others.iter().cloned().map(Item::Component));
        let mut out = String::new();
        root.write(&mut out);
        out
    }

    /// A property of the file itself, such as `X-WR-CALDESC`.
    pub fn property(&self, name: &str) -> Option<String> {
        self.lines.iter().find(|line| line.name() == name).map(|line| unescape(line.value()))
    }

    /// Sets a property of the file itself. `name` has to be a plain word.
    pub fn set_property(&mut self, name: &str, value: &str) {
        self.lines.retain(|line| line.name() != name);
        self.lines.push(Line::text(name, value));
    }

    /// Every named zone in use, with the first year it is needed for.
    fn zones_used(&self) -> BTreeMap<String, (Zone, i16)> {
        let mut used: BTreeMap<String, (Zone, i16)> = BTreeMap::new();
        let events = self.series.iter().flat_map(|series| std::iter::once(series.event()).chain(series.changed()));
        for event in events {
            let end = match &event.ending {
                Ending::At(end) => Some(end),
                _ => None,
            };
            let extra = event.extra.iter().map(|extra| &extra.start);
            let all = [Some(&event.start), end, event.original_start.as_ref()].into_iter().flatten();
            for when in all.chain(&event.skipped).chain(extra) {
                if let When::Zoned(wall, zone) = when
                    && zone.name() != "UTC"
                {
                    let entry = used.entry(zone.name().to_owned()).or_insert_with(|| (zone.clone(), wall.year()));
                    entry.1 = entry.1.min(wall.year());
                }
            }
        }
        used
    }
}

/// One series as text, for keeping in a database. Zones that every system
/// knows are named and not spelled out, which makes this much shorter than a
/// file for other programs.
pub fn series_to_text(series: &Series) -> String {
    let mut root = Component::new("VCALENDAR");
    let file = CalendarFile::new("", vec![series.clone()]);
    for (zone, _) in file.zones_used().into_values() {
        root.items.extend(zone.spelled_out().cloned().map(Item::Component));
    }
    for event in std::iter::once(series.event()).chain(series.changed()) {
        root.items.push(Item::Component(event.to_component()));
    }
    let mut out = String::new();
    root.write(&mut out);
    out
}

/// Reads back what [`series_to_text`] wrote.
pub fn series_from_text(text: &str) -> Option<Series> {
    let mut file = CalendarFile::read(text.as_bytes(), &Limits::default()).ok()?;
    if file.series.len() == 1 { file.series.pop() } else { None }
}

fn close(block: Component, open: &mut [Component], roots: &mut Vec<Component>) {
    match open.last_mut() {
        Some(outer) => outer.items.push(Item::Component(block)),
        None => roots.push(block),
    }
}

/// Joins the lines that were folded. This has to happen on bytes, because
/// some programs fold in the middle of a letter.
fn unfold(bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let mut lines = bytes.split(|b| *b == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line)).peekable();
    std::iter::from_fn(move || {
        let mut line = lines.next()?.to_vec();
        while let Some(more) = lines.next_if(|next| matches!(next.first(), Some(b' ' | b'\t'))) {
            line.extend_from_slice(&more[1..]);
        }
        Some(line)
    })
}

/// A name for an event that has none. The same event gets the same name every
/// time, so importing a file twice does not double it.
fn made_up_uid(component: &Component) -> String {
    let mut text = String::new();
    component.write(&mut text);
    let hash = text
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}@no-uid.calendar.zohara.os")
}

/// The rules of a zone that a file spells out, for names nobody else knows.
/// Only the newest rules are used, which is right for anything recent.
fn zone_rules(zone: &Component) -> Option<TimeZone> {
    let newest = |name| {
        zone.components(name)
            .filter_map(|part| {
                let start = When::parse(part.line("DTSTART")?.value(), None)?.wall();
                let to = parse_offset(part.line("TZOFFSETTO")?.value())?;
                let rule = part.line("RRULE").and_then(|line| Rule::parse(line.value()).ok());
                Some((start, to, rule))
            })
            .max_by_key(|(start, ..)| *start)
    };
    let (standard, daylight) = (newest("STANDARD"), newest("DAYLIGHT"));
    let change = |(start, _, rule): &(jiff::civil::DateTime, _, Option<Rule>)| {
        let rule = rule.as_ref().filter(|r| r.frequency == Frequency::Yearly && r.end == RuleEnd::Never)?;
        let ([month], [day]) = (rule.months.as_slice(), rule.weekdays.as_slice()) else { return None };
        let week = match day.position? {
            -1 => 5,
            n @ 1..=4 => n,
            _ => return None,
        };
        let weekday = day.weekday.since(Weekday::Sunday);
        Some(format!("M{month}.{week}.{weekday}/{:02}:{:02}:{:02}", start.hour(), start.minute(), start.second()))
    };
    // This notation counts westward, the other way round from everybody else.
    let offset = |offset: jiff::tz::Offset| {
        let s = -offset.seconds();
        format!("{}{}:{:02}:{:02}", if s < 0 { "-" } else { "" }, s.abs() / 3600, s.abs() / 60 % 60, s.abs() % 60)
    };
    let base = standard.as_ref().or(daylight.as_ref())?.1;
    if let (Some(standard), Some(daylight)) = (&standard, &daylight)
        && let (Some(back), Some(forward)) = (change(standard), change(daylight))
    {
        let text = format!("<STD>{}<DST>{},{forward},{back}", offset(standard.1), offset(daylight.1));
        if let Ok(rules) = TimeZone::posix(&text) {
            return Some(rules);
        }
    }
    Some(TimeZone::fixed(base))
}

/// The years a written zone covers. Repeats beyond it use its last rules.
const ZONES_UNTIL: i16 = 2037;

/// Spells out a zone, as the standard asks, for programs that do not have it.
fn zone_component(zone: &Zone, first_year: i16) -> Component {
    let mut out = Component::new("VTIMEZONE");
    out.items.push(Item::Line(Line::new("TZID", &[], zone.name())));
    let rules = zone.rules();
    let year = |year: i16| {
        let start = jiff::civil::Date::new(year, 1, 1).ok()?.to_datetime(jiff::civil::Time::midnight());
        TimeZone::UTC.to_timestamp(start).ok()
    };
    // A year early, so that the first event is after the first change.
    let from = year(first_year.max(2) - 1).unwrap_or(Timestamp::MIN);
    let until = year(ZONES_UNTIL.max(first_year.saturating_add(1)) + 1).unwrap_or(Timestamp::MAX);

    let info = rules.to_offset_info(from);
    let start = info.offset().to_datetime(from);
    // Changes that look alike go in one block with a list of dates.
    type Kind = (bool, String, String, String);
    let mut blocks: Vec<(Kind, Vec<String>)> = vec![(
        (
            info.dst() == Dst::Yes,
            format_offset(info.offset()),
            format_offset(info.offset()),
            info.abbreviation().into(),
        ),
        vec![format_wall(start)],
    )];
    let mut before = info.offset();
    for change in rules.following(from).take_while(|change| change.timestamp() < until) {
        let kind = (
            change.dst() == Dst::Yes,
            format_offset(before),
            format_offset(change.offset()),
            change.abbreviation().to_owned(),
        );
        let wall = format_wall(before.to_datetime(change.timestamp()));
        match blocks.iter_mut().find(|(other, _)| *other == kind) {
            Some((_, walls)) => walls.push(wall),
            None => blocks.push((kind, vec![wall])),
        }
        before = change.offset();
    }
    for ((dst, offset_from, offset_to, name), walls) in blocks {
        let mut block = Component::new(if dst { "DAYLIGHT" } else { "STANDARD" });
        let mut line = |name, value: &str| block.items.push(Item::Line(Line::new(name, &[], value)));
        line("DTSTART", &walls[0]);
        line("TZOFFSETFROM", &offset_from);
        line("TZOFFSETTO", &offset_to);
        line("TZNAME", &name);
        if walls.len() > 1 {
            line("RDATE", &walls[1..].join(","));
        }
        out.items.push(Item::Component(block));
    }
    out
}
