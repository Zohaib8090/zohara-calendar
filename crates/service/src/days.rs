//! Public holidays and religious days. Nobody has to add them, and they cannot
//! be changed: they are worked out from lists that come with the calendar.

use std::collections::HashMap;
use std::sync::OnceLock;

use jiff::ToSpan;
use jiff::civil::Date;
use zohara_calendar_core::hijri::HijriDate;

const HOLIDAYS: &str = include_str!("../../../data/holidays.txt");

/// Holidays are red on most printed calendars.
pub const HOLIDAY_COLOR: &str = "#ef6f82";
/// The calendar with the holidays of the country.
pub const HOLIDAYS_ID: &str = "holidays";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Faith {
    Islam,
    Christianity,
    Hinduism,
    Judaism,
    Buddhism,
    Sikhism,
}

impl Faith {
    pub const ALL: [Faith; 6] =
        [Faith::Islam, Faith::Christianity, Faith::Hinduism, Faith::Judaism, Faith::Buddhism, Faith::Sikhism];

    pub fn name(self) -> &'static str {
        ["islam", "christian", "hindu", "jewish", "buddhist", "sikh"][self as usize]
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|faith| faith.name() == name)
    }

    pub fn title(self) -> &'static str {
        ["Islamic days", "Christian days", "Hindu days", "Jewish days", "Buddhist days", "Sikh days"][self as usize]
    }

    /// The colour each religion is best known by: green for Islam, the purple
    /// of Lent and Advent, saffron, the blue of tekhelet, the yellow of the
    /// monks' robes, and the deep saffron of the Sikh flag. Christianity's
    /// white would not show on a light page.
    pub fn color(self) -> &'static str {
        ["#3fae5c", "#a98bf0", "#ffa94d", "#5aa9e6", "#e6c53a", "#f27a30"][self as usize]
    }

    /// The name of its calendar here.
    pub fn id(self) -> String {
        format!("religion-{}", self.name())
    }
}

/// What most people in a country keep, for a start. They can choose others.
pub fn usual_faiths(country: &str) -> Vec<Faith> {
    const ISLAM: &str = "AE AF AL AZ BD BF BH BN DJ DZ EG EH GM GN ID IQ IR JO KG KM KW KZ LB LY MA ML MR MV MY NE NG \
                         OM PK PS QA SA SD SL SN SO SY TD TJ TM TN TR UZ XK YE YT";
    const BUDDHISM: &str = "BT KH LA LK MM MN TH";
    const NONE: &str = "BA CN HK JP KP KR MO SG TW VN";
    let among = |list: &str| list.split_whitespace().any(|code| code == country);
    match country {
        "" => Vec::new(),
        "IL" => vec![Faith::Judaism],
        "IN" => vec![Faith::Hinduism, Faith::Islam, Faith::Sikhism],
        "NP" | "MU" => vec![Faith::Hinduism],
        "NG" | "LB" | "ET" | "ER" | "TZ" => vec![Faith::Islam, Faith::Christianity],
        _ if among(ISLAM) => vec![Faith::Islam],
        _ if among(BUDDHISM) => vec![Faith::Buddhism],
        _ if among(NONE) => Vec::new(),
        _ => vec![Faith::Christianity],
    }
}

/// The list with the days of a religion as a country keeps them.
fn list_for(faith: Faith, country: &str) -> &'static str {
    match (faith, country) {
        (Faith::Christianity, "BG" | "CY" | "GR" | "RO" | "UA") => "orthodox",
        (Faith::Christianity, "BY" | "GE" | "MD" | "ME" | "MK" | "RS" | "RU") => "julian",
        (Faith::Christianity, "EG" | "ER" | "ET") => "oriental",
        (Faith::Judaism, "IL") => "jewish-israel",
        (Faith::Buddhism, "KH" | "LA" | "MM" | "TH") => "theravada",
        _ => faith.name(),
    }
}

