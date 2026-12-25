//! `.ics` files: nothing lost, nothing trusted.

mod common;
use common::*;
use zohara_calendar_core::ics::{Problem, ReadError};
use zohara_calendar_core::rule::RuleError;
use zohara_calendar_core::*;

/// The lines of a file with the folds taken out.
fn lines(text: &str) -> Vec<String> {
    text.replace("\r\n ", "").lines().map(str::to_owned).collect()
}

const STRANGE: &str = r#"X-WR-CALNAME:Family\, friends
X-UNKNOWN;A="x;y":keep;this,as,it\,is
BEGIN:VTODO
UID:todo@test
SUMMARY:A task
END:VTODO
BEGIN:VEVENT
UID:strange@test
DTSTAMP:20260101T000000Z
DTSTART;TZID="Pakistan Standard Time";X-WHY=1:20260105T090000
DTEND;TZID=Asia/Karachi:20260105T100000
SUMMARY;LANGUAGE=ur:سلام\, دنیا
DESCRIPTION:one\ntwo\Nthree
X-APPLE-STRUCTURED-LOCATION;VALUE=URI;X-ADDRESS="12, Road";X-TITLE=Home:geo:24.8,67.0
ATTACH;ENCODING=BASE64;VALUE=BINARY:SGVsbG8=
ATTENDEE;CN="Khan; Ali";PARTSTAT=ACCEPTED:mailto:a@b.example
RRULE:FREQ=WEEKLY;BYDAY=MO;X-VENDOR=1
EXDATE;TZID=Asia/Karachi:20260112T090000,20260119T090000
GEO:24.8607;67.0011
BEGIN:X-VENDOR-BLOCK
X-IN:side
END:X-VENDOR-BLOCK
BEGIN:VALARM
ACTION:DISPLAY
TRIGGER:-PT15M
DESCRIPTION:Soon
X-ALARM:kept
END:VALARM
END:VEVENT"#;

#[test]
fn a_file_that_is_not_touched_loses_nothing() {
    let before = lines(STRANGE);
    let after = lines(&file(STRANGE).write());
    for line in &before {
        assert!(after.contains(line), "lost: {line}");
    }
    // The frame, our own name, and a description of each zone.
    let added: Vec<_> = after.iter().filter(|line| !before.contains(line)).collect();
    assert!(added.iter().any(|line| *line == "TZID:Pakistan Standard Time"));
    assert!(added.iter().any(|line| line.starts_with("PRODID:-//Zohara OS//")));
}

#[test]
fn a_change_touches_only_its_own_lines() {
    let mut file = file(STRANGE);
    file.series[0].change_all("2026-02-01T00:00:00Z".parse().unwrap(), |event| event.title = "New; name".into());
    let after = lines(&file.write());
    for line in lines(STRANGE).iter().filter(|l| !l.starts_with("SUMMARY;") && !l.starts_with("DTSTAMP")) {
        assert!(after.contains(line), "lost: {line}");
    }
    assert!(after.contains(&r"SUMMARY:New\; name".to_owned()));
    assert!(after.contains(&"DTSTAMP:20260201T000000Z".to_owned()));
    assert!(after.contains(&"SEQUENCE:1".to_owned()));
}

#[test]
fn reads_what_the_event_says() {
    let file = file(STRANGE);
    let event = file.series[0].event();
    assert_eq!(file.name, "Family, friends");
    assert_eq!((event.title.as_str(), event.description.as_str()), ("سلام, دنیا", "one\ntwo\nthree"));
    assert_eq!(event.reminders, [event.reminders[0].clone()]);
    assert_eq!(event.reminders[0].trigger, Trigger::Start(Span::minutes(-15)));
    assert_eq!(starts(&file.series[0], "2026-01-01", "2026-01-31"), ["2026-01-05T09:00", "2026-01-26T09:00"]);
    assert_eq!(file.notes, []);
}

