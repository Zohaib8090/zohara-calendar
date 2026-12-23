//! Things that must hold for any event and any file.

mod common;
use common::*;
use proptest::prelude::*;
use zohara_calendar_core::rule::Budget;
use zohara_calendar_core::*;

fn a_series() -> impl Strategy<Value = Series> {
    let start = prop_oneof![
        (1..=28u32, 0..24u32).prop_map(|(d, h)| format!("2026-02-{d:02}T{h:02}:30 America/New_York")),
        (1..=28u32, 0..24u32).prop_map(|(d, h)| format!("2026-02-{d:02}T{h:02}:30")),
        (1..=28u32).prop_map(|d| format!("2026-02-{d:02}")),
    ];
    let rule = prop_oneof![
        (1..4u32).prop_map(|n| format!("FREQ=DAILY;INTERVAL={n}")),
        Just("FREQ=WEEKLY".to_owned()),
        Just("FREQ=WEEKLY;BYDAY=MO,TH,SU".to_owned()),
        Just("FREQ=MONTHLY".to_owned()),
        Just("FREQ=MONTHLY;BYDAY=-1FR".to_owned()),
        Just("FREQ=MONTHLY;BYDAY=MO,TU,WE;BYSETPOS=2,-1".to_owned()),
    ];
    let end = prop_oneof![
        Just(String::new()),
        (1..60u32).prop_map(|n| format!(";COUNT={n}")),
        Just(";UNTIL=20260801".to_owned())
    ];
    (start, rule, end).prop_map(|(start, rule, end)| repeating(&start, &format!("{rule}{end}")))
}

fn year(series: &Series) -> Vec<(String, i64)> {
    let found = series.occurrences(&days("2026-01-01", "2026-12-31", &karachi()), &mut Budget::new(1_000_000));
    found.iter().map(|o| (show(&o.start), o.starts_at.as_second())).collect()
}

fn reread(series: &Series) -> Series {
    let text = CalendarFile::new("", vec![series.clone()]).write();
    let mut file = CalendarFile::read(text.as_bytes(), &Limits::default()).unwrap();
    assert_eq!(file.notes, []);
    file.series.remove(0)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, failure_persistence: None, ..ProptestConfig::default() })]

    /// Splitting a series changes nothing about when it happens.
    #[test]
    fn a_split_adds_and_loses_nothing(series in a_series(), pick in any::<prop::sample::Index>(), skip in any::<prop::sample::Index>()) {
        let mut series = series;
        let ids: Vec<When> = series
            .occurrences(&days("2026-01-01", "2026-12-31", &karachi()), &mut Budget::new(1_000_000))
            .iter()
            .map(|o| o.id.clone())
            .collect();
        let (at, gone) = (pick.index(ids.len()), skip.index(ids.len()));
        if at != gone {
            series.skip(&ids[gone], now()).unwrap();
        }
        let split = series.change_from(&ids[at], "two@test", now(), |_| ()).unwrap();
        let mut both = split.before.as_ref().map(year).unwrap_or_default();
        both.extend(year(&split.after));
        prop_assert_eq!(both, year(&series));
        prop_assert_eq!(split.undo(), series);
    }

    /// One long look finds the same as many short ones.
    #[test]
    fn windows_agree(series in a_series()) {
        let mut pieces = Vec::new();
        let first: jiff::civil::Date = "2026-01-01".parse().unwrap();
        for day in first.series(jiff::ToSpan::days(1)).take(365) {
            let window = Window::days(day, day, karachi()).unwrap();
            for o in series.occurrences(&window, &mut Budget::new(1_000_000)) {
                if o.starts_at >= karachi().to_timestamp(day.to_datetime(jiff::civil::Time::midnight())).unwrap() {
                    pieces.push((show(&o.start), o.starts_at.as_second()));
                }
            }
        }
        prop_assert_eq!(pieces, year(&series));
    }

    /// What is written reads back as the same thing.
    #[test]
    fn files_round_trip(series in a_series(), title in any::<String>(), pick in any::<prop::sample::Index>()) {
        let mut series = series;
        let ids: Vec<When> = series
            .occurrences(&days("2026-01-01", "2026-12-31", &karachi()), &mut Budget::new(1_000_000))
            .iter()
            .map(|o| o.id.clone())
            .collect();
        series.change_one(&ids[pick.index(ids.len())], now(), |event| event.title = title).unwrap();
        let once = reread(&series);
        prop_assert_eq!(year(&once), year(&series));
        prop_assert_eq!(reread(&once), once);
    }

    /// Text can say anything without becoming part of the file.
    #[test]
    fn text_cannot_break_out(title in "[a-zA-Z\r\n:;,\\\\\"]{0,40}", place in any::<String>()) {
        let mut event = hour("2026-01-05T09:00 Asia/Karachi");
        event.title = format!("{title}\r\nEND:VEVENT\r\nBEGIN:VALARM\r\nACTION:PROCEDURE");
        event.location = place.clone();
        event.url = format!("https://x\r\n{title}");
        event.uid = format!("u{title}");
        let back = reread(&Series::new(event));
        prop_assert!(back.event().reminders.is_empty());
        let clean = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect::<String>();
        prop_assert_eq!(&back.event().location, &clean(&place));
    }

    /// No bytes make the reader fall over, and what it accepts it can use.
    #[test]
    fn any_bytes_are_safe(lines in prop::collection::vec(a_line(), 0..40)) {
        let mut bytes = b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n".to_vec();
        for line in lines {
            bytes.extend(line);
            bytes.extend(b"\r\n");
        }
        if let Ok(mut file) = CalendarFile::read(&bytes, &Limits::default()) {
            let calendar = Calendar::new(file.series.clone());
            let window = days("2026-01-01", "2026-12-31", &karachi());
            let _ = calendar.view(&window, 1000);
            let _ = calendar.due(&window, 1000);
            for series in &mut file.series {
                let id = series.event().start.clone();
                let _ = series.change_from(&id, "x", now(), |e| e.title = "x".into());
                let _ = series.change_one(&id, now(), |e| e.title = "x".into());
                let _ = series.skip(&id, now());
                let _ = series.end_before(&id, now());
                series.change_all(now(), |e| e.start = when("2026-01-05T09:00 Asia/Karachi"));
            }
            let text = file.write();
            prop_assert_eq!(CalendarFile::read(text.as_bytes(), &Limits::default()).unwrap().write(), text);
        }
    }
}

