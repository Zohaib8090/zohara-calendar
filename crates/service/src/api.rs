//! The D-Bus face of the calendar, and the loop that reminds.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::StreamExt;
use jiff::{SignedDuration, Timestamp};
use tokio::sync::Notify;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;
use zbus::{Connection, fdo, interface};
use zohara_calendar_client::{
    AppAccess, CalendarChanges, CalendarInfo, Changes, Error, Event, FileReport, Instance, Past, Region, Religion,
    RemoteCalendar, Settings,
};
use zohara_calendar_store::Access;

use crate::access::{self, ADD, BUSY, CHANGE, Caller, READ};
use crate::notify::{NotificationsProxy, Popup, show};
use crate::state::{State, failure};
use crate::{backup, reminders};

pub const NAME: &str = "os.zohara.Calendar1";
pub const PATH: &str = "/os/zohara/Calendar1";
const APP: &str = "os.zohara.Calendar";
const APP_PATH: &str = "/os/zohara/Calendar";
/// How long a question about access waits for the person.
const PATIENCE: Duration = Duration::from_secs(120);

type Result<T> = std::result::Result<T, Error>;

/// What the parts of the service share.
pub struct Shared {
    state: Mutex<State>,
    folder: PathBuf,
    /// Something changed, so the next reminder may be another one.
    changed: Notify,
    /// What decides about the country has changed.
    moved: Notify,
    callers: Mutex<HashMap<String, Caller>>,
    /// One question at a time, whoever asks.
    asking: tokio::sync::Mutex<()>,
}

impl Shared {
    pub fn new(state: State, folder: PathBuf) -> Arc<Self> {
        Arc::new(Shared {
            state: Mutex::new(state),
            folder,
            changed: Notify::new(),
            moved: Notify::new(),
            callers: Mutex::new(HashMap::new()),
            asking: tokio::sync::Mutex::new(()),
        })
    }

    /// Nothing waits while this is held, so it is never held for long.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn setting(&self, key: &str, usual: bool) -> bool {
        self.state().store.meta(key).ok().flatten().map_or(usual, |value| value == "1")
    }

    async fn caller(&self, bus: &Connection, header: &Header<'_>) -> Result<Caller> {
        let sender = header.sender().map(ToString::to_string);
        let sender = sender.ok_or_else(|| Error::AccessDenied("the caller has no name".into()))?;
        let known = self.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&sender).cloned();
        if let Some(caller) = known {
            return Ok(caller);
        }
        let proxy = fdo::DBusProxy::new(bus).await?;
        let caller = access::identify(&proxy, &sender).await?;
        if caller.system {
            // Allowed from the start, and listed in the settings like others.
            let state = self.state();
            if state.store.access(&caller.app).map_err(failure)? == Access::default() {
                let access = Access { allowed: READ | BUSY, denied: 0 };
                state.store.set_access(&caller.app, &caller.name, access).map_err(failure)?;
            }
        }
        let mut callers = self.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A name on the bus is never used twice, so what is known stays true.
        callers.insert(sender, caller.clone());
        Ok(caller)
    }

    fn allowed(&self, caller: &Caller) -> Result<u32> {
        if caller.own {
            return Ok(ADD | BUSY | READ | CHANGE);
        }
        Ok(self.state().store.access(&caller.app).map_err(failure)?.allowed)
    }

    /// The caller, if the person lets it do any of `flags`.
    async fn require(&self, bus: &Connection, header: &Header<'_>, flags: u32) -> Result<Caller> {
        let caller = self.caller(bus, header).await?;
        if self.allowed(&caller)? & flags != 0 {
            return Ok(caller);
        }
        let level = match flags {
            f if f & ADD != 0 => "add",
            f if f & BUSY != 0 => "busy",
            f if f & READ != 0 => "read",
            _ => "full",
        };
        Err(Error::AccessDenied(format!("not allowed yet; call RequestAccess(\"{level}\") first")))
    }

    async fn own(&self, bus: &Connection, header: &Header<'_>) -> Result<Caller> {
        let caller = self.caller(bus, header).await?;
        if caller.own { Ok(caller) } else { Err(Error::AccessDenied("only for the calendar's own programs".into())) }
    }

    /// Puts the question to the person, and gives their answer. `None` when
    /// they did not answer.
    async fn ask(&self, bus: &Connection, caller: &Caller, flags: u32) -> zbus::Result<Option<bool>> {
        let proxy = NotificationsProxy::new(bus).await?;
        let mut answers = proxy.receive_action_invoked().await?;
        let mut closed = proxy.receive_notification_closed().await?;
        let title = format!("Allow “{}”?", caller.name);
        let body = format!("It wants to {}.", access::question(flags));
        let buttons = ["allow", "Allow", "deny", "Don’t allow"];
        let id = show(&proxy, &Popup { title: &title, body: &body, buttons: &buttons, sound: false }).await?;
        let answer = async {
            loop {
                tokio::select! {
                    Some(answer) = answers.next() => {
                        let answer = answer.args()?;
                        if answer.id == id {
                            match answer.action_key.as_str() {
                                "allow" => return Ok(Some(true)),
                                "deny" => return Ok(Some(false)),
                                _ => {}
                            }
                        }
                    }
                    Some(gone) = closed.next() => {
                        if gone.args()?.id == id {
                            // The button and the closing arrive together.
                            let late = tokio::time::timeout(Duration::from_millis(300), answers.next()).await;
                            let late = late.ok().flatten();
                            let key = late.as_ref().and_then(|a| a.args().ok()).filter(|a| a.id == id);
                            return Ok(key.and_then(|a| match a.action_key.as_str() {
                                "allow" => Some(true),
                                "deny" => Some(false),
                                _ => None,
                            }));
                        }
                    }
                    else => return Ok(None),
                }
            }
        };
        let answer: zbus::Result<Option<bool>> = tokio::time::timeout(PATIENCE, answer).await.unwrap_or(Ok(None));
        let _ = proxy.close_notification(id).await;
        answer
    }
}

