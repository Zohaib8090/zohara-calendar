//! `zohara-calendar`: the calendar from a terminal or a script.

mod words;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use futures_util::StreamExt;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use zohara_calendar_client::{
    Calendar1Proxy, CalendarChanges, CalendarInfo, Changes, Error, Instance, ManagerProxy, Settings, Sync1Proxy, moment,
};
use zohara_calendar_core::When;

#[derive(Parser)]
#[command(name = "zohara-calendar", version, about = "Your calendar, from the terminal")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add an event: add "Dentist" --at "2027-01-05 16:00"
    Add(Add),
    /// Show what is coming
    #[command(visible_alias = "agenda")]
    List {
        /// First day, such as 2027-01-05, today or tomorrow
        #[arg(long, default_value = "today")]
        from: String,
        /// How many days
        #[arg(long, default_value_t = 7)]
        days: u16,
        /// Only this calendar
        #[arg(long)]
        calendar: Option<String>,
    },
    /// Find events by title, place or notes
    Search { text: Vec<String> },
    /// Show everything about an event
    Show { id: String },
    /// Delete an event. It can be brought back for 30 days
    Delete {
        id: String,
        /// Of a repeating event: this, following or all
        #[arg(long)]
        scope: Option<String>,
    },
    /// Take back the last change, or the one with this number
    Undo { change: Option<u64> },
    /// Show the last changes and their numbers
    History,
    /// Show deleted events that can still be brought back
    Deleted,
    /// List, add or remove calendars
    Calendars {
        #[command(subcommand)]
        action: Option<Calendars>,
    },
    /// Add the events of an .ics file
    Import {
        file: PathBuf,
        #[arg(long)]
        calendar: Option<String>,
        /// Do it without showing what is in the file first
        #[arg(long)]
        yes: bool,
    },
    /// Write a calendar as an .ics file, to the screen or to a file
    Export {
        calendar: Option<String>,
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// See and change which apps may use the calendar
    Access {
        #[command(subcommand)]
        action: Option<Access>,
    },
    /// Connect Google and Outlook accounts, and see their events
    Accounts {
        #[command(subcommand)]
        action: Option<Accounts>,
    },
    /// See and change whose holidays are shown
    Holidays {
        /// Show the public holidays of the country
        #[arg(long)]
        show: Option<bool>,
        /// A country such as PK, or auto to find it out
        #[arg(long)]
        country: Option<String>,
        /// Whether the location service may be asked for the country
        #[arg(long)]
        location: Option<bool>,
        /// Any of islam, christian, hindu, jewish, buddhist and sikh, with commas, or none
        #[arg(long)]
        religions: Option<String>,
        /// Days that a Hijri month begins after the calculated one: -2 to 2, or auto
        #[arg(long, allow_hyphen_values = true)]
        moon: Option<String>,
    },
    /// Change how reminders look and sound
    Reminders {
        /// Show "Event at 16:00" without the title
        #[arg(long)]
        hide_details: Option<bool>,
        #[arg(long)]
        sound: Option<bool>,
    },
}

#[derive(Args)]
struct Add {
    title: String,
    /// When it starts: "2027-01-05 16:00", "tomorrow 9:00", or a day alone
    #[arg(long)]
    at: String,
    /// When it ends. For whole days this is the last day
    #[arg(long, conflicts_with = "length")]
    until: Option<String>,
    /// How long it takes, such as 45m or 2h
    #[arg(long = "for")]
    length: Option<String>,
    /// daily, weekly, monthly, yearly, or a rule such as FREQ=WEEKLY;BYDAY=MO
    #[arg(long)]
    repeat: Option<String>,
    /// How long before the start, such as 15m, 1h or 1d. Can be given again
    #[arg(long)]
    remind: Vec<String>,
    #[arg(long)]
    place: Option<String>,
    #[arg(long)]
    notes: Option<String>,
    #[arg(long)]
    calendar: Option<String>,
}

#[derive(Subcommand)]
enum Calendars {
    Add {
        name: String,
        #[arg(long)]
        color: Option<String>,
    },
    Rename {
        calendar: String,
        name: String,
    },
    /// New events go here
    Default {
        calendar: String,
    },
    Delete {
        calendar: String,
    },
}

