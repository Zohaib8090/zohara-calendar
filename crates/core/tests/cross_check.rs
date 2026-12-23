//! The same rules worked out by a second, independent library. Ours and
//! `rrule` have to name the same instants.

mod common;
use common::*;
use proptest::prelude::*;
use zohara_calendar_core::rule::Budget;
use zohara_calendar_core::*;

const ZONES: [&str; 5] = ["Asia/Karachi", "America/New_York", "Europe/Berlin", "Australia/Lord_Howe", "UTC"];

/// The first occurrences according to the other library.
fn theirs(start: &str, zone: &str, rule: &str, most: u16) -> Option<Vec<i64>> {
    let head = if zone == "UTC" { format!("DTSTART:{start}Z") } else { format!("DTSTART;TZID={zone}:{start}") };
    let set: rrule::RRuleSet = format!("{head}\nRRULE:{rule}").parse().ok()?;
    Some(set.all(most).dates.iter().map(|d| d.timestamp()).collect())
}

fn ours(start: &str, zone: &str, rule: &str, until: i64) -> Vec<i64> {
    let start = format!(
        "{}-{}-{}T{}:{}:{} {zone}",
        &start[..4],
        &start[4..6],
        &start[6..8],
        &start[9..11],
        &start[11..13],
        &start[13..]
    );
    let series = repeating(&start, rule);
    let from = series.event().start.instant(&karachi()).unwrap();
    let to = jiff::Timestamp::from_second(until + 1).unwrap();
    let mut budget = Budget::new(10_000_000);
    let found = series.occurrences(&Window::new(from, to, karachi()), &mut budget);
    assert!(!budget.is_spent());
    found.iter().map(|o| o.starts_at.as_second()).collect()
}

/// Compares the two, and says how many occurrences agreed.
fn compare(start: &str, zone: &str, rule: &str) -> Result<usize, String> {
    let Some(mut theirs) = theirs(start, zone, rule, 60) else { return Ok(0) };
    // Their zone data ends with the year 2099 and has no summer time after it.
    theirs.retain(|at| *at < 4_102_444_800);
    let Some(&last) = theirs.last() else { return Ok(0) };
    let mut ours = ours(start, zone, rule, last);
    // We always count the start as the first; they do only when the rule
    // picks it. That is a choice, so it is left out of the comparison.
    let first = when_instant(start, zone);
    if theirs.first() != Some(&first) {
        ours.retain(|at| *at != first);
        // With a count, one of the count was then used up by the start.
        if rule.contains("COUNT=") {
            theirs.pop();
            ours.truncate(theirs.len());
        }
    }
    if ours == theirs {
        Ok(ours.len())
    } else {
        Err(format!("{rule} from {start} {zone}\nours   {ours:?}\ntheirs {theirs:?}"))
    }
}

fn when_instant(start: &str, zone: &str) -> i64 {
    let wall = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%S", start).unwrap();
    Zone::named(zone).unwrap().instant(wall).unwrap().as_second()
}

