//! Talk to the calendar of Zohara OS.
//!
//! ```no_run
//! # async fn example() -> Result<(), zohara_calendar_client::Error> {
//! use zohara_calendar_client::{Calendar1Proxy, Changes};
//!
//! let bus = zbus::Connection::session().await?;
//! let calendar = Calendar1Proxy::new(&bus).await?;
//! // Asks the person the first time, and remembers the answer.
//! calendar.request_access("add").await?;
//! let dentist = Changes {
//!     title: Some("Dentist".into()),
//!     start: Some("2027-01-05T16:00:00[Asia/Karachi]".into()),
//!     ..Changes::default()
//! };
//! let (id, revision) = calendar.create_event("", &dentist).await?;
//! # Ok(())
//! # }
//! ```

pub mod moment;

use zbus::proxy;
use zbus::zvariant::{DeserializeDict, SerializeDict, Type};
pub use zohara_calendar_core as core;

/// Why a call was refused. Each one is its own D-Bus error, named
/// `os.zohara.Calendar1.Error.` and the word here.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "os.zohara.Calendar1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The person has not allowed this app to do that.
    AccessDenied(String),
    /// Something else changed it first. Read it again and try once more.
    Conflict(String),
    NotFound(String),
    /// The call itself makes no sense.
    Invalid(String),
    /// The calendar could not do it.
    Failed(String),
}

impl Error {
    /// The words for the person, without the name of the error.
    pub fn message(&self) -> String {
        match self {
            Error::ZBus(error) => error.to_string(),
            Error::AccessDenied(text)
            | Error::Conflict(text)
            | Error::NotFound(text)
            | Error::Invalid(text)
            | Error::Failed(text) => text.clone(),
        }
    }
}

/// One time that an event happens.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Instance {
    pub id: String,
    /// Names this occurrence in calls about the event.
    pub occurrence: String,
    pub calendar: String,
    pub revision: u64,
    pub title: String,
    pub place: String,
    pub color: String,
    /// See [`moment`] for how times are written.
    pub start: String,
    /// Of a whole day this is the day after the last one.
    pub end: String,
    /// The same in seconds since 1970.
    pub starts_at: i64,
    pub ends_at: i64,
    pub all_day: bool,
    pub repeats: bool,
    pub reminds: bool,
    /// `confirmed`, `tentative` or `cancelled`.
    pub status: String,
    pub busy: bool,
    /// A holiday, a religious day or something from a connected account.
    /// Nobody can change it here.
    pub read_only: bool,
    /// A long time, such as Ramadan, to draw behind the events in it.
    pub background: bool,
}

/// Everything about an event, as it is on one of its days.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Event {
    pub id: String,
    pub occurrence: String,
    pub calendar: String,
    pub revision: u64,
    pub uid: String,
    pub title: String,
    pub place: String,
    pub notes: String,
    pub link: String,
    pub color: String,
    pub tags: Vec<String>,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    /// The repeat rule as the iCalendar standard writes it, such as
    /// `FREQ=WEEKLY;BYDAY=MO`. Empty when it does not repeat.
    pub repeat: String,
    /// Whether this occurrence was changed on its own.
    pub changed: bool,
    /// Minutes before the start; negative is after it.
    pub reminders: Vec<i32>,
    /// Reminders of other kinds. They are kept, and cannot be changed here.
    pub other_reminders: u32,
    pub status: String,
    pub busy: bool,
    pub private: bool,
    pub read_only: bool,
    pub background: bool,
}

/// A new event, or what to change about one. What is left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict", deny_unknown_fields)]
pub struct Changes {
    pub title: Option<String>,
    pub place: Option<String>,
    pub notes: Option<String>,
    pub link: Option<String>,
    pub color: Option<String>,
    pub tags: Option<Vec<String>>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub repeat: Option<String>,
    pub reminders: Option<Vec<i32>>,
    pub status: Option<String>,
    pub busy: Option<bool>,
    pub private: Option<bool>,
    /// Moves the event to another calendar.
    pub calendar: Option<String>,
}

#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    pub hidden: bool,
    /// New events go here when nobody says otherwise.
    pub default: bool,
    /// Minutes before the start, given to new events with a time.
    pub reminders: Vec<i32>,
    /// Minutes before midnight, given to new events of a whole day.
    pub day_reminders: Vec<i32>,
    /// Holidays, religious days and calendars of connected accounts. They can
    /// be hidden, but their events cannot be changed here.
    pub read_only: bool,
    /// The connected account it is copied from, such as `sara@gmail.com`.
    /// Empty for the person's own calendars and for holidays.
    pub account: String,
}

/// A calendar of a connected account, as the account has it.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict", deny_unknown_fields)]
pub struct RemoteCalendar {
    /// What the account calls it.
    pub remote: String,
    pub name: String,
    pub color: String,
    /// Whether to hide it when it is new here.
    pub hidden: bool,
}

