//! The Hijri date of a day.

use icu_calendar::cal::Hijri;
use jiff::ToSpan;
use jiff::civil::Date;

/// A date in the Umm al-Qura calendar, which is calculated ahead of time.
///
/// Months in Pakistan begin with a sighting of the moon and often start a day
/// later, so the person can shift the calculated date by up to two days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HijriDate {
    pub year: i32,
    /// 1 is Muharram, 9 is Ramadan.
    pub month: u8,
    pub day: u8,
}

const MONTHS: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabi al-Awwal",
    "Rabi al-Thani",
    "Jumada al-Awwal",
    "Jumada al-Thani",
    "Rajab",
    "Shaban",
    "Ramadan",
    "Shawwal",
    "Dhu al-Qadah",
    "Dhu al-Hijjah",
];

impl HijriDate {
    /// `adjust` is the person's correction in days, held between -2 and 2.
    pub fn of(date: Date, adjust: i8) -> Option<Self> {
        let date = date.checked_add(adjust.clamp(-2, 2).days()).ok()?;
        let iso = icu_calendar::Date::try_new_iso(date.year().into(), date.month() as u8, date.day() as u8).ok()?;
        let hijri = iso.to_calendar(Hijri::new_umm_al_qura());
        Some(HijriDate {
            year: hijri.year().extended_year(),
            month: hijri.month().ordinal,
            day: hijri.day_of_month().0,
        })
    }

    pub fn month_name(self) -> &'static str {
        MONTHS[usize::from(self.month.clamp(1, 12)) - 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn known_days() {
        // Published Umm al-Qura dates: 1 Muharram 1446 and 1 Ramadan 1446.
        let of = |d| HijriDate::of(d, 0).unwrap();
        assert_eq!(of(date(2024, 7, 7)), HijriDate { year: 1446, month: 1, day: 1 });
        assert_eq!(of(date(2025, 3, 1)), HijriDate { year: 1446, month: 9, day: 1 });
        assert_eq!(of(date(2025, 3, 1)).month_name(), "Ramadan");
    }

    #[test]
    fn a_later_moon_moves_the_date_back() {
        // Ramadan 1446 began in Pakistan on 2 March 2025, a day later.
        assert_eq!(HijriDate::of(date(2025, 3, 2), -1), HijriDate::of(date(2025, 3, 1), 0));
        assert_eq!(HijriDate::of(date(2025, 3, 2), -100), HijriDate::of(date(2025, 3, 2), -2));
    }
}