/// The examples printed in the standard, RFC 5545 section 3.8.5.3, except the
/// ones that repeat within a day.
const EXAMPLES: [(&str, &str); 31] = [
    ("19970902T090000", "FREQ=DAILY;COUNT=10"),
    ("19970902T090000", "FREQ=DAILY;UNTIL=19971224T000000Z"),
    ("19970902T090000", "FREQ=DAILY;INTERVAL=2"),
    ("19970902T090000", "FREQ=DAILY;INTERVAL=10;COUNT=5"),
    ("19980101T090000", "FREQ=YEARLY;UNTIL=20000131T140000Z;BYMONTH=1;BYDAY=SU,MO,TU,WE,TH,FR,SA"),
    ("19980101T090000", "FREQ=DAILY;UNTIL=20000131T140000Z;BYMONTH=1"),
    ("19970902T090000", "FREQ=WEEKLY;COUNT=10"),
    ("19970902T090000", "FREQ=WEEKLY;UNTIL=19971224T000000Z"),
    ("19970902T090000", "FREQ=WEEKLY;INTERVAL=2;WKST=SU"),
    ("19970902T090000", "FREQ=WEEKLY;COUNT=10;WKST=SU;BYDAY=TU,TH"),
    ("19970901T090000", "FREQ=WEEKLY;INTERVAL=2;UNTIL=19971224T000000Z;WKST=SU;BYDAY=MO,WE,FR"),
    ("19970902T090000", "FREQ=WEEKLY;INTERVAL=2;COUNT=8;WKST=SU;BYDAY=TU,TH"),
    ("19970905T090000", "FREQ=MONTHLY;COUNT=10;BYDAY=1FR"),
    ("19970907T090000", "FREQ=MONTHLY;INTERVAL=2;COUNT=10;BYDAY=1SU,-1SU"),
    ("19970922T090000", "FREQ=MONTHLY;COUNT=6;BYDAY=-2MO"),
    ("19970928T090000", "FREQ=MONTHLY;BYMONTHDAY=-3"),
    ("19970902T090000", "FREQ=MONTHLY;COUNT=10;BYMONTHDAY=2,15"),
    ("19970930T090000", "FREQ=MONTHLY;COUNT=10;BYMONTHDAY=1,-1"),
    ("19970910T090000", "FREQ=MONTHLY;INTERVAL=18;COUNT=10;BYMONTHDAY=10,11,12,13,14,15"),
    ("19970902T090000", "FREQ=MONTHLY;INTERVAL=2;BYDAY=TU"),
    ("19970610T090000", "FREQ=YEARLY;COUNT=10;BYMONTH=6,7"),
    ("19970310T090000", "FREQ=YEARLY;INTERVAL=2;COUNT=10;BYMONTH=1,2,3"),
    ("19970101T090000", "FREQ=YEARLY;INTERVAL=3;COUNT=10;BYYEARDAY=1,100,200"),
    ("19970519T090000", "FREQ=YEARLY;BYDAY=20MO"),
    ("19970512T090000", "FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO"),
    ("19970313T090000", "FREQ=YEARLY;BYMONTH=3;BYDAY=TH"),
    ("19970902T090000", "FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13"),
    ("19970913T090000", "FREQ=MONTHLY;BYDAY=SA;BYMONTHDAY=7,8,9,10,11,12,13"),
    ("19961105T090000", "FREQ=YEARLY;INTERVAL=4;BYMONTH=11;BYDAY=TU;BYMONTHDAY=2,3,4,5,6,7,8"),
    ("19970904T090000", "FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3"),
    ("19970929T090000", "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2"),
];

#[test]
fn the_examples_of_the_standard() {
    for (start, rule) in EXAMPLES {
        let agreed = compare(start, "America/New_York", rule).unwrap();
        assert!(agreed >= 3, "{rule}: only {agreed} compared");
    }
}

/// Guards against a comparison that passes because it compared nothing. The
/// other library refuses rules that end before they start.
#[test]
fn the_random_rules_are_really_compared() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let compared: Vec<usize> = (0..500)
        .map(|_| {
            let rule = a_rule().new_tree(&mut runner).unwrap().current();
            compare("20260328T023000", "Europe/Berlin", &rule).unwrap()
        })
        .collect();
    let useful = compared.iter().filter(|n| **n >= 3).count();
    assert!(useful > 300, "only {useful} of 500 rules gave something to compare");
    println!("{useful} of 500 rules compared, {} occurrences", compared.iter().sum::<usize>());
}

fn some<T: std::fmt::Debug + Clone + 'static>(values: &'static [T], most: usize) -> impl Strategy<Value = Vec<T>> {
    proptest::sample::subsequence(values, 1..=most)
}

fn join<T: ToString>(values: &[T]) -> String {
    values.iter().map(T::to_string).collect::<Vec<_>>().join(",")
}

