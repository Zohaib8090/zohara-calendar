//! A copy of every calendar as `.ics` files, once a day.
//!
//! The copies are ordinary calendar files, so they are of use even without
//! this program. If the database is ever damaged, the service starts again
//! from the newest copy.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use jiff::civil::Date;
use zohara_calendar_core::{CalendarFile, Limits};
use zohara_calendar_store::{Calendar, Error, Store};

/// How many days of copies are kept.
const KEEP: usize = 14;
const REVISION: &str = "backup_revision";

/// Makes today's copy, unless there is one or nothing has changed.
pub fn daily(store: &mut Store, folder: &Path, today: Date) -> io::Result<bool> {
    let failed = |error: Error| io::Error::other(error.to_string());
    let revision = store.revision().map_err(failed)?.to_string();
    let target = folder.join(today.to_string());
    if target.exists() || store.meta(REVISION).map_err(failed)?.as_deref() == Some(&revision) {
        return Ok(false);
    }
    // Written under another name first, so that half a copy never looks like
    // a whole one.
    let partial = folder.join("partial");
    if partial.exists() {
        fs::remove_dir_all(&partial)?;
    }
    fs::create_dir_all(&partial)?;
    let default = store.default_calendar().map_err(failed)?.id;
    for calendar in store.calendars().map_err(failed)? {
        // The account still has these, and they are fetched again.
        if calendar.source.is_some() {
            continue;
        }
        let entries = store.in_calendar(&calendar.id).map_err(failed)?;
        let mut file = CalendarFile::new(calendar.name.clone(), entries.iter().map(|e| (*e.series).clone()).collect());
        file.color = Some(calendar.color.clone());
        let minutes = |list: &[i32]| list.iter().map(i32::to_string).collect::<Vec<_>>().join(" ");
        file.set_property("X-ZOHARA-ID", &calendar.id);
        file.set_property("X-ZOHARA-HIDDEN", if calendar.hidden { "1" } else { "0" });
        file.set_property("X-ZOHARA-DEFAULT", if calendar.id == default { "1" } else { "0" });
        file.set_property("X-ZOHARA-REMINDERS", &minutes(&calendar.reminders));
        file.set_property("X-ZOHARA-DAY-REMINDERS", &minutes(&calendar.day_reminders));
        let mut out = fs::File::create(partial.join(file_name(&calendar)))?;
        out.write_all(file.write().as_bytes())?;
        out.sync_all()?;
    }
    fs::rename(&partial, &target)?;
    store.set_meta(REVISION, &revision).map_err(failed)?;
    for old in copies(folder)?.into_iter().rev().skip(KEEP) {
        fs::remove_dir_all(old)?;
    }
    Ok(true)
}

/// The copies there are, oldest first. Only folders named after a day count,
/// so nothing else in there is ever touched.
fn copies(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let is_day = entry.file_name().to_str().is_some_and(|name| name.len() == 10 && name.parse::<Date>().is_ok());
        if is_day && entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// A name a person can recognise, with enough of the id to be unique.
fn file_name(calendar: &Calendar) -> String {
    let name: String = calendar.name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
    let id: String = calendar.id.chars().filter(char::is_ascii_alphanumeric).take(12).collect();
    format!("{name}-{id}.ics")
}

/// What was done about a damaged database.
pub enum Recovery {
    NotNeeded,
    /// Started again from the copy of this day.
    From(String),
    /// There was no copy to start from.
    Empty,
}

/// Opens the store in `folder`. A damaged one is put aside, never deleted, and
/// a new one is filled from the newest copy.
pub fn open(folder: &Path) -> Result<(Store, Recovery), Error> {
    let path = folder.join("calendar.db");
    let error = match Store::open(&path) {
        Ok(store) => return Ok((store, Recovery::NotNeeded)),
        Err(error @ Error::Damaged(_)) => error,
        Err(error) => return Err(error),
    };
    eprintln!("{error}");
    let stamp = jiff::Timestamp::now().as_second();
    for ending in ["", "-wal", "-shm"] {
        let from = folder.join(format!("calendar.db{ending}"));
        let to = folder.join(format!("damaged-{stamp}.db{ending}"));
        match fs::rename(from, to) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(Error::Damaged(error.to_string())),
            _ => {}
        }
    }
    let mut store = Store::open(&path)?;
    for copy in copies(&folder.join("backups")).unwrap_or_default().into_iter().rev() {
        match restore(&mut store, &copy) {
            Ok(0) => {}
            Ok(_) => {
                let day = copy.file_name().map(|name| name.to_string_lossy().into_owned());
                return Ok((store, Recovery::From(day.unwrap_or_default())));
            }
            Err(error) => eprintln!("the copy in {} cannot be used: {error}", copy.display()),
        }
    }
    Ok((store, Recovery::Empty))
}

