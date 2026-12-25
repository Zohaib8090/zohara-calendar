//! The cases that calendars get wrong: clock changes, leap days, month ends
//! and people in other zones.

mod common;
use common::*;
use zohara_calendar_core::jiff::tz::TimeZone;
use zohara_calendar_core::rule::Budget;
use zohara_calendar_core::*;

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

#[test]
fn a_meeting_keeps_its_hour_when_the_clocks_change() {
    let series = repeating("2026-03-01T09:00 America/New_York", "FREQ=WEEKLY");
    let window = days("2026-03-01", "2026-03-16", &karachi());
    let found = series.occurrences(&window, &mut Budget::new(1000));
    let shown: Vec<_> = found.iter().map(|o| (show(&o.start), o.starts_at.to_string())).collect();
    // Nine o'clock there on both days, an hour apart in Karachi.
    assert_eq!(shown[0], ("2026-03-01T09:00".into(), "2026-03-01T14:00:00Z".into()));
    assert_eq!(shown[1], ("2026-03-08T09:00".into(), "2026-03-08T13:00:00Z".into()));
}

#[test]
fn an_event_at_an_hour_that_does_not_exist_still_happens() {
    // Clocks in Berlin skip 02:00 to 03:00 on 29 March 2026.
    let series = repeating("2026-03-28T02:30 Europe/Berlin", "FREQ=DAILY;COUNT=3");
    let found = series.occurrences(&days("2026-03-27", "2026-04-01", &karachi()), &mut Budget::new(1000));
    let at: Vec<_> = found.iter().map(|o| o.starts_at.to_string()).collect();
    assert_eq!(at, ["2026-03-28T01:30:00Z", "2026-03-29T01:30:00Z", "2026-03-30T00:30:00Z"]);
}

#[test]
fn an_event_at_an_hour_that_comes_twice_happens_once() {
    // Clocks in Berlin show 02:30 twice on 25 October 2026.
    let series = repeating("2026-10-24T02:30 Europe/Berlin", "FREQ=DAILY;COUNT=3");
    let found = series.occurrences(&days("2026-10-23", "2026-10-28", &karachi()), &mut Budget::new(1000));
    let at: Vec<_> = found.iter().map(|o| o.starts_at.to_string()).collect();
    assert_eq!(at, ["2026-10-24T00:30:00Z", "2026-10-25T00:30:00Z", "2026-10-26T01:30:00Z"]);
}

#[test]
fn a_birthday_is_the_same_date_everywhere() {
    let series = repeating("2008-06-24", "FREQ=YEARLY");
    for viewer in ["Asia/Karachi", "Pacific/Kiritimati", "America/Los_Angeles"] {
        let viewer = zone(viewer);
        let on = |day: &str| series.occurrences(&days(day, day, &viewer), &mut Budget::new(1000)).len();
        assert_eq!((on("2026-06-23"), on("2026-06-24"), on("2026-06-25")), (0, 1, 0));
    }
}

#[test]
fn seven_in_the_morning_is_seven_wherever_you_are() {
    let series = Series::new(hour("2026-01-10T07:00"));
    let at = |viewer| {
        let viewer = zone(viewer);
        let found = series.occurrences(&days("2026-01-10", "2026-01-10", &viewer), &mut Budget::new(1000));
        found[0].starts_at.to_string()
    };
    assert_eq!(at("Asia/Karachi"), "2026-01-10T02:00:00Z");
    assert_eq!(at("Asia/Tokyo"), "2026-01-09T22:00:00Z");
}

#[test]
fn a_flight_ends_on_the_clock_of_the_place_it_lands_in() {
    let mut event = hour("2026-01-10T03:00 Asia/Karachi");
    event.ending = Ending::At(when("2026-01-10T05:30 Asia/Dubai"));
    event.rule = Some(Rule::weekly_on([]));
    let series = Series::new(event);
    let found = series.occurrences(&days("2026-01-17", "2026-01-17", &karachi()), &mut Budget::new(1000));
    assert_eq!(show(&found[0].end), "2026-01-17T05:30");
    assert_eq!(found[0].starts_at.duration_until(found[0].ends_at).as_mins(), 210);
}