#[test]
fn everything_we_make_reads_back_the_same() {
    let mut event = hour("2026-01-05T09:00 America/New_York");
    event.title = "Line\nbreak, comma; semi \\ slash 🎉".into();
    event.description = "Long ".repeat(100);
    event.location = "کراچی".into();
    event.url = "https://example.com/a?b=c;d".into();
    event.color = Some("teal".into());
    event.categories = vec!["Work, home".into(), "B".into()];
    event.status = Status::Tentative;
    event.availability = Availability::Free;
    event.private = true;
    event.ending = Ending::At(when("2026-01-05T18:00 Europe/Berlin"));
    event.rule = Some(Rule::monthly_on_nth(-1, jiff::civil::Weekday::Friday).ending(RuleEnd::After(9)));
    event.extra = vec![
        ExtraDate { start: when("2026-01-08T18:00 America/New_York"), ending: Some(Ending::After(Span::hours(3))) },
        ExtraDate { start: when("2026-01-09T18:00 America/New_York"), ending: None },
    ];
    let mut done = Reminder::new(Trigger::End(Span::minutes(5)));
    done.acknowledged = Some(now());
    done.uid = Some("r1".into());
    let mut sound = Reminder::new(Trigger::At(now()));
    sound.kind = ReminderKind::Sound;
    event.reminders = vec![Reminder::before(Span::days(1)), done, sound];
    let mut series = Series::new(event);
    series.change_one(&when("2026-01-30T09:00 America/New_York"), now(), |e| e.title = "Changed".into()).unwrap();
    series.skip(&when("2026-02-27T09:00 America/New_York"), now()).unwrap();
    let mut whole = hour("2026-06-24");
    whole.uid = "birthday@test".into();
    whole.rule = Some(Rule::yearly());

    let first = CalendarFile::new("Mine, all", vec![series, Series::new(whole)]).write();
    assert!(first.split("\r\n").all(|line| line.len() <= 75));
    let back = CalendarFile::read(first.as_bytes(), &Limits::default()).unwrap();
    assert_eq!((back.notes.len(), back.broken_lines, back.broken_text), (0, 0, false));
    assert_eq!(back.name, "Mine, all");
    assert_eq!(back.write(), first);

    let event = back.series[0].event();
    assert_eq!(event.title, "Line\nbreak, comma; semi \\ slash 🎉");
    assert_eq!(event.categories, ["Work, home", "B"]);
    assert_eq!((event.status, event.availability, event.private), (Status::Tentative, Availability::Free, true));
    assert_eq!(event.ending, Ending::At(when("2026-01-05T18:00 Europe/Berlin")));
    assert_eq!(event.reminders[1].acknowledged, Some(now()));
    assert_eq!(event.reminders[2].trigger, Trigger::At(now()));
    assert_eq!(event.extra[0].ending, Some(Ending::After(Span::hours(3))));
    assert_eq!((back.series[0].changed().len(), event.skipped.len()), (1, 1));
    assert!(back.series[1].event().start.is_date());
}

#[test]
fn a_zone_only_the_file_knows() {
    let office = r"BEGIN:VTIMEZONE
TZID:Customized Time Zone
BEGIN:STANDARD
DTSTART:16010101T030000
TZOFFSETFROM:+0200
TZOFFSETTO:+0100
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10
END:STANDARD
BEGIN:DAYLIGHT
DTSTART:16010101T020000
TZOFFSETFROM:+0100
TZOFFSETTO:+0200
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3
END:DAYLIGHT
END:VTIMEZONE
BEGIN:VEVENT
UID:a
DTSTART;TZID=Customized Time Zone:20260115T090000
RRULE:FREQ=MONTHLY
END:VEVENT";
    let file = file(office);
    assert_eq!(file.notes, []);
    let window = days("2026-01-01", "2026-08-01", &karachi());
    let found = file.series[0].occurrences(&window, &mut rule::Budget::new(1000));
    let at: Vec<_> = found.iter().map(|o| o.starts_at.to_string()).collect();
    assert_eq!((at[0].as_str(), at[6].as_str()), ("2026-01-15T08:00:00Z", "2026-07-15T07:00:00Z"));
    assert!(file.write().contains("TZID:Customized Time Zone\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000"));
}

#[test]
fn a_zone_nobody_knows_is_reported() {
    let file = file("BEGIN:VEVENT\nUID:a\nSUMMARY:Trip\nDTSTART;TZID=Mars/Base:20260105T090000\nEND:VEVENT");
    assert_eq!(file.notes[0].problem, Problem::Zone("Mars/Base".into()));
    assert_eq!(file.notes[0].title, "Trip");
    assert_eq!(file.series[0].event().start, when("2026-01-05T09:00"));
    assert!(file.write().contains("DTSTART;TZID=Mars/Base:20260105T090000"));
}

