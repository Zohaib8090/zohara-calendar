//! How this person likes the window: `~/.config/zohara/calendar.json`.

use std::path::PathBuf;

use gtk::glib;
use jiff::civil::Weekday;
use serde::{Deserialize, Serialize};

use crate::words::DAYS;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Day,
    Week,
    #[default]
    Month,
    Agenda,
}

impl View {
    pub const ALL: [View; 4] = [View::Day, View::Week, View::Month, View::Agenda];

    pub fn name(self) -> &'static str {
        ["day", "week", "month", "agenda"][self as usize]
    }

    pub fn title(self) -> &'static str {
        ["Day", "Week", "Month", "Agenda"][self as usize]
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Prefs {
    pub view: View,
    /// 0 is Monday.
    pub first_day: u8,
    pub week_numbers: bool,
    pub twelve_hours: bool,
    pub hijri: bool,
    /// Days to add to the calculated Hijri date.
    pub hijri_adjust: i8,
    pub sidebar: bool,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            view: View::Month,
            first_day: first_day_here(),
            week_numbers: false,
            twelve_hours: false,
            hijri: false,
            hijri_adjust: 0,
            sidebar: true,
            width: 1120,
            height: 740,
            maximized: false,
        }
    }
}

/// The usual first day of the week in the country of the system's language.
fn first_day_here() -> u8 {
    let locale =
        ["LC_ALL", "LC_TIME", "LANG"].iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    let country =
        locale.as_deref().and_then(|l| l.split(['.', '@']).next()?.split_once('_')).map(|(_, c)| c.to_owned());
    match country.as_deref() {
        Some(
            "US" | "CA" | "MX" | "BR" | "IN" | "PK" | "BD" | "JP" | "KR" | "TW" | "IL" | "ZA" | "PH" | "ID" | "SA",
        ) => 6,
        Some("AE" | "EG" | "IR" | "AF" | "IQ" | "JO" | "KW" | "QA" | "OM" | "BH" | "DZ" | "LY" | "SD" | "SY") => 5,
        _ => 0,
    }
}

impl Prefs {
    fn path() -> PathBuf {
        glib::user_config_dir().join("zohara").join("calendar.json")
    }

    pub fn load() -> Self {
        let text = std::fs::read_to_string(Self::path()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::path();
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        let folder = path.parent().map(std::fs::create_dir_all).transpose();
        // Written beside and moved over, so it is never half a file.
        let beside = path.with_extension("json.new");
        let saved = folder.and_then(|_| std::fs::write(&beside, text)).and_then(|()| std::fs::rename(&beside, &path));
        if let Err(error) = saved {
            eprintln!("the calendar's preferences could not be saved: {error}");
        }
    }

    pub fn first(&self) -> Weekday {
        DAYS[usize::from(self.first_day.min(6))]
    }
}