/// Runs something that may take a while. A mistake in here becomes an answer
/// to the one app that found it, not silence.
fn careful<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    let work = std::panic::AssertUnwindSafe(|| tokio::task::block_in_place(work));
    let broken = |_| Error::Failed("something went wrong inside the calendar".into());
    std::panic::catch_unwind(work).map_err(broken)?
}

pub struct Calendar1 {
    shared: Arc<Shared>,
}

impl Calendar1 {
    /// Runs a change, tells everybody, and has the next reminder looked up.
    async fn write<T>(
        &self,
        bus: &Connection,
        change: impl FnOnce(&mut State) -> Result<T>,
        revision: impl FnOnce(&T) -> u64,
    ) -> Result<T> {
        let (done, calendars) = {
            let mut state = self.shared.state();
            // Reading a large file takes a while; other calls go on meanwhile.
            let done = careful(|| change(&mut state))?;
            (done, state.calendar_ids())
        };
        self.shared.changed.notify_one();
        if let Ok(emitter) = SignalEmitter::new(bus, PATH) {
            let _ = Calendar1::changed(&emitter, calendars, revision(&done)).await;
        }
        Ok(done)
    }

    fn read<T>(&self, read: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let mut state = self.shared.state();
        careful(|| read(&mut state))
    }
}

#[interface(name = "os.zohara.Calendar1")]
impl Calendar1 {
    async fn show(&self, date: &str, #[zbus(connection)] bus: &Connection) -> Result<()> {
        if !date.is_empty() && date.parse::<jiff::civil::Date>().is_err() {
            return Err(Error::Invalid("a date is written like 2027-01-05".into()));
        }
        open_app(bus, "show", Value::from(date)).await
    }

    async fn compose(&self, event: Changes, #[zbus(connection)] bus: &Connection) -> Result<()> {
        crate::edit::Edit::read(&event, None)?;
        let form =
            zbus::zvariant::to_bytes(zbus::zvariant::serialized::Context::new_dbus(zbus::zvariant::LE, 0), &event);
        let form = form.map_err(|error| Error::Failed(error.to_string()))?;
        let fields: (HashMap<String, zbus::zvariant::OwnedValue>, usize) =
            form.deserialize().map_err(|error| Error::Failed(error.to_string()))?;
        let fields: HashMap<String, Value<'_>> = fields.0.into_iter().map(|(k, v)| (k, v.into())).collect();
        open_app(bus, "compose", Value::from(fields)).await
    }