/// An account that events are copied from.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Account {
    pub id: String,
    /// `google` or `microsoft`.
    pub provider: String,
    /// The address, such as `sara@gmail.com`.
    pub name: String,
    /// `new`, `ok`, `offline`, `busy`, `sign-in` when it has to be connected again,
    /// `keyring` when the system's keyring is locked, or `failed`.
    pub state: String,
    /// What went wrong, in words for the person.
    pub problem: String,
    /// When its events were last fetched, in seconds since 1970, or 0.
    pub fetched: i64,
}

#[derive(Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict", deny_unknown_fields)]
pub struct CalendarChanges {
    pub name: Option<String>,
    pub color: Option<String>,
    pub hidden: Option<bool>,
    pub default: Option<bool>,
    pub reminders: Option<Vec<i32>>,
    pub day_reminders: Option<Vec<i32>>,
}

/// What a file holds, or what came of importing it.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct FileReport {
    pub name: String,
    pub added: u32,
    pub updated: u32,
    pub unchanged: u32,
    /// Titles of the first few events.
    pub titles: Vec<String>,
    /// What could not be used as it was, in words for the person.
    pub notes: Vec<String>,
    pub revision: u64,
}

/// A change that was made, or an event that was deleted.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Past {
    pub revision: u64,
    /// Seconds since 1970.
    pub at: i64,
    pub app: String,
    pub what: String,
    /// The title and start of a deleted event; empty for other changes.
    pub title: String,
    pub start: String,
}

#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct AppAccess {
    pub app: String,
    pub name: String,
    pub allowed: Vec<String>,
    pub denied: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict", deny_unknown_fields)]
pub struct Settings {
    /// Reminders say "Event at 16:00" and nothing more.
    pub hide_details: Option<bool>,
    pub sound: Option<bool>,
    /// Show the public holidays of the country.
    pub holidays: Option<bool>,
    /// Such as `PK`. Empty finds it out.
    pub country: Option<String>,
    /// Whether the location service may be asked for the country.
    pub use_location: Option<bool>,
    /// Whose days to show; see [`Religion::id`].
    pub religions: Option<Vec<String>>,
    /// Days that a Hijri month begins after the calculated one, from `-2` to
    /// `2`. Empty is what is usual in the country.
    pub moon: Option<String>,
}

/// Where the person is, as far as the holidays go.
#[derive(Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Region {
    /// Such as `PK`. Empty when it is not known.
    pub country: String,
    pub name: String,
    /// `choice`, `location`, `zone` or nothing.
    pub found_by: String,
    /// Days that a Hijri month begins after the calculated one here.
    pub moon: i32,
}

#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct Religion {
    pub id: String,
    /// The name of its calendar.
    pub name: String,
    pub color: String,
    pub shown: bool,
}

/// The calendar, for every app.
#[proxy(
    interface = "os.zohara.Calendar1",
    default_service = "os.zohara.Calendar1",
    default_path = "/os/zohara/Calendar1",
    gen_blocking = false
)]
pub trait Calendar1 {
    fn show(&self, date: &str) -> Result<(), Error>;
    fn compose(&self, event: &Changes) -> Result<(), Error>;
    /// Opens the app at an event.
    fn open_event(&self, id: &str, occurrence: &str) -> Result<(), Error>;

    /// `add`, `busy`, `read` or `full`. Waits for the person to answer.
    fn request_access(&self, level: &str) -> Result<(), Error>;
    fn access(&self) -> Result<Vec<String>, Error>;

    fn list_calendars(&self) -> Result<Vec<CalendarInfo>, Error>;
    /// Seconds since 1970. No calendars means all that are not hidden. The
    /// second value is false when there was too much to show.
    fn get_instances(&self, start: i64, end: i64, calendars: &[&str]) -> Result<(Vec<Instance>, bool), Error>;
    fn get_event(&self, id: &str, occurrence: &str) -> Result<Event, Error>;
    /// What is going on now and what comes next, in order. What lies in the
    /// background is there only until it has begun.
    fn get_next(&self, limit: u32) -> Result<Vec<Instance>, Error>;
    /// The days from `first` to `last` that have something on them, how much,
    /// and up to four of its colours: enough for the dots of a small month.
    fn get_days(&self, first: &str, last: &str) -> Result<Vec<(String, u32, Vec<String>)>, Error>;
    fn search(&self, text: &str, limit: u32) -> Result<Vec<Instance>, Error>;
    fn free_busy(&self, start: i64, end: i64) -> Result<Vec<(i64, i64)>, Error>;

    fn create_event(&self, calendar: &str, event: &Changes) -> Result<(String, u64), Error>;
    /// `scope` is `this`, `following` or `all`. `following` can answer with a
    /// new id, because the later part becomes an event of its own.
    fn update_event(
        &self,
        id: &str,
        occurrence: &str,
        scope: &str,
        revision: u64,
        changes: &Changes,
    ) -> Result<(String, u64), Error>;
    fn delete_event(&self, id: &str, occurrence: &str, scope: &str, revision: u64) -> Result<u64, Error>;