#[test]
fn the_last_day_of_the_series_counts() {
    // The end is written in UTC: 04:00 there is 09:00 in Karachi.
    let last_included = repeating("2026-01-01T09:00 Asia/Karachi", "FREQ=DAILY;UNTIL=20260103T040000Z");
    assert_eq!(starts(&last_included, "2026-01-01", "2026-01-31").len(), 3);
    let just_missed = repeating("2026-01-01T09:00 Asia/Karachi", "FREQ=DAILY;UNTIL=20260103T035959Z");
    assert_eq!(starts(&just_missed, "2026-01-01", "2026-01-31").len(), 2);
    // Just after midnight in Karachi is still the day before in UTC.
    let night = repeating("2026-01-01T01:00 Asia/Karachi", "FREQ=DAILY;UNTIL=20260102T200000Z");
    assert_eq!(starts(&night, "2026-01-01", "2026-01-31").last().unwrap(), "2026-01-03T01:00");
    let by_date = repeating("2026-01-01T09:00 Asia/Karachi", "FREQ=DAILY;UNTIL=20260103");
    assert_eq!(starts(&by_date, "2026-01-01", "2026-01-31").len(), 3);
}

#[test]
fn a_count_means_the_same_wherever_you_look() {
    let series = repeating("2026-01-05T09:00 Asia/Karachi", "FREQ=WEEKLY;BYDAY=MO,WE;COUNT=5");
    let all = ["2026-01-05T09:00", "2026-01-07T09:00", "2026-01-12T09:00", "2026-01-14T09:00", "2026-01-19T09:00"];
    assert_eq!(starts(&series, "2026-01-01", "2026-12-31"), all);
    assert_eq!(starts(&series, "2026-01-13", "2026-12-31"), all[3..]);
    assert_eq!(starts(&series, "2026-01-20", "2026-12-31"), [""; 0]);
}

#[test]
fn a_long_event_shows_on_every_day_it_covers() {
    let mut event = hour("2026-01-10");
    event.ending = Ending::At(when("2026-01-13"));
    let trip = Series::new(event);
    let seen: Vec<bool> = (9..=13)
        .map(|day| {
            let day = format!("2026-01-{day:02}");
            !starts(&trip, &day, &day).is_empty()
        })
        .collect();
    assert_eq!(seen, [false, true, true, true, false]);
}

#[test]
fn an_event_that_ends_at_midnight_is_not_on_the_next_day() {
    let series = Series::new(hour("2026-01-10T23:00 Asia/Karachi"));
    assert_eq!(starts(&series, "2026-01-10", "2026-01-10").len(), 1);
    assert_eq!(starts(&series, "2026-01-11", "2026-01-11").len(), 0);
}

#[test]
fn an_event_that_lasts_no_time_shows_once() {
    let mut event = hour("2026-01-10T00:00 Asia/Karachi");
    event.ending = Ending::Open;
    let series = Series::new(event);
    assert_eq!(starts(&series, "2026-01-09", "2026-01-09").len(), 0);
    assert_eq!(starts(&series, "2026-01-10", "2026-01-10").len(), 1);
}

#[test]
fn looking_far_ahead_costs_no_more_than_looking_at_today() {
    let series = repeating("1990-01-01T09:00 Asia/Karachi", "FREQ=DAILY");
    let mut budget = Budget::new(200);
    assert_eq!(series.occurrences(&days("2150-05-01", "2150-05-07", &karachi()), &mut budget).len(), 7);
    assert!(!budget.is_spent());
}

#[test]
fn reminders_go_off_in_time() {
    let mut event = hour("2026-01-05T09:00 Asia/Karachi");
    event.rule = Some(Rule::daily());
    event.reminders = vec![
        Reminder::before(Span::minutes(15)),
        Reminder::before(Span::days(1)),
        Reminder::new(Trigger::End(Span::ZERO)),
        Reminder::new(Trigger::At("2026-01-08T00:00:00Z".parse().unwrap())),
    ];
    let mut series = Series::new(event);
    let due = |series: &Series, day| {
        let window = days(day, day, &karachi());
        let due = series.due(&window, &mut Budget::new(10_000));
        due.iter().map(|d| karachi().to_datetime(d.at).strftime("%H:%M").to_string()).collect::<Vec<_>>()
    };
    assert_eq!(due(&series, "2026-01-04"), ["09:00"]);
    assert_eq!(due(&series, "2026-01-06"), ["08:45", "09:00", "10:00"]);
    assert_eq!(due(&series, "2026-01-08"), ["05:00", "08:45", "09:00", "10:00"]);
    // A day taken out of the series is silent; the reminder for the day after
    // it stays.
    series.skip(&when("2026-01-06T09:00 Asia/Karachi"), now()).unwrap();
    assert_eq!(due(&series, "2026-01-06"), ["09:00"]);
    assert_eq!(due(&series, "2026-01-05"), ["08:45", "10:00"]);
}

