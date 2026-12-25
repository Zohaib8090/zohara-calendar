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

/// Where Easter follows the old calendar.
fn is_orthodox(country: &str) -> bool {
    matches!(
        country,
        "BY" | "CY" | "EG" | "ER" | "ET" | "GE" | "GR" | "MD" | "ME" | "MK" | "RO" | "BG" | "RS" | "RU" | "UA"
    )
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
    Some(Line { name, faith: Faith::named(faith), estimated: moon == "?", length, dates })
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

/// The days that every Muslim calendar has: month, day, name.
const ISLAMIC: [(u8, u8, &str); 10] = [
    (1, 1, "Islamic New Year"),
    (1, 10, "Ashura"),
    (3, 12, "Mawlid"),
    (7, 27, "Isra and Miraj"),
    (8, 15, "Shab-e-Barat"),
    (9, 1, "First day of Ramadan"),
    (9, 27, "Laylat al-Qadr"),
    (10, 1, "Eid al-Fitr"),
    (12, 9, "Day of Arafah"),
    (12, 10, "Eid al-Adha"),
];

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
        () if has(&["first day of ramadan", "beginning of ramadan"]) => 7,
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
    // Room for long feasts, and for months that begin later here.
    let early = from.checked_sub(12.days()).unwrap_or(from);
    let late = to.checked_add(3.days()).unwrap_or(to);
    let country = crate::place::name(&choice.country).unwrap_or("your country");
    let mut days: Vec<Day> = Vec::new();
    for line in lists().get(choice.country.as_str()).into_iter().flatten() {
        // Those lists are calculated, and do not know how it is done here.
        let by_moon = line.estimated && line.faith == Some(Faith::Islam);
        for first in dates(line, early, late) {
            let first = if by_moon { later(first, choice.moon) } else { first };
            let mut notes = format!("Public holiday in {country}.");
            if by_moon {
                notes.push_str(&format!("\n{BY_THE_MOON}"));
            } else if line.estimated {
                notes.push_str("\nThe government can still change the day.");
            }
            let shown = line.faith.filter(|faith| choice.faiths.contains(faith));
            let calendar = shown.map_or(HOLIDAYS_ID.to_owned(), Faith::id);
            days.push(Day { name: line.name.into(), faith: line.faith, first, length: line.length, notes, calendar });
        }
    }
    let mut add = |name: &str, faith: Faith, first: Date, length: i64, notes: &str| {
        // The country's own name and dates win over the general ones.
        let same = |day: &Day| {
            let near = day.first.duration_until(first).as_hours().abs() <= 5 * 24;
            near && day.faith == Some(faith) && feast(&day.name).is_some() && feast(&day.name) == feast(name)
        };
        if !days.iter().any(same) {
            days.push(Day {
                name: name.into(),
                faith: Some(faith),
                first,
                length,
                notes: notes.into(),
                calendar: faith.id(),
            });
        }
    };
    for faith in &choice.faiths {
        if *faith == Faith::Islam {
            let mut day = early;
            while day <= late {
                if let Some(hijri) = HijriDate::of(day, -choice.moon)
                    && let Some((.., name)) = ISLAMIC.iter().find(|(m, d, _)| (*m, *d) == (hijri.month, hijri.day))
                {
                    let notes = format!("{} {} {}.\n{BY_THE_MOON}", hijri.day, hijri.month_name(), hijri.year);
                    add(name, *faith, day, 1, &notes);
                }
                let Ok(next) = day.tomorrow() else { break };
                day = next;
            }
            continue;
        }
        let orthodox = *faith == Faith::Christianity && is_orthodox(&choice.country);
        let list = if orthodox { "orthodox" } else { faith.name() };
        for line in lists().get(list).into_iter().flatten() {
            for first in dates(line, early, late) {
                add(line.name, *faith, first, line.length, "");
            }
        }
    }
    let wanted = |day: &Day| choice.holidays || day.calendar != HOLIDAYS_ID;
    days.retain(|day| wanted(day) && day.first <= to && day.end() > from);
    days.sort_by(|a, b| (a.first, -a.length, &a.name).cmp(&(b.first, -b.length, &b.name)));
    days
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
        has("First day of Ramadan", "2026-02-19");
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
}
