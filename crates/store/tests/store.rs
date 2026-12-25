use std::time::Instant;

use jiff::Timestamp;
use zohara_calendar_core::{Ending, Event, Reminder, Rule, Series, Span, When, Zone};
use zohara_calendar_store::{Calendar, Change, Entry, Error, Store, new_id};

fn now() -> Timestamp {
    "2026-12-25T00:00:00Z".parse().unwrap()
}

fn event(uid: &str, title: &str, day: &str) -> Series {
    let start = When::Zoned(format!("{day}T09:00").parse().unwrap(), Zone::named("Asia/Karachi").unwrap());
    let mut event = Event::new(uid, title, start, Ending::After(Span::hours(1)), now());
    event.reminders = vec![Reminder::before(Span::minutes(15))];
    Series::new(event)
}

fn store() -> (Store, String) {
    let store = Store::in_memory().unwrap();
    let id = store.default_calendar().unwrap().id;
    (store, id)
}

fn titles(entries: Vec<Entry>) -> Vec<String> {
    let mut titles: Vec<_> = entries.iter().map(|entry| entry.series.event().title.clone()).collect();
    titles.sort();
    titles
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[test]
fn starts_with_one_calendar() {
    let (store, id) = store();
    let calendars = store.calendars().unwrap();
    assert_eq!((calendars.len(), calendars[0].name.as_str(), &calendars[0].id), (1, "Personal", &id));
}

#[test]
fn finds_events_by_time() {
    let (mut store, calendar) = store();
    let mut daily = event("c", "Daily", "2026-01-01").event().clone();
    daily.rule = Some(Rule::daily());
    store
        .change("test", "", |change| {
            change.add(&calendar, &event("a", "January", "2027-01-05"))?;
            change.add(&calendar, &event("b", "March", "2027-03-05"))?;
            change.add(&calendar, &Series::new(daily))
        })
        .unwrap();
    let found = store.between(at("2027-01-01T00:00:00Z"), at("2027-01-31T00:00:00Z")).unwrap();
    assert_eq!(titles(found), ["Daily", "January"]);
    let due = store.reminding(at("2027-03-05T00:00:00Z"), at("2027-03-05T06:00:00Z")).unwrap();
    assert_eq!(titles(due), ["Daily", "March"]);
}

#[test]
fn undo_and_redo_anything() {
    let (mut store, calendar) = store();
    let (id, added) = store.change("test", "Added", |c| c.add(&calendar, &event("a", "One", "2027-01-05"))).unwrap();
    let ((), renamed) =
        store.change("test", "Renamed", |c| c.put(&id, &calendar, &event("a", "Two", "2027-01-05"))).unwrap();
    // An old change that something was built on cannot be pulled out.
    assert!(matches!(store.undo(added, "test"), Err(Error::Conflict)));
    let undone = store.undo(renamed, "test").unwrap();
    assert_eq!(store.entry(&id).unwrap().series.event().title, "One");
    store.undo(undone, "test").unwrap();
    assert_eq!(store.entry(&id).unwrap().series.event().title, "Two");
    assert!(matches!(store.undo(999, "test"), Err(Error::NoSuchChange)));
    let history: Vec<_> = store.history(3).unwrap().into_iter().map(|past| past.what).collect();
    assert_eq!(history, ["Renamed", "Undid: Renamed", "Renamed"]);
}

#[test]
fn a_deleted_event_can_come_back() {
    let (mut store, calendar) = store();
    let (id, _) = store.change("", "", |c| c.add(&calendar, &event("a", "Exam", "2027-01-05"))).unwrap();
    store.change("", "Deleted Exam", |c| c.remove(&id)).unwrap();
    assert!(matches!(store.entry(&id), Err(Error::NoSuchEvent)));
    let gone = store.deleted().unwrap();
    assert_eq!((gone.len(), gone[0].series.event().title.as_str()), (1, "Exam"));
    store.undo(gone[0].past.revision, "").unwrap();
    assert_eq!(store.entry(&id).unwrap().series.event().title, "Exam");
    assert!(store.deleted().unwrap().is_empty());
}

#[test]
fn a_deleted_calendar_comes_back_with_its_events() {
    let (mut store, personal) = store();
    assert!(matches!(store.change("", "", |c| c.remove_calendar(&personal)), Err(Error::LastCalendar)));
    let study = Calendar::new("Study", "#e0a84b");
    store
        .change("", "", |c| {
            c.put_calendar(&study)?;
            c.add(&study.id, &event("a", "Exam", "2027-01-05"))
        })
        .unwrap();
    let ((), deleted) = store.change("", "", |c| c.remove_calendar(&study.id)).unwrap();
    assert_eq!((store.calendars().unwrap().len(), store.in_calendar(&study.id).unwrap().len()), (1, 0));
    store.undo(deleted, "").unwrap();
    assert_eq!(store.calendar(&study.id).unwrap(), study);
    assert_eq!(titles(store.in_calendar(&study.id).unwrap()), ["Exam"]);
}

#[test]
fn a_change_that_fails_leaves_nothing_behind() {
    let (mut store, calendar) = store();
    let before = store.revision().unwrap();
    let result = store.change("", "", |c| {
        c.add(&calendar, &event("a", "One", "2027-01-05"))?;
        c.add("nowhere", &event("b", "Two", "2027-01-05"))
    });
    assert!(matches!(result, Err(Error::NoSuchCalendar)));
    assert_eq!((store.revision().unwrap(), store.in_calendar(&calendar).unwrap().len()), (before, 0));
    // Writing the same thing again is not a change.
    let (id, first) = store.change("", "", |c| c.add(&calendar, &event("a", "One", "2027-01-05"))).unwrap();
    let ((), same) = store.change("", "", |c| c.put(&id, &calendar, &event("a", "One", "2027-01-05"))).unwrap();
    assert_eq!(first, same);
}

#[test]
fn search_reads_titles_places_and_notes_in_any_script() {
    let (mut store, calendar) = store();
    let mut dentist = event("a", "Dentist 100%", "2027-01-05").event().clone();
    dentist.location = "Clifton, کراچی".into();
    store
        .change("", "", |c| {
            c.add(&calendar, &Series::new(dentist))?;
            c.add(&calendar, &event("b", "Exam", "2027-01-05"))
        })
        .unwrap();
    for (text, hits) in
        [("dent", 1), ("CLIFTON dentist", 1), ("کراچی", 1), ("0%", 1), ("100_", 0), ("' OR 1=1", 0), ("  ", 0)]
    {
        assert_eq!(store.search(text, 10).unwrap().len(), hits, "{text}");
    }
}

#[test]
fn old_changes_are_forgotten() {
    let (mut store, calendar) = store();
    let (_, revision) = store.change("", "", |c| c.add(&calendar, &event("a", "One", "2027-01-05"))).unwrap();
    let day = jiff::SignedDuration::from_hours(24);
    store.forget_old(Timestamp::now() + day * 29).unwrap();
    assert!(!store.history(10).unwrap().is_empty());
    store.forget_old(Timestamp::now() + day * 31).unwrap();
    assert!(matches!(store.undo(revision, ""), Err(Error::NoSuchChange)));
    assert_eq!(store.in_calendar(&calendar).unwrap().len(), 1);
}

#[test]
fn a_file_survives_and_damage_is_noticed() {
    let dir = std::env::temp_dir().join(format!("zohara-calendar-{}", new_id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("calendar.db");
    let mut store = Store::open(&path).unwrap();
    let calendar = store.default_calendar().unwrap().id;
    let add = |c: &mut Change<'_>| -> zohara_calendar_store::Result<()> {
        for n in 0..500 {
            c.add(&calendar, &event(&n.to_string(), "Kept", "2027-01-05"))?;
        }
        Ok(())
    };
    store.change("", "", add).unwrap();
    // A second program is kept out.
    assert!(Store::open(&path).is_err());
    drop(store);
    assert_eq!(Store::open(&path).unwrap().search("kept", 1000).unwrap().len(), 500);

    let mut bytes = std::fs::read(&path).unwrap();
    let (start, end) = (bytes.len() / 4, bytes.len() / 2);
    bytes[start..end].fill(0x55);
    std::fs::write(&path, &bytes).unwrap();
    assert!(matches!(Store::open(&path), Err(Error::Damaged(_))));
    std::fs::write(&path, b"not a database at all, just some words that somebody saved here").unwrap();
    assert!(matches!(Store::open(&path), Err(Error::Damaged(_))));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs a release build"]
fn fifty_thousand_events() {
    let (mut store, calendar) = store();
    let start = Instant::now();
    store
        .change("", "", |c| {
            for n in 0..50_000 {
                let day = format!("{}-{:02}-{:02}", 2007 + n % 20, 1 + n % 12, 1 + n % 28);
                let mut event = event(&n.to_string(), "Something", &day).event().clone();
                event.rule = (n % 20 == 0).then(Rule::daily);
                c.add(&calendar, &Series::new(event))?;
            }
            Ok(())
        })
        .unwrap();
    println!("adding: {:.1?}", start.elapsed());
    for what in ["first look at a month", "again"] {
        let start = Instant::now();
        let found = store.between(at("2026-12-01T00:00:00Z"), at("2027-01-01T00:00:00Z")).unwrap();
        println!("{what}: {} in {:.1?}", found.len(), start.elapsed());
        assert!(start.elapsed().as_millis() < 500);
    }
    let start = Instant::now();
    assert_eq!(store.search("nothing like it", 100).unwrap().len(), 0);
    println!("search: {:.1?}", start.elapsed());
    assert!(start.elapsed().as_millis() < 500);
}
