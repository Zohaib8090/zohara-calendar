//! "Only this one", "this and later" and "all of them".

mod common;
use common::*;
use zohara_calendar_core::*;

const MON: &str = "2026-01-05T09:00 Asia/Karachi";
const SECOND: &str = "2026-01-12T09:00 Asia/Karachi";
const THIRD: &str = "2026-01-19T09:00 Asia/Karachi";

fn mondays() -> Series {
    repeating(MON, "FREQ=WEEKLY;BYDAY=MO;COUNT=5")
}

fn all(series: &Series) -> Vec<String> {
    starts(series, "2025-12-01", "2026-12-31")
}

fn move_to(at: &str) -> impl FnOnce(&mut Event) {
    let at = when(at);
    move |event| event.start = at
}

#[test]
fn changing_one_leaves_the_others() {
    let mut series = mondays();
    series
        .change_one(&when(SECOND), now(), |event| {
            event.start = when("2026-01-13T14:00 Asia/Karachi");
            event.title = "Moved".into();
        })
        .unwrap();
    assert_eq!(
        all(&series),
        ["2026-01-05T09:00", "2026-01-13T14:00", "2026-01-19T09:00", "2026-01-26T09:00", "2026-02-02T09:00"]
    );
    assert_eq!(series.event().title, "Class");
    // Changing it again finds it by where it was, and adds nothing.
    series.change_one(&when(SECOND), now(), |event| event.title = "Again".into()).unwrap();
    assert_eq!((series.changed().len(), series.changed()[0].title.as_str()), (1, "Again"));
}

#[test]
fn an_occurrence_moved_out_of_the_window_is_not_shown_twice() {
    let mut series = mondays();
    series.change_one(&when(SECOND), now(), move_to("2026-03-01T09:00 Asia/Karachi")).unwrap();
    assert_eq!(starts(&series, "2026-01-12", "2026-01-12").len(), 0);
    assert_eq!(starts(&series, "2026-03-01", "2026-03-01").len(), 1);
}

#[test]
fn skipping_and_bringing_back() {
    let mut series = mondays();
    series.skip(&when(SECOND), now()).unwrap();
    assert_eq!(all(&series).len(), 4);
    assert_eq!(series.skip(&when(SECOND), now()), Err(EditError::NoSuchOccurrence));
    // The same moment, named in UTC.
    series.restore(&when("2026-01-12T04:00 UTC"), now()).unwrap();
    assert_eq!(all(&series), all(&mondays()));
}

#[test]
fn a_changed_occurrence_can_be_skipped() {
    let mut series = mondays();
    series.change_one(&when(SECOND), now(), move_to("2026-01-13T14:00 Asia/Karachi")).unwrap();
    series.skip(&when(SECOND), now()).unwrap();
    assert_eq!(all(&series).len(), 4);
    assert!(series.changed().is_empty());
}

#[test]
fn edits_to_something_that_is_not_there_are_refused() {
    let tuesday = when("2026-01-06T09:00 Asia/Karachi");
    let mut series = mondays();
    assert_eq!(series.change_one(&tuesday, now(), |_| ()), Err(EditError::NoSuchOccurrence));
    assert_eq!(series.change_from(&tuesday, "new", now(), |_| ()).unwrap_err(), EditError::NoSuchOccurrence);
    // The sixth of five.
    let sixth = when("2026-02-09T09:00 Asia/Karachi");
    assert_eq!(series.skip(&sixth, now()), Err(EditError::NoSuchOccurrence));
    let mut once = Series::new(hour(MON));
    assert_eq!(once.skip(&when(MON), now()), Err(EditError::DoesNotRepeat));
    assert_eq!(once.end_before(&when(MON), now()), Err(EditError::DoesNotRepeat));
}

#[test]
fn this_and_later_splits_the_series() {
    let mut series = mondays();
    series.change_one(&when(SECOND), now(), |e| e.title = "Early".into()).unwrap();
    series.change_one(&when("2026-01-26T09:00 Asia/Karachi"), now(), |e| e.title = "Late".into()).unwrap();
    let split = series.change_from(&when(THIRD), "two@test", now(), move_to("2026-01-19T11:00 Asia/Karachi")).unwrap();
    let before = split.before.as_ref().unwrap();
    assert_eq!(all(before), ["2026-01-05T09:00", "2026-01-12T09:00"]);
    // Five in all: two before and three after.
    assert_eq!(all(&split.after), ["2026-01-19T11:00", "2026-01-26T11:00", "2026-02-02T11:00"]);
    assert_eq!((before.uid(), split.after.uid()), ("one@test", "two@test"));
    assert_eq!(split.after.event().continues.as_deref(), Some("one@test"));
    // Each change stays with its own half.
    assert_eq!((before.changed()[0].title.as_str(), split.after.changed()[0].title.as_str()), ("Early", "Late"));
    assert_eq!(split.after.changed()[0].uid, "two@test");
    assert_eq!(split.undo(), series);
}

#[test]
fn this_and_later_from_the_first_is_all_of_them() {
    let split = mondays().change_from(&when(MON), "two@test", now(), |e| e.title = "New".into()).unwrap();
    assert!(split.before.is_none());
    assert_eq!((split.after.uid(), split.after.event().title.as_str()), ("one@test", "New"));
    assert_eq!(all(&split.after).len(), 5);
}