/// How many days later than calculated a Hijri month usually begins, because
/// there the new moon has to be seen.
pub fn usual_moon(country: &str) -> i8 {
    i8::from(matches!(country, "BD" | "IN" | "IR" | "LK" | "MA" | "MM" | "NP" | "OM" | "PK"))
}

/// One line of the list: the same day in many years.
struct Line {
    name: &'static str,
    faith: Option<Faith>,
    /// Worked out ahead of time; the moon or a government decides.
    estimated: bool,
    season: bool,
    length: i64,
    dates: Vec<Date>,
}

fn lists() -> &'static HashMap<&'static str, Vec<Line>> {
    static LISTS: OnceLock<HashMap<&'static str, Vec<Line>>> = OnceLock::new();
    LISTS.get_or_init(|| {
        let mut lists: HashMap<&str, Vec<Line>> = HashMap::new();
        let (mut now, mut years) = ("", 2020..=2040);
        for line in HOLIDAYS.lines().filter(|line| !line.starts_with('#')) {
            if let Some(name) = line.strip_prefix('@') {
                now = name;
            } else if let Some((first, last)) = line.strip_prefix("years ").and_then(|y| y.split_once(' ')) {
                years = first.parse().unwrap_or(2020)..=last.parse().unwrap_or(2040);
            } else if let Some(line) = read_line(line, &years) {
                lists.entry(now).or_default().push(line);
            }
        }
        lists
    })
}

fn read_line(line: &'static str, years: &std::ops::RangeInclusive<i16>) -> Option<Line> {
    let mut parts = line.split('|');
    let (name, faith, moon, length) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?.parse().ok()?);
    let mut dates = Vec::new();
    for text in parts.next()?.split(',') {
        let (day, span) = text.split_once(':').map_or((text, None), |(day, span)| (day, Some(span)));
        if day.len() == 8 {
            dates.push(Date::strptime("%Y%m%d", day).ok()?);
            continue;
        }
        let (month, day) = (day.get(..2)?.parse().ok()?, day.get(2..)?.parse().ok()?);
        let span = match span.and_then(|span| span.split_once('-')) {
            Some((first, last)) => first.parse().ok()?..=last.parse().ok()?,
            None => years.clone(),
        };
        // The 29th of February is only in some of them.
        dates.extend(span.filter_map(|year| Date::new(year, month, day).ok()));
    }
    dates.sort_unstable();
    Some(Line { name, faith: Faith::named(faith), estimated: moon == "?", season: moon == "season", length, dates })
}

/// Whose days to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub country: String,
    /// Whether to show the holidays that have nothing to do with `faiths`.
    pub holidays: bool,
    pub faiths: Vec<Faith>,
    /// Days that a Hijri month begins after the calculated one.
    pub moon: i8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub name: String,
    pub faith: Option<Faith>,
    pub first: Date,
    pub length: i64,
    /// A long time, such as Ramadan, that other days lie in.
    pub season: bool,
    pub notes: String,
    /// The calendar it is shown in.
    pub calendar: String,
}

impl Day {
    /// The day after its last one.
    pub fn end(&self) -> Date {
        self.first.checked_add(self.length.days()).unwrap_or(self.first)
    }

    pub fn color(&self) -> &'static str {
        self.faith.map_or(HOLIDAY_COLOR, Faith::color)
    }

    /// Stays the same from year to year, like the name of a repeating event.
    pub fn id(&self) -> String {
        let slug: String = self.name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        format!("{}:{}", self.calendar, slug.to_lowercase())
    }
}

/// The days that every Muslim calendar has: month, day, how many, name.
/// Ramadan is as long as its month, and worked out apart.
const ISLAMIC: [(u8, u8, i64, &str); 9] = [
    (1, 1, 1, "Islamic New Year"),
    (1, 10, 1, "Ashura"),
    (3, 12, 1, "Mawlid"),
    (7, 27, 1, "Isra and Miraj"),
    (8, 15, 1, "Shab-e-Barat"),
    (9, 27, 1, "Laylat al-Qadr"),
    (10, 1, 3, "Eid al-Fitr"),
    (12, 9, 1, "Day of Arafah"),
    (12, 10, 4, "Eid al-Adha"),
];
const RAMADAN: &str = "Ramadan";