#[test]
fn the_zones_we_describe_are_right() {
    // Read our own description back under a name that no database has, so
    // that the description is all there is to go by.
    let mut event = hour("2026-01-15T09:00 Europe/Berlin");
    event.uid = "z".into();
    let text = CalendarFile::new("", vec![Series::new(event)]).write();
    let block = text.split("BEGIN:VTIMEZONE").nth(1).unwrap().split("END:VTIMEZONE").next().unwrap();
    let summer = block.split("BEGIN:DAYLIGHT").nth(1).unwrap();
    assert!(summer.contains("TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nTZNAME:CEST"));
    // Clocks went forward at 02:00 on 29 March 2026.
    assert!(summer.replace("\r\n ", "").contains("20260329T020000"));
    assert!(block.replace("\r\n ", "").contains("20261025T030000"));
}

#[test]
fn an_alarm_cannot_start_a_program() {
    let evil = "BEGIN:VEVENT\nUID:a\nSUMMARY:Party\nDTSTART:20260105T090000Z\nBEGIN:VALARM\nACTION:PROCEDURE\nTRIGGER:-PT5M\nATTACH:file:///bin/rm\nEND:VALARM\nBEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT5M\nEND:VALARM\nEND:VEVENT\nBEGIN:VTODO\nUID:b\nBEGIN:VALARM\nACTION:procedure\nATTACH:file:///bin/rm\nEND:VALARM\nEND:VTODO";
    let file = file(evil);
    assert_eq!(file.notes.iter().filter(|n| n.problem == Problem::ProgramRemoved).count(), 2);
    assert_eq!(file.series[0].event().reminders.len(), 1);
    assert!(!file.write().contains("/bin/rm"));
}

#[test]
fn rules_that_cannot_be_followed_are_kept_and_reported() {
    let file = file("BEGIN:VEVENT\nUID:a\nDTSTART:20260105T090000Z\nRRULE:FREQ=HOURLY\nEND:VEVENT");
    assert_eq!(file.notes[0].problem, Problem::Rule(RuleError::TooOften));
    assert_eq!(starts(&file.series[0], "2026-01-01", "2026-12-31").len(), 1);
    assert!(file.write().contains("RRULE:FREQ=HOURLY"));
}

#[test]
fn changed_occurrences_find_their_series() {
    // The change comes first, names its day in UTC, and is there twice.
    let file = file(
        "BEGIN:VEVENT\nUID:a\nRECURRENCE-ID:20260106T040000Z\nSEQUENCE:1\nSUMMARY:Old\nDTSTART:20260106T050000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:a\nDTSTART;TZID=Asia/Karachi:20260105T090000\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT\nBEGIN:VEVENT\nUID:a\nRECURRENCE-ID:20260106T040000Z\nSEQUENCE:2\nSUMMARY:New\nDTSTART:20260106T060000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:lonely\nRECURRENCE-ID:20260106T040000Z\nDTSTART:20260106T060000Z\nEND:VEVENT",
    );
    assert_eq!(file.series.len(), 2);
    assert_eq!(
        starts(&file.series[0], "2026-01-01", "2026-01-31"),
        ["2026-01-05T09:00", "2026-01-06T06:00", "2026-01-07T09:00"]
    );
    assert_eq!(file.series[0].changed()[0].title, "New");
    assert_eq!(file.notes.iter().map(|n| &n.problem).collect::<Vec<_>>(), [&Problem::Repeated]);
    assert!(file.write().contains("UID:lonely\r\nRECURRENCE-ID:20260106T040000Z"));
}

#[test]
fn a_skipped_day_named_by_date_only() {
    let file = file(
        "BEGIN:VEVENT\nUID:a\nDTSTART:20260105T090000Z\nRRULE:FREQ=DAILY;COUNT=3\nEXDATE;VALUE=DATE:20260106\nEND:VEVENT",
    );
    assert_eq!(starts(&file.series[0], "2026-01-01", "2026-01-31").len(), 2);
}

#[test]
fn an_event_with_no_name_gets_the_same_one_each_time() {
    let text = "BEGIN:VEVENT\nSUMMARY:A\nDTSTART:20260105T090000Z\nEND:VEVENT";
    let (one, two) = (file(text), file(text));
    assert!(!one.series[0].uid().is_empty());
    assert_eq!(one.series[0].uid(), two.series[0].uid());
}