#[test]
fn nothing_is_left_before_when_all_of_it_was_skipped() {
    let mut series = mondays();
    series.skip(&when(MON), now()).unwrap();
    assert!(series.change_from(&when(SECOND), "two@test", now(), |_| ()).unwrap().before.is_none());
    assert_eq!(series.end_before(&when(SECOND), now()), Ok(None));
}

#[test]
fn ending_a_series_early() {
    let rest = mondays().end_before(&when(THIRD), now()).unwrap().unwrap();
    assert_eq!(all(&rest).len(), 2);
    let days = repeating("2026-01-05", "FREQ=DAILY").end_before(&when("2026-01-08"), now()).unwrap().unwrap();
    assert_eq!(all(&days), ["2026-01-05", "2026-01-06", "2026-01-07"]);
    let floating = repeating("2026-01-05T07:00", "FREQ=DAILY").end_before(&when("2026-01-07T07:00"), now()).unwrap();
    assert_eq!(all(&floating.unwrap()).len(), 2);
}

#[test]
fn moving_all_takes_everything_along() {
    let mut series = mondays();
    series.skip(&when(SECOND), now()).unwrap();
    series.change_one(&when(THIRD), now(), |e| e.title = "Exam".into()).unwrap();
    series.change_one(&when("2026-01-26T09:00 Asia/Karachi"), now(), move_to("2026-01-28T16:00 Asia/Karachi")).unwrap();
    // From Monday at nine to Tuesday at ten.
    series.change_all(now(), |event| {
        event.start = when("2026-01-06T10:00 Asia/Karachi");
        event.location = "Room 4".into();
    });
    assert_eq!(all(&series), ["2026-01-06T10:00", "2026-01-20T10:00", "2026-01-28T16:00", "2026-02-03T10:00"]);
    let exam = &series.changed()[0];
    assert_eq!((exam.title.as_str(), exam.location.as_str()), ("Exam", "Room 4"));
}

#[test]
fn a_later_hour_does_not_lose_the_last_day() {
    let mut series = repeating(MON, "FREQ=DAILY;UNTIL=20260107T040000Z");
    series.change_all(now(), move_to("2026-01-05T15:00 Asia/Karachi"));
    assert_eq!(all(&series), ["2026-01-05T15:00", "2026-01-06T15:00", "2026-01-07T15:00"]);
}

#[test]
fn a_new_rule_drops_only_the_changes_that_no_longer_fit() {
    let mut series = repeating(MON, "FREQ=DAILY;COUNT=20");
    for (day, title) in [("06", "Tuesday"), ("12", "Monday")] {
        series
            .change_one(&when(&format!("2026-01-{day}T09:00 Asia/Karachi")), now(), |e| e.title = title.into())
            .unwrap();
    }
    series.skip(&when("2026-01-07T09:00 Asia/Karachi"), now()).unwrap();
    series.change_all(now(), |e| e.rule = Some(Rule::weekly_on([jiff::civil::Weekday::Monday])));
    assert_eq!(series.changed().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Monday"]);
    assert!(series.event().skipped.is_empty());
    series.change_all(now(), |e| e.rule = None);
    assert_eq!((all(&series).len(), series.changed().len()), (1, 0));
}

#[test]
fn a_timed_series_can_become_whole_days() {
    let mut series = mondays();
    series.skip(&when(SECOND), now()).unwrap();
    series.change_all(now(), |e| {
        e.start = when("2026-01-05");
        e.ending = Ending::Open;
    });
    assert_eq!(all(&series), ["2026-01-05", "2026-01-19", "2026-01-26", "2026-02-02"]);
}

#[test]
fn a_change_at_a_missing_hour_finds_its_occurrence() {
    // 02:30 does not exist in Berlin on 29 March 2026.
    let id = when("2026-03-29T02:30 Europe/Berlin");
    let mut series = repeating("2026-03-28T02:30 Europe/Berlin", "FREQ=DAILY;COUNT=3");
    series.skip(&id, now()).unwrap();
    assert_eq!(all(&series), ["2026-03-28T02:30", "2026-03-30T02:30"]);
    let mut again = repeating("2026-03-28T02:30 Europe/Berlin", "FREQ=DAILY;COUNT=3");
    again.skip(&when("2026-03-29T01:30 UTC"), now()).unwrap();
    assert_eq!(all(&again), all(&series));
}

#[test]
fn days_added_by_hand() {
    let mut event = hour(MON);
    event.rule = Some(Rule::parse("FREQ=WEEKLY;COUNT=2").unwrap());
    event.extra = vec![
        ExtraDate { start: when("2026-01-08T18:00 Asia/Karachi"), ending: Some(Ending::After(Span::hours(3))) },
        // Already there by the rule.
        ExtraDate { start: when(SECOND), ending: None },
    ];
    let mut series = Series::new(event);
    assert_eq!(all(&series), ["2026-01-05T09:00", "2026-01-08T18:00", "2026-01-12T09:00"]);
    let extra = when("2026-01-08T18:00 Asia/Karachi");
    assert_eq!(series.change_from(&extra, "x", now(), |_| ()).unwrap_err(), EditError::AddedByHand);
    series.skip(&extra, now()).unwrap();
    assert_eq!(all(&series).len(), 2);
}