/// Whether two names mean the same feast, whatever a country calls it.
fn feast(name: &str) -> Option<u8> {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    Some(match () {
        () if has(&["arafa"]) => 0,
        () if has(&["fitr", "fetr", "ramazan bay", "ramadan bay", "puasa", "aidilfitri", "bajram"]) => 1,
        () if has(&["adha", "azha", "zuha", "kurban", "qurban", "sacrifice", "haji", "aidiladha"]) => 2,
        () if has(&["ashura", "ashoora"]) => 3,
        () if has(&["milad", "mawlid", "maulid", "mouloud", "prophet's birth", "birth of", "prophet muhammad"]) => 4,
        () if has(&["islamic new year", "hijri", "awal muharram", "muharram"]) => 5,
        () if has(&["isra", "miraj", "mi'raj"]) => 6,
        () if has(&["christmas eve"]) => 20,
        () if has(&["christmas", "nativity of christ"]) => 21,
        () if has(&["easter monday"]) => 22,
        () if has(&["easter"]) => 23,
        () if has(&["good friday", "holy friday"]) => 24,
        () if has(&["whit monday", "pentecost monday", "monday of the holy"]) => 25,
        () if has(&["pentecost", "whit sunday"]) => 26,
        () if has(&["ascension"]) => 27,
        () if has(&["epiphany"]) => 28,
        () if has(&["all saints"]) => 29,
        () if has(&["palm sunday"]) => 30,
        () if has(&["diwali", "deepavali"]) => 40,
        () if has(&["dussehra"]) => 41,
        () if has(&["holi"]) => 42,
        () if has(&["shivaratri"]) => 43,
        () if has(&["janmashtami"]) => 44,
        () if has(&["ram navami"]) => 45,
        () if has(&["pesach", "passover"]) => 50,
        () if has(&["rosh hashanah"]) => 51,
        () if has(&["yom kippur"]) => 52,
        () if has(&["sukkot"]) => 53,
        () if has(&["shavuot"]) => 54,
        () if has(&["guru nanak"]) => 60,
        () if has(&["vesak", "visakha", "buddha purnima", "buddha's birthday"]) => 61,
        () => return None,
    })
}

const BY_THE_MOON: &str = "It can still move by a day, because the moon has to be seen first.";

/// The days that touch `from` to `to`, both included.
pub fn between(choice: &Choice, from: Date, to: Date) -> Vec<Day> {
    // Room for the longest season, and for months that begin later here.
    let early = from.checked_sub(100.days()).unwrap_or(from);
    let late = to.checked_add(3.days()).unwrap_or(to);
    let country = crate::place::name(&choice.country).unwrap_or("your country");
    let mut days: Vec<Day> = Vec::new();
    for line in lists().get(choice.country.as_str()).into_iter().flatten() {
        // Those lists are calculated, and do not know how it is done here.
        let by_moon = line.estimated && line.faith == Some(Faith::Islam);
        for first in dates(line, early, late) {
            let first = if by_moon { by_our_moon(line, first, choice.moon) } else { first };
            let mut notes = format!("Public holiday in {country}.");
            if by_moon {
                notes.push_str(&format!("\n{BY_THE_MOON}"));
            } else if line.estimated {
                notes.push_str("\nThe government can still change the day.");
            }
            let shown = line.faith.filter(|faith| choice.faiths.contains(faith));
            let calendar = shown.map_or(HOLIDAYS_ID.to_owned(), Faith::id);
            days.push(Day {
                name: line.name.into(),
                faith: line.faith,
                first,
                length: line.length,
                season: false,
                notes,
                calendar,
            });
        }
    }
    for faith in &choice.faiths {
        if *faith == Faith::Islam {
            add_islamic(&mut days, choice.moon, early, late);
            continue;
        }
        for line in lists().get(list_for(*faith, &choice.country)).into_iter().flatten() {
            for first in dates(line, early, late) {
                add(&mut days, *faith, (line.name, first, line.length), line.season, "");
            }
        }
    }
    let wanted = |day: &Day| choice.holidays || day.calendar != HOLIDAYS_ID;
    days.retain(|day| wanted(day) && day.first <= to && day.end() > from);
    days.sort_by(|a, b| (a.first, -a.length, &a.name).cmp(&(b.first, -b.length, &b.name)));
    days
}