#[derive(Subcommand)]
enum Access {
    /// Allow an app exactly these: add, busy, read, full
    Allow { app: String, levels: Vec<String> },
    /// Refuse an app everything
    Deny { app: String },
    /// Have the app ask again
    Forget { app: String },
}

type Failure = Box<dyn std::error::Error>;

#[derive(Subcommand)]
enum Accounts {
    /// Sign in with your browser
    Connect {
        /// google or outlook
        service: String,
    },
    /// Forget the sign-in and remove the copied events
    Disconnect {
        /// The address, such as sara@gmail.com
        account: String,
    },
    /// Fetch the events now
    Refresh,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("zohara-calendar: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli.command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let text = error.downcast_ref::<Error>().map_or_else(|| error.to_string(), Error::message);
            eprintln!("zohara-calendar: {text}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), Failure> {
    let bus = zbus::Connection::session().await?;
    let calendar = Calendar1Proxy::new(&bus).await?;
    let manager = ManagerProxy::new(&bus).await?;
    let zone = TimeZone::system();
    let today = zone.to_datetime(Timestamp::now()).date();
    let mut out = std::io::stdout().lock();
    match command {
        Command::Add(add) => {
            let to = match &add.calendar {
                Some(name) => find(&calendar, name).await?.id,
                None => String::new(),
            };
            let (id, _) = calendar.create_event(&to, &new_event(&add, today, &zone)?).await?;
            let event = calendar.get_event(&id, "").await?;
            writeln!(out, "Added {}, {}", event.title, words::span(&event.start, &event.end))?;
        }
        Command::List { from, days, calendar: only } => {
            let first = words::day(&from, today).ok_or("that is not a day")?;
            let last = first.checked_add(i32::from(days.max(1)).days())?;
            let at =
                |day: Date| zone.to_ambiguous_timestamp(day.to_datetime(jiff::civil::Time::midnight())).compatible();
            let only = match only {
                Some(name) => vec![find(&calendar, &name).await?.id],
                None => Vec::new(),
            };
            let only: Vec<&str> = only.iter().map(String::as_str).collect();
            let (found, _) = calendar.get_instances(at(first)?.as_second(), at(last)?.as_second(), &only).await?;
            if found.is_empty() {
                writeln!(out, "Nothing planned.")?;
            }
            let mut heading = None;
            for event in &found {
                let day = zone.to_datetime(Timestamp::from_second(event.starts_at)?).date();
                let day = if event.all_day { words::date_of(&event.start).unwrap_or(day) } else { day }.max(first);
                if heading.replace(day) != Some(day) {
                    writeln!(out, "{}", day.strftime("%a %-d %b %Y"))?;
                }
                writeln!(out, "  {}", line(event, &zone))?;
            }
        }
        Command::Search { text } => {
            let found = calendar.search(&text.join(" "), 50).await?;
            if found.is_empty() {
                writeln!(out, "Nothing found.")?;
            }
            for event in &found {
                writeln!(out, "{}  {}", words::day_of(&event.start), line(event, &zone))?;
            }
        }
        Command::Show { id } => {
            let (id, occurrence) = split(&id);
            let event = calendar.get_event(id, occurrence).await?;
            let info = calendar.list_calendars().await?.into_iter().find(|c| c.id == event.calendar);
            writeln!(out, "{}", event.title)?;
            writeln!(out, "  When:     {}", words::span(&event.start, &event.end))?;
            let reminders: Vec<String> = event.reminders.iter().map(|m| words::minutes(*m)).collect();
            for (name, value) in [
                ("Repeats: ", event.repeat.as_str()),
                ("Place:   ", &event.place),
                ("Link:    ", &event.link),
                ("Reminder:", &reminders.join(", ")),
                ("Calendar:", info.as_ref().map_or("", |c| c.name.as_str())),
                ("Notes:   ", &event.notes),
            ] {
                if !value.is_empty() {
                    writeln!(out, "  {name} {}", value.replace('\n', "\n            "))?;
                }
            }
        }
        Command::Delete { id, scope } => {
            let (id, occurrence) = split(&id);
            let event = calendar.get_event(id, occurrence).await?;
            let scope = match (scope, event.repeat.is_empty()) {
                (Some(scope), _) => scope,
                (None, true) => "all".into(),
                (None, false) => return Err("this event repeats; say --scope this, following or all".into()),
            };
            let change = calendar.delete_event(id, occurrence, &scope, event.revision).await?;
            writeln!(out, "Deleted {}. To bring it back: zohara-calendar undo {change}", event.title)?;
        }
        Command::Undo { change } => {
            let change = match change {
                Some(change) => change,
                None => calendar.list_changes(1).await?.first().ok_or("there is nothing to undo")?.revision,
            };
            calendar.undo(change).await?;
            let what = calendar.list_changes(1).await?;
            writeln!(out, "{}", what.first().map_or("Done.", |past| past.what.as_str()))?;
        }
        Command::History => {
            for past in calendar.list_changes(30).await? {
                let at = zone.to_datetime(Timestamp::from_second(past.at)?);
                writeln!(out, "{:>6}  {}  {} ({})", past.revision, at.strftime("%Y-%m-%d %H:%M"), past.what, past.app)?;
            }
        }
        Command::Deleted => {
            let gone = calendar.list_deleted().await?;
            if gone.is_empty() {
                writeln!(out, "Nothing was deleted in the last 30 days.")?;
            }
            for past in gone {
                let day = words::day_of(&past.start);
                writeln!(out, "{}, {day}. To bring it back: zohara-calendar undo {}", past.title, past.revision)?;
            }
        }
        Command::Calendars { action } => calendars(&calendar, action, &mut out).await?,
        Command::Import { file, calendar: to, yes } => {
            let bytes = std::fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
            let to = match to {
                Some(name) => find(&calendar, &name).await?,
                None => calendar.list_calendars().await?.into_iter().find(|c| c.default).ok_or("no calendar")?,
            };
            let report =
                if yes { calendar.import_ics(&to.id, &bytes).await? } else { calendar.preview_ics(&bytes).await? };
            for note in &report.notes {
                writeln!(out, "Note: {note}")?;
            }
            let counts =
                format!("{} new, {} changed, {} already there", report.added, report.updated, report.unchanged);
            if yes {
                writeln!(out, "Imported into {}: {counts}", to.name)?;
            } else {
                for title in report.titles.iter().take(10) {
                    writeln!(out, "  {title}")?;
                }
                writeln!(out, "{counts}. Nothing was added yet; run it again with --yes")?;
            }
        }
        Command::Export { calendar: from, output } => {
            let from = match from {
                Some(name) => find(&calendar, &name).await?.id,
                None => String::new(),
            };
            let text = calendar.export_ics(&from).await?;
            match output {
                Some(path) => std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?,
                None => out.write_all(&text)?,
            }
        }
        Command::Access { action } => match action {
            None => {
                let apps = manager.list_apps().await?;
                if apps.is_empty() {
                    writeln!(out, "No app has asked yet.")?;
                }
                for app in apps {
                    let allowed = if app.allowed.is_empty() { "nothing".into() } else { app.allowed.join(", ") };
                    writeln!(out, "{}: {allowed}  ({})", app.name, app.app)?;
                }
            }
            Some(Access::Allow { app, levels }) => {
                let levels: Vec<&str> = levels.iter().map(String::as_str).collect();
                manager.set_access(&app, &levels).await?;
            }
            Some(Access::Deny { app }) => manager.set_access(&app, &[]).await?,
            Some(Access::Forget { app }) => manager.forget_app(&app).await?,
        },
        Command::Accounts { action } => accounts(&Sync1Proxy::new(&bus).await?, action, &zone, &mut out).await?,
        Command::Holidays { show, country, location, religions, moon } => {
            let auto = |text: String| if text.eq_ignore_ascii_case("auto") { String::new() } else { text };
            let names = |text: String| {
                let names = text.split(',').map(|name| name.trim().to_lowercase());
                names.filter(|name| !name.is_empty() && name != "none").collect()
            };
            let changes = Settings {
                holidays: show,
                country: country.map(|code| auto(code).to_uppercase()),
                use_location: location,
                religions: religions.map(names),
                moon: moon.map(auto),
                ..Settings::default()
            };
            if changes != Settings::default() {
                manager.change_settings(&changes).await?;
            }
            holidays(&manager, &mut out).await?;
        }
        Command::Reminders { hide_details, sound } => {
            manager.change_settings(&Settings { hide_details, sound, ..Settings::default() }).await?;
            let now = manager.settings().await?;
            let word = |on: Option<bool>| if on == Some(true) { "yes" } else { "no" };
            writeln!(out, "Hide details: {}\nSound: {}", word(now.hide_details), word(now.sound))?;
        }
    }
    Ok(())
}

async fn holidays(manager: &ManagerProxy<'_>, out: &mut impl Write) -> Result<(), Failure> {
    let (region, now) = (manager.region().await?, manager.settings().await?);
    let from = match region.found_by.as_str() {
        "choice" => "chosen by you",
        "location" => "from the location service",
        "zone" => "from the time zone",
        _ => "not known",
    };
    let word = |on: Option<bool>| if on == Some(true) { "yes" } else { "no" };
    writeln!(out, "Public holidays: {}", word(now.holidays))?;
    writeln!(out, "Country: {} ({from})", if region.name.is_empty() { "none" } else { &region.name })?;
    writeln!(out, "Ask the location service: {}", word(now.use_location))?;
    writeln!(out, "Hijri months begin {} days after the calculated day", region.moon)?;
    for religion in manager.list_religions().await? {
        let shown = if religion.shown { "shown" } else { "not shown" };
        writeln!(out, "{}: {shown}, {}  ({})", religion.name, religion.color, religion.id)?;
    }
    Ok(())
}

async fn accounts(
    sync: &Sync1Proxy<'_>,
    action: Option<Accounts>,
    zone: &TimeZone,
    out: &mut impl Write,
) -> Result<(), Failure> {
    match action {
        None => {
            let accounts = sync.list_accounts().await?;
            if accounts.is_empty() {
                writeln!(out, "No account is connected")?;
            }
            for account in accounts {
                let state = match account.state.as_str() {
                    "ok" => {
                        let at = zone.to_datetime(Timestamp::from_second(account.fetched)?);
                        format!("fetched {}", at.strftime("%Y-%m-%d %H:%M"))
                    }
                    "new" => "not fetched yet".into(),
                    _ => account.problem,
                };
                writeln!(out, "{} ({}): {state}", account.name, account.provider)?;
            }
        }
        Some(Accounts::Connect { service }) => {
            let service =
                if service.eq_ignore_ascii_case("outlook") { "microsoft".into() } else { service.to_lowercase() };
            let mut ended = sync.receive_sign_in_ended().await?;
            writeln!(out, "Open this page in your browser and sign in:\n\n{}\n", sync.connect(&service).await?)?;
            let ended = ended.next().await.ok_or("the sign-in was given up")?;
            let ended = ended.args()?;
            if ended.account.is_empty() {
                return Err(if ended.problem.is_empty() { "cancelled".into() } else { ended.problem.clone().into() });
            }
            writeln!(out, "Connected. The events are being fetched")?;
        }
        Some(Accounts::Disconnect { account: name }) => {
            let all = sync.list_accounts().await?;
            let account =
                all.into_iter().find(|account| account.name.eq_ignore_ascii_case(&name) || account.id == name);
            sync.disconnect(&account.ok_or("there is no such account")?.id).await?;
            writeln!(out, "Disconnected")?;
        }
        Some(Accounts::Refresh) => {
            let (_, problem) = sync.refresh().await?;
            if !problem.is_empty() {
                return Err(problem.into());
            }
        }
    }
    Ok(())
}

async fn calendars(
    calendar: &Calendar1Proxy<'_>,
    action: Option<Calendars>,
    out: &mut impl Write,
) -> Result<(), Failure> {
    let change = CalendarChanges::default;
    match action {
        None => {
            for info in calendar.list_calendars().await? {
                let marks = [
                    (info.default, " (default)"),
                    (info.hidden, " (hidden)"),
                    (info.read_only, " (cannot be changed)"),
                ];
                let marks: String = marks.into_iter().filter(|(on, _)| *on).map(|(_, text)| text).collect();
                let of = if info.account.is_empty() { String::new() } else { format!(", {}", info.account) };
                writeln!(out, "{}{of}{marks}", info.name)?;
            }
        }
        Some(Calendars::Add { name, color }) => {
            calendar.create_calendar(&CalendarChanges { name: Some(name), color, ..change() }).await?;
        }
        Some(Calendars::Rename { calendar: old, name }) => {
            let id = find(calendar, &old).await?.id;
            calendar.update_calendar(&id, &CalendarChanges { name: Some(name), ..change() }).await?;
        }
        Some(Calendars::Default { calendar: name }) => {
            let id = find(calendar, &name).await?.id;
            calendar.update_calendar(&id, &CalendarChanges { default: Some(true), ..change() }).await?;
        }
        Some(Calendars::Delete { calendar: name }) => {
            let id = find(calendar, &name).await?.id;
            let undo = calendar.delete_calendar(&id).await?;
            writeln!(out, "Deleted {name} and its events. To bring them back: zohara-calendar undo {undo}")?;
        }
    }
    Ok(())
}

/// A calendar by its name, whatever the case, or by its id.
async fn find(calendar: &Calendar1Proxy<'_>, name: &str) -> Result<CalendarInfo, Failure> {
    let all = calendar.list_calendars().await?;
    let mut hits = all.into_iter().filter(|c| c.id == name || c.name.to_lowercase() == name.to_lowercase());
    match (hits.next(), hits.next()) {
        (Some(one), None) => Ok(one),
        (Some(_), Some(_)) => Err(format!("there is more than one calendar called {name}").into()),
        _ => Err(format!("there is no calendar called {name}").into()),
    }
}

fn new_event(add: &Add, today: Date, zone: &TimeZone) -> Result<Changes, Failure> {
    let start = words::when(&add.at, today, zone).ok_or("--at is a day, or a day and a time: 2027-01-05 16:00")?;
    let mut end = None;
    if let Some(until) = &add.until {
        let until = words::when(until, start.date(), zone).ok_or("--until is a day, or a day and a time")?;
        end = Some(match (&start, until) {
            // The last day counts, so it ends when the next one begins.
            (When::Date(_), When::Date(last)) => When::Date(last.tomorrow()?),
            (_, until) => until,
        });
    } else if let Some(length) = &add.length {
        let minutes = words::length(length).ok_or("--for is a length, such as 45m or 2h")?;
        end = Some(start.at_wall(start.wall().checked_add(minutes.minutes())?));
    }
    let repeat = add.repeat.as_ref().map(|rule| match rule.to_lowercase().as_str() {
        word @ ("daily" | "weekly" | "monthly" | "yearly") => format!("FREQ={}", word.to_uppercase()),
        _ => rule.clone(),
    });
    let reminders: Option<Vec<i32>> = add.remind.iter().map(|text| words::length(text)).collect();
    let reminders = reminders.ok_or("--remind is a length, such as 15m, 1h or 1d")?;
    Ok(Changes {
        title: Some(add.title.clone()),
        start: Some(moment::write(&start)),
        end: end.as_ref().map(moment::write),
        repeat,
        reminders: (!reminders.is_empty()).then_some(reminders),
        place: add.place.clone(),
        notes: add.notes.clone(),
        ..Changes::default()
    })
}

/// An event and one of its days are written together as `id/day`.
fn split(id: &str) -> (&str, &str) {
    id.split_once('/').unwrap_or((id, ""))
}

fn line(event: &Instance, zone: &TimeZone) -> String {
    let time = |at: i64| {
        let at = Timestamp::from_second(at).unwrap_or(Timestamp::MIN);
        zone.to_datetime(at).strftime("%H:%M").to_string()
    };
    let when =
        if event.all_day { "all day    ".into() } else { format!("{}-{}", time(event.starts_at), time(event.ends_at)) };
    let place = if event.place.is_empty() { String::new() } else { format!(", {}", event.place) };
    let title = if event.status == "cancelled" { format!("{} (cancelled)", event.title) } else { event.title.clone() };
    format!("{when}  {title}{place}  [{}/{}]", event.id, event.occurrence)
}
