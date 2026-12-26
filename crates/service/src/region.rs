//! Holidays and religious days as calendars that nobody can change, for the
//! country the person is in and the religions they chose.

use jiff::civil::{Date, Time};
use jiff::{Timestamp, ToSpan};
use zohara_calendar_client as wire;
use zohara_calendar_client::{CalendarChanges, Error, moment};
use zohara_calendar_core::When;

use crate::days::{self, Choice, Day, Faith, HOLIDAYS_ID};
use crate::place;
use crate::state::{State, failure, name_of};

type Result<T> = std::result::Result<T, Error>;

/// Whether an id is that of a holiday or of a calendar of them.
pub fn is_day(id: &str) -> bool {
    let calendar = id.split(':').next().unwrap_or(id);
    calendar == HOLIDAYS_ID || calendar.strip_prefix("religion-").is_some_and(|name| Faith::named(name).is_some())
}

pub fn changeable(id: &str) -> Result<()> {
    if is_day(id) {
        return Err(Error::Invalid("holidays and religious days cannot be changed, only hidden".into()));
    }
    Ok(())
}

impl State {
    fn meta(&self, key: &str) -> Result<Option<String>> {
        self.store.meta(key).map_err(failure)
    }

    fn is_on(&self, key: &str, usual: bool) -> Result<bool> {
        Ok(self.meta(key)?.map_or(usual, |value| value == "1"))
    }

    /// Whether the location service should be asked at all.
    pub fn wants_location(&self) -> bool {
        let chosen = self.meta("country").ok().flatten().is_some_and(|country| !country.is_empty());
        !chosen && self.is_on("use_location", true).unwrap_or(false)
    }

    /// Keeps the country that the location service found. It counts until the
    /// time zone changes, which means that they have travelled.
    pub fn located(&self, country: Option<&str>) -> Result<()> {
        let zone = self.viewer().iana_name().unwrap_or("").to_owned();
        let found = country.map(|country| format!("{country} {zone}")).unwrap_or_default();
        self.store.set_meta("located", &found).map_err(failure)
    }

    /// Remembers the first country, which decides whose days are shown until
    /// the person chooses.
    pub fn settle(&self) -> Result<()> {
        let country = self.region()?.country;
        if self.meta("home")?.is_none() && !country.is_empty() {
            self.store.set_meta("home", &country).map_err(failure)?;
        }
        Ok(())
    }

    pub fn region(&self) -> Result<wire::Region> {
        let zone = self.viewer().iana_name().unwrap_or("").to_owned();
        let chosen = self.meta("country")?.filter(|country| !country.is_empty());
        let located = match self.meta("located")? {
            Some(found) if self.is_on("use_location", true)? => {
                found.split_once(' ').filter(|(_, then)| *then == zone).map(|(country, _)| country.to_owned())
            }
            _ => None,
        };
        let (country, found_by) = match (chosen, located) {
            (Some(country), _) => (country, "choice"),
            (None, Some(country)) => (country, "location"),
            (None, None) => match place::of_zone(&zone) {
                Some(country) => (country, "zone"),
                None => (String::new(), ""),
            },
        };
        let moon = self.meta("moon")?.and_then(|moon| moon.parse().ok());
        Ok(wire::Region {
            name: place::name(&country).unwrap_or(&country).to_owned(),
            moon: moon.unwrap_or(i32::from(days::usual_moon(&country))),
            found_by: found_by.into(),
            country,
        })
    }

    fn choice(&self) -> Result<Choice> {
        let region = self.region()?;
        let faiths = match self.meta("religions")? {
            Some(names) => names.split(' ').filter_map(Faith::named).collect(),
            // Whoever travels takes their religion along.
            None => days::usual_faiths(self.meta("home")?.as_deref().unwrap_or(&region.country)),
        };
        let holidays = self.is_on("holidays", true)? && !region.country.is_empty();
        Ok(Choice { country: region.country, holidays, faiths, moon: region.moon.clamp(-2, 2) as i8 })
    }

    pub fn religions(&self) -> Result<Vec<wire::Religion>> {
        let shown = self.choice()?.faiths;
        let show = |faith: Faith| wire::Religion {
            id: faith.name().into(),
            name: faith.title().into(),
            color: faith.color().into(),
            shown: shown.contains(&faith),
        };
        Ok(Faith::ALL.into_iter().map(show).collect())
    }

    /// Checks everything before it keeps any of it.
    pub fn change_region(&self, changes: &wire::Settings) -> Result<bool> {
        let invalid = |text: &str| Err(Error::Invalid(text.into()));
        let mut new: Vec<(&str, String)> = Vec::new();
        for (key, on) in [("holidays", changes.holidays), ("use_location", changes.use_location)] {
            if let Some(on) = on {
                new.push((key, if on { "1" } else { "0" }.into()));
            }
        }
        if let Some(country) = &changes.country {
            if !country.is_empty() && place::name(country).is_none() {
                return invalid("a country is written like PK");
            }
            new.push(("country", country.clone()));
        }
        if let Some(names) = &changes.religions {
            if names.iter().any(|name| Faith::named(name).is_none()) {
                return invalid("ListReligions says which there are");
            }
            new.push(("religions", names.join(" ")));
        }
        if let Some(moon) = &changes.moon {
            if !moon.is_empty() && !moon.parse::<i32>().is_ok_and(|days| (-2..=2).contains(&days)) {
                return invalid("the moon is at most 2 days away");
            }
            new.push(("moon", moon.clone()));
        }
        for (key, value) in &new {
            self.store.set_meta(key, value).map_err(failure)?;
        }
        Ok(!new.is_empty())
    }