fn a_rule() -> impl Strategy<Value = String> {
    const DAYS: &[&str] = &["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    const NTH: &[&str] = &["1MO", "2TU", "3TH", "4SA", "5WE", "-1FR", "-2SU", "-1MO"];
    const MONTH_DAYS: &[i32] = &[1, 2, 13, 15, 28, 29, 30, 31, -1, -2, -29, -31];
    const MONTHS: &[i32] = &[1, 2, 3, 6, 10, 11, 12];
    const YEAR_DAYS: &[i32] = &[1, 59, 60, 61, 100, 365, 366, -1, -366, -306];
    let by = prop_oneof![
        Just("FREQ=DAILY".to_owned()),
        some(DAYS, 5).prop_map(|d| format!("FREQ=DAILY;BYDAY={}", join(&d))),
        some(MONTH_DAYS, 4).prop_map(|d| format!("FREQ=DAILY;BYMONTHDAY={}", join(&d))),
        Just("FREQ=WEEKLY".to_owned()),
        some(DAYS, 7).prop_map(|d| format!("FREQ=WEEKLY;BYDAY={}", join(&d))),
        (some(DAYS, 5), some(MONTHS, 3)).prop_map(|(d, m)| format!(
            "FREQ=WEEKLY;BYDAY={};BYMONTH={}",
            join(&d),
            join(&m)
        )),
        Just("FREQ=MONTHLY".to_owned()),
        some(MONTH_DAYS, 4).prop_map(|d| format!("FREQ=MONTHLY;BYMONTHDAY={}", join(&d))),
        some(NTH, 3).prop_map(|d| format!("FREQ=MONTHLY;BYDAY={}", join(&d))),
        (some(DAYS, 5), proptest::sample::select(vec![1, 2, 3, -1, -2]))
            .prop_map(|(d, p)| format!("FREQ=MONTHLY;BYDAY={};BYSETPOS={p}", join(&d))),
        Just("FREQ=YEARLY".to_owned()),
        some(MONTHS, 3).prop_map(|m| format!("FREQ=YEARLY;BYMONTH={}", join(&m))),
        (some(MONTHS, 3), some(MONTH_DAYS, 3)).prop_map(|(m, d)| format!(
            "FREQ=YEARLY;BYMONTH={};BYMONTHDAY={}",
            join(&m),
            join(&d)
        )),
        (some(MONTHS, 3), some(NTH, 3)).prop_map(|(m, d)| format!(
            "FREQ=YEARLY;BYMONTH={};BYDAY={}",
            join(&m),
            join(&d)
        )),
        some(NTH, 3).prop_map(|d| format!("FREQ=YEARLY;BYDAY={}", join(&d))),
        some(YEAR_DAYS, 4).prop_map(|d| format!("FREQ=YEARLY;BYYEARDAY={}", join(&d))),
    ];
    let ends = prop_oneof![
        Just(String::new()),
        (1..40u32).prop_map(|n| format!(";COUNT={n}")),
        (2024..2035i32, 1..=12u32, 1..=28u32, 0..24u32)
            .prop_map(|(y, m, d, h)| format!(";UNTIL={y}{m:02}{d:02}T{h:02}3000Z")),
    ];
    let hours = prop_oneof![
        5 => Just(String::new()),
        1 => some(&[0, 2, 9, 15, 23], 3).prop_map(|h| format!(";BYHOUR={}", join(&h))),
    ];
    (by, 1..5u32, ends, proptest::sample::select(vec!["MO", "SU", "SA"]), hours).prop_map(
        |(by, interval, end, week, hours)| {
            let hours = if by.contains("SETPOS") { String::new() } else { hours };
            format!("{by};INTERVAL={interval}{end};WKST={week}{hours}")
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn random_rules(
        rule in a_rule(),
        zone in proptest::sample::select(&ZONES[..]),
        (year, month, day) in (2020..2030i32, 1..=12u32, 1..=28u32),
        // 02:30 is the hour that comes and goes.
        (hour, minute) in prop_oneof![(0..24u32, 0..60u32), Just((2, 30))],
    ) {
        let start = format!("{year}{month:02}{day:02}T{hour:02}{minute:02}00");
        if let Err(difference) = compare(&start, zone, &rule) {
            prop_assert!(false, "{}", difference);
        }
    }
}