/// Adds a day of a religion that its country may have already. The country's
/// own name and dates win over the general ones, except that a feast lasts
/// longer than the one day that is a public holiday.
fn add(days: &mut Vec<Day>, faith: Faith, (name, first, length): (&str, Date, i64), season: bool, notes: &str) {
    let same = |day: &&mut Day| {
        let near = day.first.duration_until(first).as_hours().abs() <= 5 * 24;
        near && !day.season && day.faith == Some(faith) && feast(&day.name).is_some() && feast(&day.name) == feast(name)
    };
    if let Some(day) = days.iter_mut().filter(|_| !season).find(same) {
        let to_end = day.first.duration_until(first).as_hours() / 24 + length;
        if day.length < 3 && to_end > day.length {
            let free = if day.length == 1 { "Only the first day is" } else { "Only the first 2 days are" };
            day.notes = day.notes.replacen("Public holiday", &format!("{free} a public holiday"), 1);
            day.length = to_end;
        }
        return;
    }
    let (name, notes, calendar) = (name.to_owned(), notes.to_owned(), faith.id());
    days.push(Day { name, faith: Some(faith), first, length, season, notes, calendar });
}

/// The list was calculated with another table, which can be a day off. Two
/// tables would leave a day between Ramadan and Eid, so ours counts.
fn by_our_moon(line: &Line, first: Date, moon: i8) -> Date {
    let usual = later(first, moon);
    let day = match feast(line.name) {
        Some(0) => (12, 9),
        Some(1) => (10, 1),
        Some(2) => (12, 10),
        // Where two days are free, the first is the one before.
        Some(3) => (1, if line.length == 2 { 9 } else { 10 }),
        Some(4) => (3, 12),
        Some(5) => (1, 1),
        Some(6) => (7, 27),
        _ => return usual,
    };
    let is_it = |date: &Date| HijriDate::of(*date, -moon).is_some_and(|h| (h.month, h.day) == day);
    [0, 1, -1, 2, -2].into_iter().map(|by| later(usual, by)).find(is_it).unwrap_or(usual)
}

fn add_islamic(days: &mut Vec<Day>, moon: i8, from: Date, to: Date) {
    let mut day = from;
    while day <= to {
        let Ok(next) = day.tomorrow() else { break };
        if let Some(hijri) = HijriDate::of(day, -moon) {
            let notes = || format!("{} {} {}.\n{BY_THE_MOON}", hijri.day, hijri.month_name(), hijri.year);
            if let Some((.., length, name)) = ISLAMIC.iter().find(|(m, d, ..)| (*m, *d) == (hijri.month, hijri.day)) {
                add(days, Faith::Islam, (name, day, *length), false, &notes());
            }
            if (hijri.month, hijri.day) == (9, 1) {
                // Until the next month begins: 29 days or 30.
                let ends = |length: &i64| {
                    let after = day.checked_add(length.days()).ok().and_then(|day| HijriDate::of(day, -moon));
                    after.is_none_or(|after| after.month != 9)
                };
                let mut length = (29..=30).find(ends).unwrap_or(30);
                // Where the day of Eid has been announced, it ended there.
                let announced = days.iter().filter(|d| feast(&d.name) == Some(1));
                let announced = announced.map(|d| day.duration_until(d.first).as_hours() / 24);
                let known = announced.into_iter().find(|length| (29..=31).contains(length));
                length = known.unwrap_or(length);
                // No month has 31 days, so it began later too.
                let day = if length > 30 { next } else { day };
                let length = length.min(30);
                let month = format!("The month of Ramadan {}.\n{BY_THE_MOON}", hijri.year);
                add(days, Faith::Islam, (RAMADAN, day, length), true, &month);
            }
        }
        day = next;
    }
}

