//! Copies of calendars from connected accounts. Another program fetches them;
//! this one only keeps them, and lets nobody change them.

use std::collections::{HashMap, HashSet};

use zohara_calendar_client::{Error, RemoteCalendar};
use zohara_calendar_core::{CalendarFile, Limits};
use zohara_calendar_store::{Calendar, Source};

use crate::state::{State, check_color, failure};

type Result<T> = std::result::Result<T, Error>;

/// The most calendars that are kept of one account.
const MAX_OF_ACCOUNT: usize = 250;
const USUAL_COLOR: &str = "#4c8dff";

fn name_key(account: &str) -> String {
    format!("account:{account}")
}

impl State {
    pub fn account_name(&self, account: &str) -> Result<String> {
        Ok(self.store.meta(&name_key(account)).map_err(failure)?.unwrap_or_default())
    }

    fn of_account(&self, account: &str) -> Result<Vec<Calendar>> {
        let all = self.store.calendars().map_err(failure)?;
        let is_of = |calendar: &Calendar| calendar.source.as_ref().is_some_and(|source| source.account == account);
        Ok(all.into_iter().filter(is_of).collect())
    }

    /// Makes the calendars of an account the ones it has now. Says whether
    /// anything changed.
    pub fn put_account(&mut self, account: &str, name: &str, wanted: &[RemoteCalendar]) -> Result<bool> {
        if account.is_empty() || name.is_empty() {
            return Err(Error::Invalid("an account needs an id and a name".into()));
        }
        let before = self.store.revision().map_err(failure)?;
        self.store.set_meta(&name_key(account), name).map_err(failure)?;
        let mut known: HashMap<String, Calendar> = HashMap::new();
        for calendar in self.of_account(account)? {
            if let Some(source) = &calendar.source {
                known.insert(source.remote.clone(), calendar);
            }
        }
        let ((), after) = self
            .store
            .copy(|change| {
                for new in wanted.iter().take(MAX_OF_ACCOUNT) {
                    let color = new.color.to_lowercase();
                    let color = if check_color(&color).is_ok() { color } else { USUAL_COLOR.to_owned() };
                    let source = Source { account: account.into(), remote: new.remote.clone(), color: color.clone() };
                    let mut calendar = known.remove(&new.remote).unwrap_or_else(|| {
                        let mut calendar = Calendar::new("", &*color);
                        calendar.hidden = new.hidden;
                        calendar.reminders.clear();
                        calendar.source = Some(source.clone());
                        calendar
                    });
                    calendar.name = new.name.chars().filter(|c| !c.is_control()).take(100).collect();
                    if calendar.name.trim().is_empty() {
                        calendar.name = name.to_owned();
                    }
                    // A colour chosen here stays until it changes over there.
                    if calendar.source.as_ref() != Some(&source) {
                        calendar.color = color;
                        calendar.source = Some(source);
                    }
                    change.put_calendar(&calendar)?;
                }
                known.values().try_for_each(|gone| change.remove_calendar(&gone.id))
            })
            .map_err(failure)?;
        Ok(after != before)
    }

    pub fn hidden_of_account(&self, account: &str) -> Result<Vec<String>> {
        let hidden = self.of_account(account)?.into_iter().filter(|calendar| calendar.hidden);
        Ok(hidden.filter_map(|calendar| Some(calendar.source?.remote)).collect())
    }

    /// Makes the copy of a calendar hold exactly what is in the file.
    pub fn put_account_events(&mut self, account: &str, remote: &str, file: &[u8]) -> Result<u32> {
        let calendars = self.of_account(account)?;
        let calendar = calendars.iter().find(|c| c.source.as_ref().is_some_and(|source| source.remote == remote));
        let calendar = calendar.ok_or_else(|| Error::NotFound("the account has no such calendar".into()))?;
        let file = CalendarFile::read(file, &Limits::default()).map_err(|error| Error::Invalid(error.to_string()))?;
        let mut old: HashMap<String, _> = HashMap::new();
        let mut twice = Vec::new();
        for entry in self.store.in_calendar(&calendar.id).map_err(failure)? {
            if let Some(entry) = old.insert(entry.series.uid().to_owned(), entry) {
                twice.push(entry.id);
            }
        }
        let mut seen = HashSet::new();
        let mut count = 0;
        self.store
            .copy(|change| {
                for series in file.series.iter().filter(|series| seen.insert(series.uid())) {
                    match old.remove(series.uid()) {
                        Some(entry) if *entry.series == *series => continue,
                        // It keeps its id, so that a reminder still finds it.
                        Some(entry) => change.put(&entry.id, &calendar.id, series)?,
                        None => drop(change.add(&calendar.id, series)?),
                    }
                    count += 1;
                }
                for id in old.values().map(|entry| &entry.id).chain(&twice) {
                    change.remove(id)?;
                    count += 1;
                }
                Ok(())
            })
            .map_err(failure)?;
        Ok(count)
    }