    async fn open_event(&self, id: &str, occurrence: &str, #[zbus(connection)] bus: &Connection) -> Result<()> {
        if id.is_empty() {
            return Err(Error::Invalid("which event?".into()));
        }
        open_app(bus, "open", Value::from((id, occurrence))).await
    }

    async fn request_access(
        &self,
        level: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        let flags = access::level(level)?;
        let shared = &self.shared;
        let caller = shared.caller(bus, &header).await?;
        let refused = || Error::AccessDenied("the person said no; they can change that in the settings".into());
        // Somebody else's question may be on the screen. Look at the answer
        // afterwards, because it may have been about this same app.
        let _turn = shared.asking.lock().await;
        if shared.allowed(&caller)? & flags == flags {
            return Ok(());
        }
        let known = shared.state().store.access(&caller.app).map_err(failure)?;
        if known.denied & flags != 0 {
            return Err(refused());
        }
        let answer = shared.ask(bus, &caller, flags).await?;
        let Some(yes) = answer else {
            return Err(Error::AccessDenied("the person has not answered; ask again later".into()));
        };
        let access = if yes {
            Access { allowed: known.allowed | flags, denied: known.denied & !flags }
        } else {
            Access { allowed: known.allowed, denied: known.denied | (flags & !known.allowed) }
        };
        shared.state().store.set_access(&caller.app, &caller.name, access).map_err(failure)?;
        if yes { Ok(()) } else { Err(refused()) }
    }

    async fn access(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<String>> {
        let caller = self.shared.caller(bus, &header).await?;
        Ok(access::levels(self.shared.allowed(&caller)?))
    }

    async fn list_calendars(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<CalendarInfo>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.calendars())
    }

    async fn get_instances(
        &self,
        start: i64,
        end: i64,
        calendars: Vec<String>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<(Vec<Instance>, bool)> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.instances(start, end, &calendars))
    }

    async fn get_event(
        &self,
        id: &str,
        occurrence: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Event> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.event(id, occurrence))
    }

    async fn get_next(
        &self,
        limit: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Instance>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.next(limit))
    }

    async fn get_days(
        &self,
        first: &str,
        last: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<(String, u32, Vec<String>)>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.days(first, last))
    }

    async fn search(
        &self,
        text: &str,
        limit: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Instance>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.search(text, limit))
    }

    async fn free_busy(
        &self,
        start: i64,
        end: i64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<(i64, i64)>> {
        self.shared.require(bus, &header, BUSY).await?;
        self.read(|state| state.free_busy(start, end))
    }

    async fn create_event(
        &self,
        calendar: &str,
        event: Changes,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<(String, u64)> {
        let app = self.shared.require(bus, &header, ADD).await?.name;
        self.write(bus, |state| state.create_event(&app, calendar, &event), |done| done.1).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn update_event(
        &self,
        id: &str,
        occurrence: &str,
        scope: &str,
        revision: u64,
        changes: Changes,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<(String, u64)> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        let change = |state: &mut State| state.update_event(&app, id, occurrence, scope, revision, &changes);
        self.write(bus, change, |done| done.1).await
    }

    async fn delete_event(
        &self,
        id: &str,
        occurrence: &str,
        scope: &str,
        revision: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<u64> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.delete_event(&app, id, occurrence, scope, revision), |done| *done).await
    }

    async fn create_calendar(
        &self,
        calendar: CalendarChanges,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<(String, u64)> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.put_calendar(&app, None, &calendar), |done| done.1).await
    }

    async fn update_calendar(
        &self,
        id: &str,
        changes: CalendarChanges,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<u64> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.put_calendar(&app, Some(id), &changes).map(|done| done.1), |done| *done).await
    }

    async fn delete_calendar(
        &self,
        id: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<u64> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.delete_calendar(&app, id), |done| *done).await
    }

    async fn preview_ics(
        &self,
        file: Vec<u8>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<FileReport> {
        // It tells which of the events are already there.
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.import("", "", &file, false))
    }

    async fn import_ics(
        &self,
        calendar: &str,
        file: Vec<u8>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<FileReport> {
        // It can replace older versions of events.
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.import(&app, calendar, &file, true), |report| report.revision).await
    }

    async fn export_ics(
        &self,
        calendar: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<u8>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.export(calendar).map(String::into_bytes))
    }

    async fn undo(
        &self,
        revision: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<u64> {
        let app = self.shared.require(bus, &header, CHANGE).await?.name;
        self.write(bus, |state| state.store.undo(revision, &app).map_err(failure), |done| *done).await
    }

    async fn list_changes(
        &self,
        limit: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Past>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.past(limit))
    }

    async fn list_deleted(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Past>> {
        self.shared.require(bus, &header, READ).await?;
        self.read(|state| state.deleted())
    }

    async fn snooze_reminder(
        &self,
        id: &str,
        occurrence: &str,
        minutes: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.require(bus, &header, CHANGE).await?;
        crate::region::changeable(id)?;
        let until = Timestamp::now() + SignedDuration::from_mins(minutes.clamp(1, 60 * 24 * 30).into());
        self.read(|state| {
            let viewer = state.viewer();
            let known = reminders::find(&mut state.store, id, occurrence, &viewer);
            known.ok_or_else(|| Error::NotFound("the event does not happen then".into()))?;
            reminders::snooze(&state.store, id, occurrence, until).map_err(failure)
        })?;
        self.shared.changed.notify_one();
        Ok(())
    }

    async fn dismiss_reminder(
        &self,
        id: &str,
        occurrence: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.require(bus, &header, CHANGE).await?;
        self.read(|state| state.store.end_snooze(id, occurrence).map_err(failure))?;
        tell_readers(&self.shared, bus, "ReminderDismissed", id, occurrence).await;
        Ok(())
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, calendars: Vec<String>, revision: u64) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn reminder_fired(emitter: &SignalEmitter<'_>, id: &str, occurrence: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn reminder_dismissed(emitter: &SignalEmitter<'_>, id: &str, occurrence: &str) -> zbus::Result<()>;
}