#[test]
fn a_reminder_that_was_dealt_with_stays_quiet() {
    let mut event = hour("2026-01-05T09:00 Asia/Karachi");
    event.rule = Some(Rule::daily());
    let mut reminder = Reminder::before(Span::minutes(15));
    reminder.acknowledged = Some("2026-01-06T04:00:00Z".parse().unwrap());
    event.reminders = vec![reminder];
    let series = Series::new(event);
    let count = |first, last| series.due(&days(first, last, &karachi()), &mut Budget::new(10_000)).len();
    assert_eq!((count("2026-01-05", "2026-01-06"), count("2026-01-07", "2026-01-08")), (0, 2));
}

#[test]
fn a_reminder_for_a_whole_day_counts_from_midnight() {
    let mut event = hour("2026-01-05");
    event.reminders = vec![Reminder::before(Span::hours(15))];
    let series = Series::new(event);
    let due = series.due(&days("2026-01-04", "2026-01-04", &karachi()), &mut Budget::new(1000));
    assert_eq!(due[0].at.to_string(), "2026-01-04T04:00:00Z");
}

#[test]
fn a_calendar_answers_in_order_and_knows_what_is_busy() {
    let mut late = hour("2026-01-05T15:00 Asia/Karachi");
    late.uid = "late".into();
    let mut free = hour("2026-01-05T12:00 Asia/Karachi");
    free.uid = "free".into();
    free.availability = Availability::Free;
    let early = repeating("2026-01-01T09:00 Asia/Karachi", "FREQ=DAILY");
    let mut calendar = Calendar::new([Series::new(late), Series::new(free), early]);
    let view = calendar.view(&days("2026-01-05", "2026-01-05", &karachi()), 100);
    let order: Vec<_> = view.occurrences.iter().map(|o| show(&o.start)).collect();
    assert_eq!(order, ["2026-01-05T09:00", "2026-01-05T12:00", "2026-01-05T15:00"]);
    assert!(view.complete);
    assert!(!calendar.view(&days("2026-01-05", "2026-01-05", &karachi()), 2).complete);

    let at = |hour: i64| {
        let from = "2026-01-05T00:00:00+05:00".parse::<jiff::Timestamp>().unwrap();
        let from = from + jiff::SignedDuration::from_hours(hour);
        Window::new(from, from + jiff::SignedDuration::from_hours(1), karachi())
    };
    assert!(calendar.is_busy(&at(9), None));
    assert!(!calendar.is_busy(&at(9), Some(("one@test", &when("2026-01-05T09:00 Asia/Karachi")))));
    assert!(!calendar.is_busy(&at(10), None));
    assert!(!calendar.is_busy(&at(12), None));
    assert!(calendar.remove("late").is_some());
    assert!(!calendar.is_busy(&at(15), None));
}

#[test]
fn a_view_that_is_too_small_keeps_the_earliest() {
    let series = (0..3000).map(|n| {
        let mut event = hour(&format!("2026-01-{:02}T{:02}:{:02}", 1 + (n * 7) % 28, n % 24, n % 60));
        event.uid = n.to_string();
        Series::new(event)
    });
    let calendar = Calendar::new(series);
    let window = days("2026-01-01", "2026-01-31", &karachi());
    let all: Vec<_> = calendar.view(&window, 5000).occurrences.iter().map(|o| o.starts_at).collect();
    let view = calendar.view(&window, 100);
    assert_eq!((all.len(), view.complete), (3000, false));
    assert_eq!(view.occurrences.iter().map(|o| o.starts_at).collect::<Vec<_>>(), all[..100]);
}

#[test]
fn bounds_hold_everything_that_happens() {
    for (start, rule, ends) in [
        ("2026-01-05T09:00 Asia/Karachi", "FREQ=DAILY", false),
        ("2026-01-05T09:00 Asia/Karachi", "FREQ=DAILY;COUNT=20", true),
        ("2026-01-05T23:30", "FREQ=WEEKLY;UNTIL=20260301T000000Z", true),
        ("2026-01-05", "FREQ=MONTHLY;UNTIL=20260801", true),
    ] {
        let series = repeating(start, rule);
        let (first, last) = series.bounds();
        assert_eq!(last.is_some(), ends, "{rule}");
        for viewer in ["Pacific/Kiritimati", "Pacific/Pago_Pago"] {
            let window = days("2025-12-01", "2027-12-31", &zone(viewer));
            for o in series.occurrences(&window, &mut Budget::new(100_000)) {
                assert!(o.starts_at >= first && last.is_none_or(|last| o.ends_at <= last), "{rule} {viewer}");
            }
        }
    }
}