    pub fn remove_account(&mut self, account: &str) -> Result<()> {
        let calendars = self.of_account(account)?;
        self.store
            .copy(|change| calendars.iter().try_for_each(|calendar| change.remove_calendar(&calendar.id)))
            .map_err(failure)?;
        self.store.forget_meta(&name_key(account)).map_err(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zohara_calendar_client::{CalendarChanges, Changes};
    use zohara_calendar_store::Store;

    fn remote(id: &str, name: &str, color: &str) -> RemoteCalendar {
        RemoteCalendar { remote: id.into(), name: name.into(), color: color.into(), hidden: id == "holidays" }
    }

    fn file(events: &[(&str, &str)]) -> Vec<u8> {
        let one = |(uid, title): &(&str, &str)| {
            format!("BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART:20270105T090000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\n")
        };
        let events: String = events.iter().map(one).collect();
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{events}END:VCALENDAR\r\n").into_bytes()
    }

    #[test]
    fn copies_follow_the_account_and_nothing_else() {
        let mut state = State { store: Store::in_memory().unwrap() };
        let (mine, _) = state
            .create_event(
                "",
                "",
                &Changes { start: Some("2027-01-05".into()), title: Some("Mine".into()), ..Changes::default() },
            )
            .unwrap();
        let history = state.past(100).unwrap();
        let both = [remote("a", "Work", "#112233"), remote("holidays", "Days", "red")];
        assert!(state.put_account("1", "sara@example.com", &both).unwrap());
        assert!(!state.put_account("1", "sara@example.com", &both).unwrap());
        let calendars: Vec<_> = state.calendars().unwrap().into_iter().filter(|c| !c.account.is_empty()).collect();
        assert_eq!(calendars.len(), 2);
        assert!(calendars.iter().all(|c| c.read_only && !c.default && c.account == "sara@example.com"));
        assert_eq!((calendars[0].hidden, calendars[1].hidden), (false, true));
        assert_eq!(calendars[1].color, USUAL_COLOR);
        let work = calendars[0].id.clone();

        assert_eq!(state.put_account_events("1", "a", &file(&[("x", "Meeting"), ("y", "Lunch")])).unwrap(), 2);
        assert_eq!(state.put_account_events("1", "a", &file(&[("x", "Meeting"), ("y", "Lunch")])).unwrap(), 0);
        let found = state.search("meeting", 5).unwrap();
        assert!(found[0].read_only && found[0].calendar == work);
        let id = found[0].id.clone();
        assert!(state.event(&id, "").unwrap().read_only);
        assert_eq!(state.put_account_events("1", "a", &file(&[("x", "Meeting 2")])).unwrap(), 2);
        assert_eq!(state.search("meeting", 5).unwrap()[0].id, id);
        assert!(state.search("lunch", 5).unwrap().is_empty());
        assert!(state.put_account_events("1", "b", &file(&[])).is_err());

        // Nobody changes a copy, or puts anything into it.
        let title = Changes { title: Some("x".into()), ..Changes::default() };
        assert!(state.update_event("", &id, "", "all", 0, &title).is_err());
        assert!(state.delete_event("", &id, "", "all", 0).is_err());
        assert!(state.create_event("", &work, &Changes { start: Some("2027-01-05".into()), ..title }).is_err());
        let there = Changes { calendar: Some(work.clone()), ..Changes::default() };
        assert!(state.update_event("", &mine, "", "all", 0, &there).is_err());
        assert!(state.import("", &work, &file(&[("z", "z")]), true).is_err());
        assert!(state.delete_calendar("", &work).is_err());
        let name = CalendarChanges { name: Some("x".into()), ..CalendarChanges::default() };
        assert!(state.put_calendar("", Some(&work), &name).is_err());
        assert_eq!(state.past(100).unwrap(), history);

        // Its colour here is the person's, until it changes over there.
        let color = CalendarChanges { color: Some("#abcdef".into()), hidden: Some(true), ..CalendarChanges::default() };
        state.put_calendar("", Some(&work), &color).unwrap();
        state.put_account("1", "sara@example.com", &both).unwrap();
        let look = |state: &State| {
            let work = state.calendars().unwrap().into_iter().find(|c| c.id == work).unwrap();
            (work.color, work.hidden, work.name)
        };
        assert_eq!(look(&state), ("#abcdef".into(), true, "Work".into()));
        assert_eq!(state.hidden_of_account("1").unwrap(), ["a", "holidays"]);
        assert!(state.hidden_of_account("2").unwrap().is_empty());
        state.put_account("1", "sara@example.com", &[remote("a", "Job", "#445566")]).unwrap();
        assert_eq!(look(&state), ("#445566".into(), true, "Job".into()));
        assert_eq!(state.calendars().unwrap().iter().filter(|c| !c.account.is_empty()).count(), 1);

        // The last calendar of their own stays the last one.
        let own = state.store.default_calendar().unwrap().id;
        assert!(state.delete_calendar("", &own).is_err());
        state.remove_account("1").unwrap();
        assert!(state.calendars().unwrap().iter().all(|c| c.account.is_empty()));
        assert!(state.search("meeting", 5).unwrap().is_empty());
        assert_eq!(state.search("mine", 5).unwrap().len(), 1);
    }
}