/// Reminder signals say when a person has something on, so they go only to
/// apps that may read the calendar and have used it.
async fn tell_readers(shared: &Shared, bus: &Connection, signal: &str, id: &str, occurrence: &str) {
    let callers: Vec<(String, Caller)> = {
        let callers = shared.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        callers.iter().map(|(name, caller)| (name.clone(), caller.clone())).collect()
    };
    for (name, caller) in callers {
        if shared.allowed(&caller).is_ok_and(|flags| flags & READ != 0) {
            let _ = bus.emit_signal(Some(name.as_str()), PATH, NAME, signal, &(id, occurrence)).await;
        }
    }
}

/// Asks the app to do something, starting it if need be.
async fn open_app(bus: &Connection, action: &str, value: Value<'_>) -> Result<()> {
    let platform: HashMap<&str, Value<'_>> = HashMap::new();
    let call = (action, vec![value], platform);
    let interface = Some("org.freedesktop.Application");
    match bus.call_method(Some(APP), APP_PATH, interface, "ActivateAction", &call).await {
        Ok(_) => Ok(()),
        Err(error) => Err(Error::Failed(format!("the calendar app could not be opened: {error}"))),
    }
}

pub struct Manager {
    shared: Arc<Shared>,
}

#[interface(name = "os.zohara.Calendar1.Manager")]
impl Manager {
    async fn list_apps(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<AppAccess>> {
        self.shared.own(bus, &header).await?;
        let apps = self.shared.state().store.apps().map_err(failure)?;
        let show = |(app, name, access): (String, String, Access)| AppAccess {
            app,
            name,
            allowed: access::levels(access.allowed),
            denied: access::levels(access.denied),
        };
        Ok(apps.into_iter().map(show).collect())
    }

    async fn set_access(
        &self,
        app: &str,
        levels: Vec<String>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.own(bus, &header).await?;
        let mut allowed = 0;
        for level in &levels {
            allowed |= access::level(level)?;
        }
        let access = Access { allowed, denied: !allowed & (ADD | BUSY | READ | CHANGE) };
        let state = self.shared.state();
        let name = state.store.apps().map_err(failure)?.into_iter().find(|known| known.0 == app);
        let name = name.ok_or_else(|| Error::NotFound("no such app has asked".into()))?.1;
        state.store.set_access(app, &name, access).map_err(failure)
    }

    async fn forget_app(
        &self,
        app: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.own(bus, &header).await?;
        self.shared.state().store.forget_access(app).map_err(failure)
    }

    async fn settings(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Settings> {
        self.shared.own(bus, &header).await?;
        let text = |key: &str| self.shared.state().store.meta(key).map_err(failure);
        let religions = self.shared.state().religions()?;
        Ok(Settings {
            hide_details: Some(self.shared.setting("hide_details", false)),
            sound: Some(self.shared.setting("sound", true)),
            holidays: Some(self.shared.setting("holidays", true)),
            country: Some(text("country")?.unwrap_or_default()),
            use_location: Some(self.shared.setting("use_location", true)),
            religions: Some(religions.into_iter().filter(|r| r.shown).map(|r| r.id).collect()),
            moon: Some(text("moon")?.unwrap_or_default()),
        })
    }

    async fn change_settings(
        &self,
        changes: Settings,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.own(bus, &header).await?;
        let region = {
            let state = self.shared.state();
            let region = state.change_region(&changes)?;
            for (key, value) in [("hide_details", changes.hide_details), ("sound", changes.sound)] {
                if let Some(value) = value {
                    state.store.set_meta(key, if value { "1" } else { "0" }).map_err(failure)?;
                }
            }
            region
        };
        if region {
            tell_changed(bus, &self.shared).await;
        }
        if changes.country.is_some() || changes.use_location.is_some() {
            self.shared.moved.notify_one();
        }
        Ok(())
    }

    async fn region(&self, #[zbus(header)] header: Header<'_>, #[zbus(connection)] bus: &Connection) -> Result<Region> {
        self.shared.own(bus, &header).await?;
        self.shared.state().region()
    }

    async fn list_countries(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<(String, String)>> {
        self.shared.own(bus, &header).await?;
        Ok(crate::place::all().into_iter().map(|(code, name)| (code.to_owned(), name.to_owned())).collect())
    }

    async fn list_religions(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Religion>> {
        self.shared.own(bus, &header).await?;
        self.shared.state().religions()
    }

    async fn put_account(
        &self,
        account: &str,
        name: &str,
        calendars: Vec<RemoteCalendar>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.own(bus, &header).await?;
        let changed = careful(|| self.shared.state().put_account(account, name, &calendars))?;
        self.copied(bus, changed).await;
        Ok(())
    }

    async fn hidden_of_account(
        &self,
        account: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<String>> {
        self.shared.own(bus, &header).await?;
        self.shared.state().hidden_of_account(account)
    }

    async fn put_account_events(
        &self,
        account: &str,
        remote: &str,
        file: Vec<u8>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<u32> {
        self.shared.own(bus, &header).await?;
        let count = careful(|| self.shared.state().put_account_events(account, remote, &file))?;
        self.copied(bus, count > 0).await;
        Ok(count)
    }

    async fn remove_account(
        &self,
        account: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        self.shared.own(bus, &header).await?;
        careful(|| self.shared.state().remove_account(account))?;
        self.copied(bus, true).await;
        Ok(())
    }
}

impl Manager {
    async fn copied(&self, bus: &Connection, changed: bool) {
        if changed {
            self.shared.changed.notify_one();
            tell_changed(bus, &self.shared).await;
        }
    }
}

/// Says that every calendar may look different now, without a change to undo.
async fn tell_changed(bus: &Connection, shared: &Shared) {
    let (calendars, revision) = {
        let state = shared.state();
        (state.calendar_ids(), state.store.revision().unwrap_or_default())
    };
    if let Ok(emitter) = SignalEmitter::new(bus, PATH) {
        let _ = Calendar1::changed(&emitter, calendars, revision).await;
    }
}

/// Keeps the country right: asks the location service now and then, and looks
/// whether the time zone has changed.
pub async fn follow_place(bus: Connection, shared: Arc<Shared>) -> zbus::Result<()> {
    const LOOK: Duration = Duration::from_secs(15 * 60);
    /// Looks between two questions to the location service.
    const PATIENT: u32 = 48;
    let mut before = shared.state().region().ok();
    let mut wait = 0;
    loop {
        if wait == 0 && shared.state().wants_location() {
            wait = PATIENT;
            match crate::place::locate().await {
                Ok(country) => {
                    let _ = shared.state().located(country);
                }
                // There may be none, or it is switched off. The time zone does.
                Err(error) => eprintln!("the location service was not used: {error}"),
            }
        }
        let _ = shared.state().settle();
        let now = shared.state().region().ok();
        if now != before {
            // In another country, ask again.
            if now.as_ref().is_some_and(|now| now.found_by == "zone") && before.is_some() {
                wait = wait.min(1);
            }
            before = now;
            tell_changed(&bus, &shared).await;
        }
        tokio::select! {
            () = shared.moved.notified() => {
                wait = 0;
                before = shared.state().region().ok();
            }
            () = tokio::time::sleep(LOOK) => wait = wait.saturating_sub(1),
        }
    }
}

/// Puts the calendar on the bus. Its name is taken last, so that nobody finds
/// it half ready.
pub async fn serve(bus: &Connection, shared: &Arc<Shared>) -> zbus::Result<()> {
    bus.object_server().at(PATH, Calendar1 { shared: shared.clone() }).await?;
    bus.object_server().at(PATH, Manager { shared: shared.clone() }).await?;
    bus.request_name_with_flags(NAME, fdo::RequestNameFlags::DoNotQueue.into()).await?;
    Ok(())
}

/// Forgets callers that have left, so that the list does not grow for ever.
pub async fn forget_callers(bus: Connection, shared: Arc<Shared>) -> zbus::Result<()> {
    let proxy = fdo::DBusProxy::new(&bus).await?;
    let mut changes = proxy.receive_name_owner_changed().await?;
    while let Some(change) = changes.next().await {
        let change = change.args()?;
        if change.new_owner().is_none() {
            let mut callers = shared.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            callers.remove(change.name().as_str());
        }
    }
    Ok(())
}

/// Tells the person that the calendar had to be repaired.
pub async fn report(bus: &Connection, title: &str, body: &str) {
    for _ in 0..30 {
        if let Ok(proxy) = NotificationsProxy::new(bus).await
            && show(&proxy, &Popup { title, body, buttons: &["ok", "OK"], sound: false }).await.is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

const BUTTONS: [&str; 10] =
    ["default", "Open", "snooze-5", "5 minutes", "snooze-60", "1 hour", "tomorrow", "Tomorrow", "done", "Done"];

/// Reminds the person of what is due, for as long as the service runs.
pub async fn remind(bus: Connection, shared: Arc<Shared>) -> zbus::Result<()> {
    let proxy = NotificationsProxy::new(&bus).await?;
    let mut answers = proxy.receive_action_invoked().await?;
    let mut closed = proxy.receive_notification_closed().await?;
    let alarm = reminders::Alarm::new()?;
    // Which event each open pop-up is about.
    let mut open: HashMap<u32, (String, String)> = HashMap::new();
    let failed = |error: zohara_calendar_store::Error| zbus::Error::Failure(error.to_string());
    loop {
        let now = Timestamp::now();
        let wait = {
            let (batch, viewer) = {
                let mut state = shared.state();
                let viewer = state.viewer();
                (reminders::due(&mut state.store, now, &viewer).map_err(failed)?, viewer)
            };
            let told = tell(&bus, &proxy, &shared, &batch, now, &viewer, &mut open).await;
            let mut state = shared.state();
            match told {
                Ok(()) => {
                    reminders::done(&state.store, now).map_err(failed)?;
                    keep_house(&shared, &mut state, now);
                    reminders::next(&mut state.store, now, &viewer).map_err(failed)?
                }
                // The desktop is still starting. Nothing is marked as told.
                Err(error) => {
                    eprintln!("a reminder could not be shown yet: {error}");
                    now + SignedDuration::from_secs(5)
                }
            }
        };
        loop {
            tokio::select! {
                rang = alarm.wait(wait) => { rang?; break }
                () = shared.changed.notified() => break,
                Some(answer) = answers.next() => {
                    let answer = answer.args()?;
                    if let Some((event, occurrence)) = open.remove(&answer.id) {
                        answered(&bus, &shared, &answer.action_key, &event, &occurrence).await;
                        break;
                    }
                }
                Some(gone) = closed.next() => {
                    let gone = gone.args()?;
                    // Only the person closing it (2) means that it is done.
                    if gone.reason != 2 || !open.contains_key(&gone.id) {
                        continue;
                    }
                    // Pressing a button closes it too, and some desktops say
                    // that first. Give the button a moment to be heard.
                    let pressed = tokio::time::timeout(Duration::from_millis(500), answers.next()).await;
                    if let Ok(Some(answer)) = pressed {
                        let answer = answer.args()?;
                        if let Some((event, occurrence)) = open.remove(&answer.id) {
                            answered(&bus, &shared, &answer.action_key, &event, &occurrence).await;
                        }
                    }
                    if let Some((event, occurrence)) = open.remove(&gone.id) {
                        tell_readers(&shared, &bus, "ReminderDismissed", &event, &occurrence).await;
                    }
                    break;
                }
            }
        }
    }
}

async fn tell(
    bus: &Connection,
    proxy: &NotificationsProxy<'_>,
    shared: &Shared,
    batch: &reminders::Batch,
    now: Timestamp,
    viewer: &jiff::tz::TimeZone,
    open: &mut HashMap<u32, (String, String)>,
) -> zbus::Result<()> {
    let (hide, sound) = (shared.setting("hide_details", false), shared.setting("sound", true));
    let title_of = |r: &reminders::Reminding| {
        let title = r.title.lines().next().unwrap_or("").trim();
        if hide || title.is_empty() { "Event".to_owned() } else { title.chars().take(200).collect() }
    };
    for (nth, r) in batch.popups.iter().enumerate() {
        if open.values().any(|(event, occurrence)| *event == r.event && *occurrence == r.occurrence) {
            continue;
        }
        let mut shown = r.clone();
        if hide {
            shown.place.clear();
        }
        let body = reminders::body(&shown, now, viewer);
        // One sound for all of them.
        let popup = Popup { title: &title_of(r), body: &body, buttons: &BUTTONS, sound: sound && nth == 0 };
        let id = show(proxy, &popup).await?;
        open.insert(id, (r.event.clone(), r.occurrence.clone()));
        tell_readers(shared, bus, "ReminderFired", &r.event, &r.occurrence).await;
    }
    if !batch.missed.is_empty() {
        let count = batch.missed.len();
        let title =
            if count == 1 { "You missed a reminder".to_owned() } else { format!("You missed {count} reminders") };
        let mut lines: Vec<String> = Vec::new();
        if !hide {
            let line = |r: &reminders::Reminding| format!("{}: {}", title_of(r), reminders::body(r, now, viewer));
            lines.extend(batch.missed.iter().rev().take(4).map(line));
            if count > 4 {
                lines.push(format!("and {} more", count - 4));
            }
        }
        let popup = Popup { title: &title, body: &lines.join("\n"), buttons: &["ok", "OK"], sound: false };
        show(proxy, &popup).await?;
    }
    Ok(())
}

/// Does what the button on a reminder says.
async fn answered(bus: &Connection, shared: &Shared, key: &str, event: &str, occurrence: &str) {
    let now = Timestamp::now();
    let until = match key {
        "snooze-5" => Some(now + SignedDuration::from_mins(5)),
        "snooze-60" => Some(now + SignedDuration::from_mins(60)),
        "tomorrow" => Some(reminders::tomorrow(now, &shared.state().viewer())),
        _ => None,
    };
    if let Some(until) = until {
        if let Err(error) = reminders::snooze(&shared.state().store, event, occurrence, until) {
            eprintln!("a reminder could not be put off: {error}");
        }
        return;
    }
    if key == "default" {
        let target = Value::from((event, occurrence));
        if let Err(error) = open_app(bus, "open", target).await {
            eprintln!("{}", error.message());
        }
    }
    tell_readers(shared, bus, "ReminderDismissed", event, occurrence).await;
}

/// The daily copy, and forgetting what is too old to undo.
fn keep_house(shared: &Shared, state: &mut State, now: Timestamp) {
    let today = state.viewer().to_datetime(now).date();
    let folder = shared.folder.join("backups");
    match std::fs::create_dir_all(&folder).and_then(|()| backup::daily(&mut state.store, &folder, today)) {
        Ok(true) => {
            if let Err(error) = state.store.forget_old(now) {
                eprintln!("{error}");
            }
        }
        Ok(false) => {}
        Err(error) => eprintln!("the daily copy could not be made: {error}"),
    }
}
