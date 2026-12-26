//! Keeps calendars and events in one SQLite file.
//!
//! Every event is stored as the calendar text it came as, with the few fields
//! that are searched beside it. Every change gets a revision number and
//! remembers what was there before, which is what undo and "restore a deleted
//! event" are made of.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use zohara_calendar_core::Series;
use zohara_calendar_core::ics::{series_from_text, series_to_text};

/// How long a change can be undone and a deleted event restored.
pub const KEEP_DAYS: i64 = 30;

const SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE calendars (id TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE events (
    id TEXT PRIMARY KEY,
    calendar TEXT NOT NULL,
    revision INTEGER NOT NULL,
    uid TEXT NOT NULL,
    starts INTEGER NOT NULL,
    ends INTEGER,
    reminds INTEGER NOT NULL,
    words TEXT NOT NULL,
    data TEXT NOT NULL
) STRICT;
CREATE INDEX events_by_time ON events (starts, ends);
CREATE INDEX events_by_uid ON events (uid);
CREATE TABLE changes (
    revision INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    app TEXT NOT NULL,
    what TEXT NOT NULL
) STRICT;
CREATE TABLE changed (
    revision INTEGER NOT NULL,
    step INTEGER NOT NULL,
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    before TEXT,
    after TEXT,
    PRIMARY KEY (revision, step)
) STRICT, WITHOUT ROWID;
CREATE TABLE access (app TEXT PRIMARY KEY, name TEXT NOT NULL, allowed INTEGER NOT NULL, denied INTEGER NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE snoozed (event TEXT NOT NULL, occurrence TEXT NOT NULL, until INTEGER NOT NULL, PRIMARY KEY (event, occurrence)) STRICT, WITHOUT ROWID;
PRAGMA user_version = 1;
";

#[derive(Debug)]
pub enum Error {
    /// The file is damaged. Nothing in it should be trusted.
    Damaged(String),
    /// It was written by a newer version of the program.
    TooNew,
    NoSuchCalendar,
    NoSuchEvent,
    /// It has changed since, so this would throw away somebody's work.
    Conflict,
    /// The change is too old to be undone, or never happened.
    NoSuchChange,
    /// The last calendar cannot be deleted.
    LastCalendar,
    Database(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Damaged(why) => write!(f, "the calendar file is damaged: {why}"),
            Error::TooNew => f.write_str("the calendar file was written by a newer version"),
            Error::NoSuchCalendar => f.write_str("there is no such calendar"),
            Error::NoSuchEvent => f.write_str("there is no such event"),
            Error::Conflict => f.write_str("it has been changed in the meantime"),
            Error::NoSuchChange => f.write_str("that change cannot be undone any more"),
            Error::LastCalendar => f.write_str("the last calendar cannot be deleted"),
            Error::Database(error) => write!(f, "the calendar file could not be used: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
        match error.sqlite_error_code() {
            Some(DatabaseCorrupt | NotADatabase) => Error::Damaged(error.to_string()),
            _ => Error::Database(error),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    #[serde(default)]
    pub hidden: bool,
    /// Minutes before the start, for new events with a time.
    #[serde(default)]
    pub reminders: Vec<i32>,
    /// Minutes before midnight, for new events of a whole day.
    #[serde(default)]
    pub day_reminders: Vec<i32>,
    /// Set for a calendar that is a copy of one on the internet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// Where a copied calendar comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// The connected account, by the id this computer gave it.
    pub account: String,
    /// What the account calls the calendar.
    pub remote: String,
    /// Its colour there, to notice when only that one changes.
    pub color: String,
}

impl Calendar {
    pub fn new(name: impl Into<String>, color: impl Into<String>) -> Self {
        Calendar {
            id: new_id(),
            name: name.into(),
            color: color.into(),
            hidden: false,
            reminders: vec![15],
            day_reminders: Vec::new(),
            source: None,
        }
    }
}

/// An event as it is kept, with all its repeats.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub calendar: String,
    /// The change that last touched it.
    pub revision: u64,
    pub series: Arc<Series>,
}

/// One change that can be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Past {
    pub revision: u64,
    pub at: Timestamp,
    pub app: String,
    /// "Added Dentist", in words a person can read.
    pub what: String,
}

/// An event that was deleted and can come back.
#[derive(Clone, Debug)]
pub struct Deleted {
    pub past: Past,
    pub event: String,
    pub series: Series,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub allowed: u32,
    pub denied: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snooze {
    pub event: String,
    pub occurrence: String,
    pub until: Timestamp,
}

/// A row as undo keeps it: which calendar, and the text.
#[derive(Serialize, Deserialize)]
struct Kept {
    calendar: String,
    data: String,
}

pub struct Store {
    db: Connection,
    cache: HashMap<String, (u64, Arc<Series>)>,
}

/// Parsed events held in memory. Past this it starts over.
const CACHE: usize = 20_000;

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Store {
    /// Opens the file, or makes it with one calendar in it. Only one program
    /// can have it open.
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    /// A store that is gone when it is dropped, for tests.
    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(db: Connection) -> Result<Self> {
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // A change that was reported as saved has to survive a power cut.
        db.pragma_update(None, "synchronous", "FULL")?;
        let health: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if health != "ok" {
            return Err(Error::Damaged(health));
        }
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let mut store = Store { db, cache: HashMap::new() };
        match version {
            0 => {
                store.db.execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))?;
                store.change("", "Started the calendar", |change| {
                    change.put_calendar(&Calendar::new("Personal", "#4c8dff"))
                })?;
            }
            1 => {}
            _ => return Err(Error::TooNew),
        }
        Ok(store)
    }

    pub fn revision(&self) -> Result<u64> {
        Ok(self.meta("revision")?.and_then(|text| text.parse().ok()).unwrap_or(0))
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        let mut query = self.db.prepare_cached("SELECT value FROM meta WHERE key = ?1")?;
        Ok(query.query_row([key], |row| row.get(0)).optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO meta VALUES (?1, ?2)", [key, value])?;
        Ok(())
    }

    pub fn forget_meta(&self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn calendars(&self) -> Result<Vec<Calendar>> {
        let mut query = self.db.prepare_cached("SELECT id, data FROM calendars ORDER BY position, id")?;
        let rows = query.query_map([], calendar_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn calendar(&self, id: &str) -> Result<Calendar> {
        let mut query = self.db.prepare_cached("SELECT id, data FROM calendars WHERE id = ?1")?;
        query.query_row([id], calendar_row).optional()?.ok_or(Error::NoSuchCalendar)
    }

    /// Where new events go when nobody says.
    pub fn default_calendar(&self) -> Result<Calendar> {
        if let Some(id) = self.meta("default_calendar")?
            && let Ok(calendar) = self.calendar(&id)
            && calendar.source.is_none()
        {
            return Ok(calendar);
        }
        self.calendars()?.into_iter().find(|calendar| calendar.source.is_none()).ok_or(Error::NoSuchCalendar)
    }

    pub fn entry(&mut self, id: &str) -> Result<Entry> {
        let row = self
            .db
            .prepare_cached("SELECT id, calendar, revision, data FROM events WHERE id = ?1")?
            .query_row([id], raw_row)
            .optional()?;
        self.parse(row.ok_or(Error::NoSuchEvent)?).ok_or(Error::NoSuchEvent)
    }

    /// Every event that might happen in the window. The caller works out
    /// whether and when.
    pub fn between(&mut self, from: Timestamp, to: Timestamp) -> Result<Vec<Entry>> {
        self.entries(
            "SELECT id, calendar, revision, data FROM events WHERE starts < ?2 AND (ends IS NULL OR ends >= ?1)",
            params![from.as_second(), to.as_second().saturating_add(1)],
        )
    }

    /// Like [`Store::between`], for events that have a reminder.
    pub fn reminding(&mut self, from: Timestamp, to: Timestamp) -> Result<Vec<Entry>> {
        self.entries(
            "SELECT id, calendar, revision, data FROM events
             WHERE reminds >= 0 AND starts - reminds < ?2 AND (ends IS NULL OR ends + reminds >= ?1)",
            params![from.as_second(), to.as_second().saturating_add(1)],
        )
    }

    pub fn in_calendar(&mut self, calendar: &str) -> Result<Vec<Entry>> {
        self.entries(
            "SELECT id, calendar, revision, data FROM events WHERE calendar = ?1 ORDER BY starts, id",
            [calendar],
        )
    }

    pub fn with_uid(&mut self, calendar: &str, uid: &str) -> Result<Vec<Entry>> {
        self.entries(
            "SELECT id, calendar, revision, data FROM events WHERE uid = ?2 AND calendar = ?1",
            [calendar, uid],
        )
    }

    /// Events with all the words in their title, place or notes, newest first.
    pub fn search(&mut self, text: &str, limit: usize) -> Result<Vec<Entry>> {
        let words: Vec<String> = text.split_whitespace().take(16).map(str::to_lowercase).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let tests: Vec<String> = (1..=words.len()).map(|n| format!("instr(words, ?{n}) > 0")).collect();
        let sql = format!(
            "SELECT id, calendar, revision, data FROM events WHERE {} ORDER BY ends IS NOT NULL, ends DESC, id LIMIT {limit}",
            tests.join(" AND ")
        );
        self.entries(&sql, rusqlite::params_from_iter(words))
    }

    fn entries(&mut self, sql: &str, values: impl rusqlite::Params) -> Result<Vec<Entry>> {
        let rows: Vec<Raw> = {
            let mut query = self.db.prepare_cached(sql)?;
            query.query_map(values, raw_row)?.collect::<rusqlite::Result<_>>()?
        };
        Ok(rows.into_iter().filter_map(|row| self.parse(row)).collect())
    }

    fn parse(&mut self, (id, calendar, revision, data): Raw) -> Option<Entry> {
        if let Some((known, series)) = self.cache.get(&id)
            && *known == revision
        {
            return Some(Entry { id, calendar, revision, series: series.clone() });
        }
        let series = Arc::new(series_from_text(&data)?);
        if self.cache.len() >= CACHE {
            self.cache.clear();
        }
        self.cache.insert(id.clone(), (revision, series.clone()));
        Some(Entry { id, calendar, revision, series })
    }

    /// Makes one change out of any number of steps: all of them happen, or
    /// none. Returns the new revision, which can be given to `undo`.
    pub fn change<T>(
        &mut self,
        app: &str,
        what: &str,
        steps: impl FnOnce(&mut Change<'_>) -> Result<T>,
    ) -> Result<(T, u64)> {
        self.make(Some((app, what)), steps)
    }

    /// Like [`Store::change`], for copies of what is kept somewhere else.
    /// It cannot be undone, and does not show up among the person's changes.
    pub fn copy<T>(&mut self, steps: impl FnOnce(&mut Change<'_>) -> Result<T>) -> Result<(T, u64)> {
        self.make(None, steps)
    }

    fn make<T>(
        &mut self,
        noted: Option<(&str, &str)>,
        steps: impl FnOnce(&mut Change<'_>) -> Result<T>,
    ) -> Result<(T, u64)> {
        let old = self.revision()?;
        let revision = old + 1;
        let tx = self.db.transaction()?;
        let mut change = Change { tx: &tx, revision, steps: 0, noted: noted.is_some() };
        let result = steps(&mut change)?;
        if change.steps == 0 {
            return Ok((result, old));
        }
        if let Some((app, what)) = noted {
            let at = Timestamp::now().as_second();
            tx.execute("INSERT INTO changes VALUES (?1, ?2, ?3, ?4)", params![revision as i64, at, app, what])?;
        }
        tx.execute("INSERT OR REPLACE INTO meta VALUES ('revision', ?1)", [revision.to_string()])?;
        tx.commit()?;
        Ok((result, revision))
    }

    /// Takes a change back, as a new change. Undoing that one is redo.
    pub fn undo(&mut self, revision: u64, app: &str) -> Result<u64> {
        let what: Option<String> = self
            .db
            .query_row("SELECT what FROM changes WHERE revision = ?1", [revision as i64], |row| row.get(0))
            .optional()?;
        let what = what.ok_or(Error::NoSuchChange)?;
        type Step = (String, String, Option<String>, Option<String>);
        let steps: Vec<Step> = self
            .db
            .prepare("SELECT kind, id, before, after FROM changed WHERE revision = ?1 ORDER BY step DESC")?
            .query_map([revision as i64], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let title = match what.strip_prefix("Undid: ") {
            Some(first) => first.to_owned(),
            None => format!("Undid: {what}"),
        };
        let ((), new) = self.change(app, &title, |change| {
            for (kind, id, before, after) in steps {
                if change.kept(&kind, &id)? != after {
                    return Err(Error::Conflict);
                }
                change.put_kept(&kind, &id, before)?;
            }
            if change.count_calendars()? == 0 { Err(Error::LastCalendar) } else { Ok(()) }
        })?;
        Ok(new)
    }

    /// The latest changes, newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<Past>> {
        let mut query =
            self.db.prepare_cached("SELECT revision, at, app, what FROM changes ORDER BY revision DESC LIMIT ?1")?;
        let rows = query.query_map([limit as i64], past_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Events that are gone and can be brought back by undoing the change that
    /// deleted them, newest first.
    pub fn deleted(&self) -> Result<Vec<Deleted>> {
        let mut query = self.db.prepare_cached(
            "SELECT c.revision, c.at, c.app, c.what, d.id, d.before FROM changed d JOIN changes c USING (revision)
             WHERE d.kind = 'event' AND d.after IS NULL AND d.before IS NOT NULL
               AND d.id NOT IN (SELECT id FROM events)
               AND NOT EXISTS (SELECT 1 FROM changed l WHERE l.id = d.id AND l.revision > d.revision)
             ORDER BY c.revision DESC LIMIT 1000",
        )?;
        let rows = query.query_map([], |row| Ok((past_row(row)?, row.get(4)?, row.get::<_, String>(5)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (past, event, before) = row?;
            let kept: Option<Kept> = serde_json::from_str(&before).ok();
            if let Some(series) = kept.and_then(|kept| series_from_text(&kept.data)) {
                out.push(Deleted { past, event, series });
            }
        }
        Ok(out)
    }

    /// Forgets changes that are too old to undo.
    pub fn forget_old(&self, now: Timestamp) -> Result<()> {
        let limit = now.as_second() - KEEP_DAYS * 86_400;
        self.db
            .execute("DELETE FROM changed WHERE revision IN (SELECT revision FROM changes WHERE at < ?1)", [limit])?;
        self.db.execute("DELETE FROM changes WHERE at < ?1", [limit])?;
        Ok(())
    }

    pub fn access(&self, app: &str) -> Result<Access> {
        let mut query = self.db.prepare_cached("SELECT allowed, denied FROM access WHERE app = ?1")?;
        let found =
            query.query_row([app], |row| Ok(Access { allowed: row.get(0)?, denied: row.get(1)? })).optional()?;
        Ok(found.unwrap_or_default())
    }

    pub fn set_access(&self, app: &str, name: &str, access: Access) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO access VALUES (?1, ?2, ?3, ?4)",
            params![app, name, access.allowed, access.denied],
        )?;
        Ok(())
    }

    pub fn forget_access(&self, app: &str) -> Result<()> {
        self.db.execute("DELETE FROM access WHERE app = ?1", [app])?;
        Ok(())
    }

    /// Every app that has asked, with the name it goes by.
    pub fn apps(&self) -> Result<Vec<(String, String, Access)>> {
        let mut query = self.db.prepare_cached("SELECT app, name, allowed, denied FROM access ORDER BY name, app")?;
        let rows = query.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, Access { allowed: row.get(2)?, denied: row.get(3)? }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn snooze(&self, snooze: &Snooze) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO snoozed VALUES (?1, ?2, ?3)",
            params![snooze.event, snooze.occurrence, snooze.until.as_second()],
        )?;
        Ok(())
    }

    pub fn end_snooze(&self, event: &str, occurrence: &str) -> Result<()> {
        self.db.execute("DELETE FROM snoozed WHERE event = ?1 AND occurrence = ?2", [event, occurrence])?;
        Ok(())
    }

    /// Everything snoozed, the soonest first.
    pub fn snoozed(&self) -> Result<Vec<Snooze>> {
        let mut query = self.db.prepare_cached("SELECT event, occurrence, until FROM snoozed ORDER BY until")?;
        let rows = query.query_map([], |row| {
            let until = Timestamp::from_second(row.get(2)?).unwrap_or(Timestamp::MIN);
            Ok(Snooze { event: row.get(0)?, occurrence: row.get(1)?, until })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

type Raw = (String, String, u64, String);

fn raw_row(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64, row.get(3)?))
}

fn past_row(row: &Row<'_>) -> rusqlite::Result<Past> {
    Ok(Past {
        revision: row.get::<_, i64>(0)? as u64,
        at: Timestamp::from_second(row.get(1)?).unwrap_or(Timestamp::MIN),
        app: row.get(2)?,
        what: row.get(3)?,
    })
}

fn calendar_row(row: &Row<'_>) -> rusqlite::Result<Calendar> {
    let data: String = row.get(1)?;
    let mut calendar: Calendar = serde_json::from_str(&data)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
    calendar.id = row.get(0)?;
    Ok(calendar)
}

/// The steps of one change while it is being made.
pub struct Change<'a> {
    tx: &'a rusqlite::Transaction<'a>,
    revision: u64,
    steps: i64,
    /// Whether to remember how it was before.
    noted: bool,
}

impl Change<'_> {
    /// Adds an event under a new id.
    pub fn add(&mut self, calendar: &str, series: &Series) -> Result<String> {
        let id = new_id();
        self.put(&id, calendar, series)?;
        Ok(id)
    }

    /// Writes an event under `id`, whether it was there or not.
    pub fn put(&mut self, id: &str, calendar: &str, series: &Series) -> Result<()> {
        if self.kept("calendar", calendar)?.is_none() {
            return Err(Error::NoSuchCalendar);
        }
        let kept = Kept { calendar: calendar.into(), data: series_to_text(series) };
        self.put_kept("event", id, Some(to_json(&kept)))
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.put_kept("event", id, None)
    }

    pub fn put_calendar(&mut self, calendar: &Calendar) -> Result<()> {
        self.put_kept("calendar", &calendar.id, Some(to_json(calendar)))
    }

    /// Removes a calendar and everything in it.
    pub fn remove_calendar(&mut self, id: &str) -> Result<()> {
        let Some(data) = self.kept("calendar", id)? else { return Err(Error::NoSuchCalendar) };
        if !is_copy(&data) && self.count_calendars()? == 1 {
            return Err(Error::LastCalendar);
        }
        let events: Vec<String> = self
            .tx
            .prepare("SELECT id FROM events WHERE calendar = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for event in events {
            self.remove(&event)?;
        }
        self.put_kept("calendar", id, None)
    }

    /// The person's own ones, without copies.
    fn count_calendars(&self) -> Result<usize> {
        let mut query = self.tx.prepare_cached("SELECT data FROM calendars")?;
        let all = query.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(all.iter().filter(|data| !is_copy(data)).count())
    }

    fn kept(&self, kind: &str, id: &str) -> Result<Option<String>> {
        Ok(if kind == "calendar" {
            let mut query = self.tx.prepare_cached("SELECT data FROM calendars WHERE id = ?1")?;
            query.query_row([id], |row| row.get(0)).optional()?
        } else {
            let mut query = self.tx.prepare_cached("SELECT calendar, data FROM events WHERE id = ?1")?;
            let kept = query.query_row([id], |row| Ok(Kept { calendar: row.get(0)?, data: row.get(1)? })).optional()?;
            kept.as_ref().map(to_json)
        })
    }

    /// Puts a row in the state described by `after`, and notes how it was.
    fn put_kept(&mut self, kind: &str, id: &str, after: Option<String>) -> Result<()> {
        let before = self.kept(kind, id)?;
        if before == after {
            return Ok(());
        }
        let broken = |_| Error::Damaged("an old change cannot be read".into());
        match (kind, &after) {
            ("calendar", None) => {
                self.tx.execute("DELETE FROM calendars WHERE id = ?1", [id])?;
            }
            ("calendar", Some(data)) => {
                self.tx.execute(
                    "INSERT INTO calendars VALUES (?1, (SELECT coalesce(max(position), 0) + 1 FROM calendars), ?2)
                     ON CONFLICT (id) DO UPDATE SET data = excluded.data",
                    [id, data],
                )?;
            }
            (_, None) => {
                self.tx.execute("DELETE FROM events WHERE id = ?1", [id])?;
            }
            (_, Some(kept)) => {
                let kept: Kept = serde_json::from_str(kept).map_err(broken)?;
                let series = series_from_text(&kept.data).ok_or(Error::NoSuchEvent)?;
                let (starts, ends) = series.bounds();
                self.tx
                    .prepare_cached("INSERT OR REPLACE INTO events VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?
                    .execute(params![
                        id,
                        kept.calendar,
                        self.revision as i64,
                        series.uid(),
                        starts.as_second(),
                        ends.map(|ends| ends.as_second()),
                        series.reminder_reach().unwrap_or(-1),
                        words(&series),
                        kept.data
                    ])?;
            }
        }
        self.steps += 1;
        if !self.noted {
            return Ok(());
        }
        self.tx.prepare_cached("INSERT INTO changed VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?.execute(params![
            self.revision as i64,
            self.steps,
            kind,
            id,
            before,
            after
        ])?;
        Ok(())
    }
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("plain text and numbers always fit in JSON")
}

fn is_copy(calendar: &str) -> bool {
    serde_json::from_str::<Calendar>(calendar).is_ok_and(|calendar| calendar.source.is_some())
}

/// What search looks through.
fn words(series: &Series) -> String {
    let mut text = String::new();
    for event in std::iter::once(series.event()).chain(series.changed()) {
        for part in [&event.title, &event.location, &event.description] {
            text.push_str(part);
            text.push('\n');
        }
    }
    text.to_lowercase()
}