/// Fills an empty store from a copy, and says how many calendars there were.
fn restore(store: &mut Store, copy: &Path) -> io::Result<usize> {
    let failed = |error: Error| io::Error::other(error.to_string());
    let mut files = Vec::new();
    for entry in fs::read_dir(copy)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ending| ending == "ics") {
            files.push(CalendarFile::read(&fs::read(path)?, &Limits::default()).map_err(io::Error::other)?);
        }
    }
    if files.is_empty() {
        return Ok(0);
    }
    let blank = store.default_calendar().map_err(failed)?.id;
    let mut default = None;
    store
        .change("", "Restored from a copy", |change| {
            for file in &files {
                let minutes = |name| {
                    let text = file.property(name).unwrap_or_default();
                    text.split_whitespace().filter_map(|m| m.parse().ok()).collect::<Vec<i32>>()
                };
                let color = file.color.clone().unwrap_or_else(|| "#4c8dff".into());
                let mut calendar = Calendar::new(file.name.clone(), color);
                if let Some(id) = file.property("X-ZOHARA-ID") {
                    calendar.id = id;
                }
                calendar.hidden = file.property("X-ZOHARA-HIDDEN").as_deref() == Some("1");
                calendar.reminders = minutes("X-ZOHARA-REMINDERS");
                calendar.day_reminders = minutes("X-ZOHARA-DAY-REMINDERS");
                if file.property("X-ZOHARA-DEFAULT").as_deref() == Some("1") {
                    default = Some(calendar.id.clone());
                }
                change.put_calendar(&calendar)?;
                for series in &file.series {
                    change.add(&calendar.id, series)?;
                }
            }
            change.remove_calendar(&blank)
        })
        .map_err(failed)?;
    if let Some(default) = default {
        store.set_meta("default_calendar", &default).map_err(failed)?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;
    use zohara_calendar_client::{CalendarChanges, Changes};

    #[test]
    fn damage_is_repaired_from_the_newest_copy() {
        let folder = std::env::temp_dir().join(format!("zohara-backup-{}", uuid::Uuid::new_v4()));
        let backups = folder.join("backups");
        fs::create_dir_all(&backups).unwrap();
        fs::write(backups.join("my notes.txt"), "keep me").unwrap();
        let (store, _) = open(&folder).unwrap();
        let mut state = State { store };
        let study = CalendarChanges {
            name: Some("Study / کتاب".into()),
            color: Some("#E0A84B".into()),
            hidden: Some(true),
            default: Some(true),
            reminders: Some(vec![30, 1440]),
            ..CalendarChanges::default()
        };
        let (study, _) = state.put_calendar("", None, &study).unwrap();
        let day = |n: i8| jiff::civil::date(2027, 1, n);
        for n in 1..=16 {
            let start = Some(format!("2027-01-{n:02}T09:00:00[Asia/Karachi]"));
            let event = Changes { title: Some(format!("Exam {n}")), start, ..Changes::default() };
            state.create_event("", &study, &event).unwrap();
            assert!(daily(&mut state.store, &backups, day(n)).unwrap());
            assert!(!daily(&mut state.store, &backups, day(n)).unwrap(), "one copy a day");
        }
        assert!(!daily(&mut state.store, &backups, day(20)).unwrap(), "nothing has changed");
        assert_eq!(copies(&backups).unwrap().len(), KEEP);
        assert!(backups.join("my notes.txt").exists());
        let before = state.calendars().unwrap();
        drop(state);

        fs::write(folder.join("calendar.db"), "this is not a database").unwrap();
        // The newest copy is damaged as well.
        for file in fs::read_dir(backups.join("2027-01-16")).unwrap() {
            fs::write(file.unwrap().path(), "nor is this a calendar").unwrap();
        }
        let (store, recovery) = open(&folder).unwrap();
        assert!(matches!(recovery, Recovery::From(day) if day == "2027-01-15"));
        let mut state = State { store };
        let mut after = state.calendars().unwrap();
        after.sort_by_key(|calendar| calendar.id != before[0].id);
        assert_eq!(after, before);
        assert_eq!(state.store.in_calendar(&study).unwrap().len(), 15);
        assert!(
            fs::read_dir(&folder).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with("damaged-"))
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