fn dates(line: &Line, from: Date, to: Date) -> impl Iterator<Item = Date> + '_ {
    let start = line.dates.partition_point(|day| *day < from);
    line.dates[start..].iter().copied().take_while(move |day| *day <= to)
}

fn later(day: Date, by: i8) -> Date {
    day.checked_add(by.days()).unwrap_or(day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn pakistan() -> Choice {
        Choice { country: "PK".into(), holidays: true, faiths: vec![Faith::Islam], moon: usual_moon("PK") }
    }

    fn usual(country: &str) -> Choice {
        Choice { country: country.into(), holidays: true, faiths: usual_faiths(country), moon: usual_moon(country) }
    }

    fn of(choice: &Choice, year: i16) -> Vec<(String, String)> {
        let days = between(choice, date(year, 1, 1), date(year, 12, 31));
        days.into_iter().map(|day| (day.name, day.first.to_string())).collect()
    }

    #[test]
    fn pakistan_has_its_days() {
        let days = of(&pakistan(), 2026);
        let has = |name: &str, day: &str| assert!(days.contains(&(name.into(), day.into())), "{name}: {days:?}");
        has("Quaid-e-Azam Day", "2026-12-25");
        has("Iqbal Day", "2026-11-09");
        has("Independence Day", "2026-08-14");
        has("Pakistan Day", "2026-03-23");
        has("Ramadan", "2026-02-19");
        let days = between(&pakistan(), date(2026, 12, 25), date(2026, 12, 25));
        assert_eq!((days.len(), days[0].color(), days[0].calendar.as_str()), (1, HOLIDAY_COLOR, "holidays"));
    }

    #[test]
    fn a_feast_is_there_once_and_in_its_colour() {
        for country in lists().keys().filter(|name| name.len() == 2) {
            let choice = usual(country);
            for year in [2025, 2027, 2033] {
                let mut seen: Vec<(u8, Date, String)> = Vec::new();
                for day in between(&choice, date(year, 1, 1), date(year, 12, 31)) {
                    let Some(kind) = feast(&day.name).filter(|_| day.faith == Some(Faith::Islam)) else { continue };
                    let twice = seen.iter().find(|(k, d, name)| {
                        *k == kind
                            && *name != day.name
                            && d.duration_until(day.first).as_hours().abs() < 48
                            && !day.notes.starts_with("Public")
                    });
                    assert!(twice.is_none(), "{country} {year}: {day:?} and {twice:?}");
                    seen.push((kind, day.first, day.name.clone()));
                }
            }
        }
        let eid = between(&pakistan(), date(2027, 3, 1), date(2027, 3, 20));
        let eid: Vec<_> = eid.iter().filter(|day| feast(&day.name) == Some(1)).collect();
        assert_eq!((eid.len(), eid[0].length, eid[0].color()), (1, 3, Faith::Islam.color()));
        assert!(eid[0].notes.contains("moon"));
    }

    #[test]
    fn the_calculated_feasts_agree_with_the_list() {
        // Two sources, a day apart at most.
        let mut compared = 0;
        for line in lists()["PK"].iter().filter(|line| line.estimated && feast(line.name) == Some(1)) {
            for first in &line.dates {
                let hijri = [-1, 0, 1].map(|by| HijriDate::of(*first, by).unwrap());
                assert!(hijri.iter().any(|h| (h.month, h.day) == (10, 1)), "{first}");
                compared += 1;
            }
        }
        assert!(compared >= 10);
    }

    #[test]
    fn each_place_has_its_own() {
        let has = |code: &str, year, name: &str, day: &str| {
            let days = of(&usual(code), year);
            assert!(days.contains(&(name.into(), day.into())), "{code}: {days:?}");
        };
        has("US", 2026, "Thanksgiving Day", "2026-11-26");
        has("GB", 2027, "Easter", "2027-03-28");
        has("GR", 2026, "Easter", "2026-04-12");
        has("IN", 2026, "Republic Day", "2026-01-26");
        has("IL", 2026, "Purim", "2026-03-03");
        let abroad = Choice { faiths: vec![Faith::Islam], ..usual("GB") };
        assert!(of(&abroad, 2026).iter().any(|(name, _)| name == "Eid al-Fitr"));
        assert!(of(&abroad, 2026).iter().any(|(name, _)| name == "Christmas Day"), "a public holiday all the same");
        assert_eq!(of(&Choice::default(), 2026), []);
    }

    #[test]
    fn colours_can_be_told_apart() {
        let all: std::collections::HashSet<_> = Faith::ALL.iter().map(|faith| faith.color()).collect();
        assert_eq!(all.len(), Faith::ALL.len());
    }

    #[test]
    fn what_lasts_longer_is_shown_whole() {
        let span = |choice: &Choice, year: i16, name: &str| {
            let days = between(choice, date(year, 1, 1), date(year, 12, 31));
            let day = days.iter().find(|day| day.name == name && day.first.year() == year);
            let day = day.unwrap_or_else(|| panic!("{name}: {days:?}"));
            (day.first.to_string(), day.end().yesterday().unwrap().to_string(), day.season)
        };
        let is = |from: &str, to: &str, season| (from.to_owned(), to.to_owned(), season);
        assert_eq!(span(&pakistan(), 2027, "Ramadan"), is("2027-02-09", "2027-03-09", true));
        assert_eq!(span(&pakistan(), 2027, "Eid-ul-Fitr"), is("2027-03-10", "2027-03-12", false));
        assert_eq!(span(&usual("IN"), 2026, "Diwali festival"), is("2026-11-06", "2026-11-11", true));
        assert_eq!(span(&usual("IN"), 2026, "Navratri"), is("2026-10-11", "2026-10-19", true));
        assert_eq!(span(&usual("GB"), 2027, "Lent"), is("2027-02-10", "2027-03-27", true));
        assert_eq!(span(&usual("GB"), 2026, "Advent"), is("2026-11-29", "2026-12-24", true));
        assert_eq!(span(&usual("GR"), 2026, "Great Lent"), is("2026-02-23", "2026-04-11", true));
        // One day off, and a feast of a week.
        assert_eq!(span(&usual("IL"), 2026, "Pesach"), is("2026-04-02", "2026-04-08", false));
        assert_eq!(span(&usual("VN"), 2026, "Lunar New Year"), is("2026-02-17", "2026-02-20", false));
        assert_eq!(span(&usual("TH"), 2026, "Vassa, the rains retreat"), is("2026-07-30", "2026-10-26", true));

        // It is there on each of its days, and starts where it starts.
        for day in [date(2027, 2, 9), date(2027, 2, 25), date(2027, 3, 9)] {
            let found = between(&pakistan(), day, day);
            assert!(found.iter().any(|d| d.name == "Ramadan" && d.first == date(2027, 2, 9)), "{day}");
        }
        let eid = between(&pakistan(), date(2027, 3, 10), date(2027, 3, 10));
        assert!(!eid.iter().any(|day| day.season));
    }

    #[test]
    fn ramadan_ends_where_eid_begins() {
        for country in ["PK", "SA", "ID", "GB", "TR", "MA"] {
            let choice = Choice { faiths: vec![Faith::Islam], ..usual(country) };
            for year in 2026..=2040 {
                for day in between(&choice, date(year, 1, 1), date(year, 12, 31)) {
                    if day.name == RAMADAN {
                        assert!((29..=30).contains(&day.length));
                        let after = between(&choice, day.end(), day.end());
                        let eid = after.iter().find(|d| feast(&d.name) == Some(1));
                        assert!(eid.is_some_and(|eid| eid.length >= 2), "{country} {day:?}: {after:?}");
                    }
                }
            }
        }
    }
}