    pub fn day_calendars(&self) -> Result<Vec<wire::CalendarInfo>> {
        let choice = self.choice()?;
        let info = |id: String, name: String, color: &str| -> Result<wire::CalendarInfo> {
            Ok(wire::CalendarInfo {
                hidden: self.is_on(&format!("hidden:{id}"), false)?,
                id,
                name,
                color: color.into(),
                default: false,
                reminders: Vec::new(),
                day_reminders: Vec::new(),
                read_only: true,
                account: String::new(),
            })
        };
        let mut all = Vec::new();
        if choice.holidays {
            let country = place::name(&choice.country).unwrap_or(&choice.country);
            all.push(info(HOLIDAYS_ID.into(), format!("Holidays in {country}"), days::HOLIDAY_COLOR)?);
        }
        for faith in &choice.faiths {
            all.push(info(faith.id(), faith.title().into(), faith.color())?);
        }
        Ok(all)
    }

    pub fn hide_days(&self, id: &str, changes: &CalendarChanges) -> Result<(String, u64)> {
        let only = CalendarChanges { hidden: changes.hidden, ..CalendarChanges::default() };
        let Some(hidden) = changes.hidden.filter(|_| *changes == only && !id.contains(':')) else {
            return Err(changeable(id).expect_err("it is a calendar of days"));
        };
        self.store.set_meta(&format!("hidden:{id}"), if hidden { "1" } else { "0" }).map_err(failure)?;
        Ok((id.into(), self.store.revision().map_err(failure)?))
    }

    fn day_instance(&self, day: &Day) -> Option<wire::Instance> {
        let viewer = self.viewer();
        let at = |date: Date| viewer.to_ambiguous_timestamp(date.to_datetime(Time::midnight())).compatible();
        Some(wire::Instance {
            id: day.id(),
            occurrence: name_of(&When::Date(day.first)),
            calendar: day.calendar.clone(),
            revision: 0,
            title: day.name.clone(),
            place: String::new(),
            color: day.color().into(),
            start: moment::write(&When::Date(day.first)),
            end: moment::write(&When::Date(day.end())),
            starts_at: at(day.first).ok()?.as_second(),
            ends_at: at(day.end()).ok()?.as_second(),
            all_day: true,
            repeats: false,
            reminds: false,
            status: "confirmed".into(),
            busy: false,
            read_only: true,
            background: day.season,
        })
    }

    pub fn day_instances(&self, start: i64, end: i64, wanted: &[String]) -> Result<Vec<wire::Instance>> {
        let shown: Vec<String> = if wanted.is_empty() {
            self.day_calendars()?.into_iter().filter(|c| !c.hidden).map(|c| c.id).collect()
        } else {
            wanted.iter().filter(|id| is_day(id)).cloned().collect()
        };
        let day = |at: i64| Timestamp::from_second(at).map(|at| self.viewer().to_datetime(at).date());
        let (Ok(from), Ok(to)) = (day(start), day((end - 1).max(start))) else { return Ok(Vec::new()) };
        if shown.is_empty() {
            return Ok(Vec::new());
        }
        let found = days::between(&self.choice()?, from, to);
        Ok(found.iter().filter(|day| shown.contains(&day.calendar)).filter_map(|day| self.day_instance(day)).collect())
    }

    /// Each of them once, the next time it comes.
    pub fn search_days(&self, text: &str) -> Result<Vec<wire::Instance>> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let now = Timestamp::now().as_second();
        let mut found = self.day_instances(now, now + 400 * 86_400, &[])?;
        let mut seen = std::collections::HashSet::new();
        found.retain(|day| {
            let title = day.title.to_lowercase();
            words.iter().all(|word| title.contains(word)) && seen.insert(day.id.clone())
        });
        Ok(found)
    }

    pub fn day_event(&self, id: &str, occurrence: &str) -> Result<wire::Event> {
        let gone = || Error::NotFound("there is no such day".into());
        let choice = self.choice()?;
        let found = if occurrence.is_empty() {
            let today = self.viewer().to_datetime(Timestamp::now()).date();
            let year = today.checked_add(400.days()).map_err(|_| gone())?;
            days::between(&choice, today, year)
        } else {
            let day = moment::read_occurrence(occurrence).ok_or_else(gone)?.date();
            days::between(&choice, day, day)
        };
        let day = found.iter().find(|day| day.id() == id).ok_or_else(gone)?;
        let shown = self.day_instance(day).ok_or_else(gone)?;
        Ok(wire::Event {
            uid: format!("{}@days.zohara.os", shown.id),
            id: shown.id,
            occurrence: shown.occurrence,
            calendar: shown.calendar,
            revision: 0,
            title: shown.title,
            place: String::new(),
            notes: day.notes.clone(),
            link: String::new(),
            color: shown.color,
            tags: Vec::new(),
            start: shown.start,
            end: shown.end,
            all_day: true,
            repeat: String::new(),
            changed: false,
            reminders: Vec::new(),
            other_reminders: 0,
            status: shown.status,
            busy: false,
            private: false,
            read_only: true,
            background: day.season,
        })
    }
}