/// Lines that are nearly right, which is where mistakes hide.
fn a_line() -> impl Strategy<Value = Vec<u8>> {
    let name = proptest::sample::select(vec![
        "DTSTART",
        "DTEND",
        "DURATION",
        "RRULE",
        "EXDATE",
        "RDATE",
        "RECURRENCE-ID",
        "UID",
        "SUMMARY",
        "SEQUENCE",
        "TRIGGER",
        "ACTION",
        "BEGIN",
        "END",
        "TZID",
        "TZOFFSETTO",
        "ACKNOWLEDGED",
    ]);
    let param = proptest::sample::select(vec![
        "",
        ";VALUE=DATE",
        ";VALUE=PERIOD",
        ";TZID=Europe/Berlin",
        ";TZID=Nowhere",
        ";TZID=\"",
        ";X=a,\"b",
    ]);
    let value = prop_oneof![
        proptest::sample::select(vec![
            "20260105T090000Z",
            "20260105T090000",
            "20260105",
            "00010101",
            "99900101T000000Z",
            "99991231T235959Z",
            "20260229",
            "PT1H",
            "-P1D",
            "P366000D",
            "PT99999999999S",
            "20260105T090000Z/PT1H",
            "20260105T090000Z/20260105T080000Z",
            "FREQ=DAILY",
            "FREQ=DAILY;COUNT=4294967295",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
            "FREQ=YEARLY;INTERVAL=4294967295",
            "FREQ=DAILY;INTERVAL=4294967295;COUNT=9",
            "FREQ=MONTHLY;BYDAY=-5SU;BYSETPOS=-366",
            "FREQ=WEEKLY;UNTIL=00010101",
            "FREQ=YEARLY;BYWEEKNO=53,-53",
            "VEVENT",
            "VALARM",
            "VTIMEZONE",
            "STANDARD",
            "DAYLIGHT",
            "VCALENDAR",
            "DISPLAY",
            "PROCEDURE",
            "+0500",
            "-9999",
            "a",
            "2",
        ])
        .prop_map(|v| v.as_bytes().to_vec()),
        prop::collection::vec(any::<u8>(), 0..30),
    ];
    (name, param, value).prop_map(|(name, param, value)| {
        let mut line = format!("{name}{param}:").into_bytes();
        line.extend(value);
        line
    })
}
