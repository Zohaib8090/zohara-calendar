//! Large calendars and hostile files. Slow in a debug build, so run with
//! `cargo test --release -- --ignored --nocapture`.

mod common;
use common::*;
use std::time::{Duration, Instant};
use zohara_calendar_core::*;

fn timed<T>(what: &str, most: Duration, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    let took = start.elapsed();
    println!("{what}: {took:.1?}");
    assert!(took < most, "{what} took {took:.1?}, more than {most:?}");
    result
}

#[test]
#[ignore = "needs a release build"]
fn fifty_thousand_events() {
    let rules = ["FREQ=DAILY", "FREQ=WEEKLY;BYDAY=MO,WE;COUNT=500", "FREQ=MONTHLY;BYDAY=3TH", "FREQ=YEARLY"];
    let series = (0..50_000).map(|n| {
        let (year, month, day) = (2006 + n % 20, 1 + n % 12, 1 + n % 28);
        let mut event = hour(&format!("{year}-{month:02}-{day:02}T{:02}:00 Asia/Karachi", n % 24));
        event.uid = format!("{n}@test");
        // One in twenty repeats.
        event.rule = (n % 20 == 0).then(|| Rule::parse(rules[n / 20 % rules.len()]).unwrap());
        event.reminders = vec![Reminder::before(Span::minutes(15))];
        Series::new(event)
    });
    let calendar = Calendar::new(series);
    let month = days("2026-12-01", "2026-12-31", &karachi());
    timed("first look at a month", Duration::from_millis(500), || calendar.view(&month, 100_000));
    let view = timed("the same month again", Duration::from_millis(200), || calendar.view(&month, 100_000));
    assert!(view.complete);
    let today = days("2026-12-23", "2026-12-23", &karachi());
    timed("reminders for a day", Duration::from_millis(500), || calendar.due(&today, 1000));
    let file = CalendarFile::new("Big", calendar.series().to_vec());
    let text = timed("writing the file", Duration::from_secs(3), || file.write());
    println!("file size: {} MB", text.len() / 1_000_000);
    let back =
        timed("reading the file", Duration::from_secs(5), || CalendarFile::read(text.as_bytes(), &Limits::default()));
    assert_eq!(back.unwrap().series.len(), 50_000);
}

#[test]
#[ignore = "needs a release build"]
fn hostile_files_cannot_hang_it() {
    let one = |n: usize, rule: &str| {
        format!("BEGIN:VEVENT\r\nUID:{n}\r\nDTSTART:20000101T000000Z\r\nRRULE:{rule}\r\nEND:VEVENT\r\n")
    };
    let many = |rule: &str| {
        let events: String = (0..100_000).map(|n| one(n, rule)).collect();
        format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n")
    };
    let long_list = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20000101T000000Z\r\nRRULE:FREQ=DAILY\r\nEXDATE:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        vec!["20260105T000000Z"; 1_000_000].join(",")
    );
    let window = days("2026-01-01", "2026-12-31", &karachi());
    for (what, text) in [
        ("huge counts", many("FREQ=DAILY;COUNT=4000000000")),
        ("rules that never match", many("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30;COUNT=2")),
        (
            "every minute of every day",
            many(&format!("FREQ=DAILY;BYMINUTE={}", (0..60).map(|m| m.to_string()).collect::<Vec<_>>().join(","))),
        ),
        ("a million skipped days", long_list),
    ] {
        let file = timed(&format!("reading {what}"), Duration::from_secs(10), || {
            CalendarFile::read(text.as_bytes(), &Limits::default()).unwrap()
        });
        // An ordinary event at the end must not be crowded out.
        let mut calendar = Calendar::new(file.series);
        let mut honest = repeating("2020-01-01T09:00 Asia/Karachi", "FREQ=DAILY").event().clone();
        honest.uid = "honest".into();
        calendar.put(Series::new(honest));
        let view = timed(&format!("showing {what}"), Duration::from_secs(5), || calendar.view(&window, 10_000));
        let shown = view.occurrences.iter().filter(|o| o.event.uid == "honest").count();
        // Up to the point where the view is full, that is.
        assert!(shown == 365 || view.occurrences.len() == 10_000, "{what}: {shown}");
        println!("  found {}, complete: {}", view.occurrences.len(), view.complete);
        drop(view);
        timed(&format!("reminders of {what}"), Duration::from_secs(5), || calendar.due(&window, 1000));
    }
}