    fn create_calendar(&self, calendar: &CalendarChanges) -> Result<(String, u64), Error>;
    fn update_calendar(&self, id: &str, changes: &CalendarChanges) -> Result<u64, Error>;
    fn delete_calendar(&self, id: &str) -> Result<u64, Error>;

    fn preview_ics(&self, file: &[u8]) -> Result<FileReport, Error>;
    fn import_ics(&self, calendar: &str, file: &[u8]) -> Result<FileReport, Error>;
    fn export_ics(&self, calendar: &str) -> Result<Vec<u8>, Error>;

    /// Takes back the change with this revision. Undoing an undo is redo.
    fn undo(&self, revision: u64) -> Result<u64, Error>;
    fn list_changes(&self, limit: u32) -> Result<Vec<Past>, Error>;
    /// Events of the last 30 days that `undo` can bring back.
    fn list_deleted(&self) -> Result<Vec<Past>, Error>;

    fn snooze_reminder(&self, id: &str, occurrence: &str, minutes: u32) -> Result<(), Error>;
    fn dismiss_reminder(&self, id: &str, occurrence: &str) -> Result<(), Error>;

    /// Of the service, such as `0.3.0`.
    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn changed(&self, calendars: Vec<String>, revision: u64);
    #[zbus(signal)]
    fn reminder_fired(&self, id: String, occurrence: String);
    #[zbus(signal)]
    fn reminder_dismissed(&self, id: String, occurrence: String);
}

/// Only for the calendar's own programs and the system settings.
#[proxy(
    interface = "os.zohara.Calendar1.Manager",
    default_service = "os.zohara.Calendar1",
    default_path = "/os/zohara/Calendar1",
    gen_blocking = false
)]
pub trait Manager {
    fn list_apps(&self) -> Result<Vec<AppAccess>, Error>;
    /// Allows exactly these levels and refuses the rest.
    fn set_access(&self, app: &str, levels: &[&str]) -> Result<(), Error>;
    /// The app will have to ask again.
    fn forget_app(&self, app: &str) -> Result<(), Error>;
    fn settings(&self) -> Result<Settings, Error>;
    fn change_settings(&self, changes: &Settings) -> Result<(), Error>;
    fn region(&self) -> Result<Region, Error>;
    /// Codes and names, by name.
    fn list_countries(&self) -> Result<Vec<(String, String)>, Error>;
    fn list_religions(&self) -> Result<Vec<Religion>, Error>;

    /// Says which calendars an account has now. New ones are added, and those
    /// that are gone are removed with their events.
    fn put_account(&self, account: &str, name: &str, calendars: &[RemoteCalendar]) -> Result<(), Error>;
    /// Those of its calendars that the person does not have shown.
    fn hidden_of_account(&self, account: &str) -> Result<Vec<String>, Error>;
    /// Makes the copy of one calendar the same as this `.ics` file. Says how
    /// many events were different.
    fn put_account_events(&self, account: &str, remote: &str, file: &[u8]) -> Result<u32, Error>;
    /// Removes the copies of an account. The account itself is not touched.
    fn remove_account(&self, account: &str) -> Result<(), Error>;
}

/// Fetches events from accounts on the internet. A program of its own, so
/// that the one that keeps the events never needs the network. Only for the
/// calendar's own programs.
#[proxy(
    interface = "os.zohara.CalendarSync1",
    default_service = "os.zohara.CalendarSync1",
    default_path = "/os/zohara/CalendarSync1",
    gen_blocking = false
)]
pub trait Sync1 {
    /// Which of `google` and `microsoft` this build can connect to.
    fn list_providers(&self) -> Result<Vec<String>, Error>;
    fn list_accounts(&self) -> Result<Vec<Account>, Error>;
    /// Begins signing in, and answers with the page to open in the browser.
    /// `SignInEnded` says how it went. An account that is connected already
    /// is signed in again.
    fn connect(&self, provider: &str) -> Result<String, Error>;
    /// Stops waiting for the browser.
    fn cancel(&self) -> Result<(), Error>;
    /// Forgets the sign-in and removes the copied events from this computer.
    fn disconnect(&self, account: &str) -> Result<(), Error>;
    /// Fetches now instead of waiting for the next time. Answers how many
    /// seconds to wait when it was asked too often, and what to tell the
    /// person. The words are empty when all went well.
    fn refresh(&self) -> Result<(u32, String), Error>;

    /// The account's id, or what went wrong. Both are empty when the person
    /// stopped it.
    #[zbus(signal)]
    fn sign_in_ended(&self, account: String, problem: String);
    #[zbus(signal)]
    fn accounts_changed(&self);
}