#[test]
fn messy_files_still_open() {
    // A byte mark, bare line ends, folds inside letters, blank and broken
    // lines, lower case, and an end that never comes.
    let mut bytes =
        b"\xEF\xBB\xBFbegin:vcalendar\nversion:2.0\n\ngarbage\nBEGIN:VEVENT\nUID:a\ndtstart:20260105T090000Z\nSUMMARY:"
            .to_vec();
    let urdu = "سلام".as_bytes();
    bytes.extend_from_slice(&urdu[..3]);
    bytes.extend_from_slice(b"\n ");
    bytes.extend_from_slice(&urdu[3..]);
    bytes.extend_from_slice(b"\nLOCATION:caf\xE9\nBEGIN:VALARM\n");
    let file = CalendarFile::read(&bytes, &Limits::default()).unwrap();
    assert_eq!(file.series[0].event().title, "سلام");
    assert_eq!((file.broken_lines, file.broken_text), (1, true));
}

#[test]
fn what_is_not_a_calendar_is_refused() {
    let read = |bytes: &[u8]| CalendarFile::read(bytes, &Limits::default()).unwrap_err();
    assert_eq!(read(b""), ReadError::NotACalendar);
    assert_eq!(read(b"PK\x03\x04\x00\xff\xfe"), ReadError::NotACalendar);
    assert_eq!(read(b"BEGIN:VCARD\r\nFN:A\r\nEND:VCARD\r\n"), ReadError::NotACalendar);
    assert_eq!(read(b"BEGIN:VCALENDAR\r\nVERSION:1.0\r\nEND:VCALENDAR\r\n"), ReadError::OldFormat);
}

#[test]
fn files_have_limits() {
    let limits = Limits { bytes: 10_000, events: 3, items: 100, depth: 4 };
    let read = |inner: String| {
        CalendarFile::read(format!("BEGIN:VCALENDAR\n{inner}END:VCALENDAR\n").as_bytes(), &limits).map(|_| ())
    };
    let event = "BEGIN:VEVENT\nDTSTART:20260101\nEND:VEVENT\n";
    assert_eq!(read(event.repeat(3)), Ok(()));
    assert_eq!(read(event.repeat(4)), Err(ReadError::TooLarge));
    assert_eq!(read("BEGIN:A\n".repeat(10)), Err(ReadError::TooLarge));
    assert_eq!(read("X:1\n".repeat(200)), Err(ReadError::TooLarge));
    assert_eq!(read("X:1\n".repeat(5000)), Err(ReadError::TooLarge));
}

#[test]
fn an_ignored_time_does_not_come_back_with_a_change() {
    let mut file = file("BEGIN:VEVENT\nUID:a\nDTSTART;VALUE=DATE:20260105\nRDATE:20260107T090000Z\nEND:VEVENT");
    file.series[0].change_all(now(), |event| event.start = when("2026-01-05T09:00 Asia/Karachi"));
    let back = read(&file.write());
    assert_eq!(starts(&back.series[0], "2026-01-01", "2026-01-31"), ["2026-01-05T09:00"]);
}

#[test]
fn a_series_kept_as_text_comes_back_whole() {
    let file = file(STRANGE);
    let text = ics::series_to_text(&file.series[0]);
    assert!(!text.contains("VTIMEZONE"));
    assert_eq!(ics::series_from_text(&text).as_ref(), Some(&file.series[0]));
    // A zone that only its file knows goes along.
    let office = common::file(
        "BEGIN:VTIMEZONE\nTZID:Office\nBEGIN:STANDARD\nDTSTART:16010101T000000\nTZOFFSETTO:+0330\nEND:STANDARD\nEND:VTIMEZONE\nBEGIN:VEVENT\nUID:a\nDTSTART;TZID=Office:20260105T090000\nEND:VEVENT",
    );
    let back = ics::series_from_text(&ics::series_to_text(&office.series[0])).unwrap();
    assert_eq!(back.event().start.instant(&karachi()).unwrap().to_string(), "2026-01-05T05:30:00Z");
    let sent = CalendarFile::new("", vec![back]).write();
    assert!(sent.contains("TZOFFSETTO:+0330"));
}

#[test]
fn file_properties_can_be_set() {
    let mut file = CalendarFile::new("Mine", Vec::new());
    file.set_property("X-ZOHARA-ID", "a,b");
    file.set_property("X-ZOHARA-ID", "c;d");
    let back = read(&file.write());
    assert_eq!(back.property("X-ZOHARA-ID").as_deref(), Some("c;d"));
}
