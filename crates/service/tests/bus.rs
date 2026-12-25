//! The service as other programs see it: a real process on a bus of its own,
//! with a stand-in for the desktop's notifications.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use jiff::{SignedDuration, Timestamp};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, interface};
use zohara_calendar_client::*;

#[derive(Clone, Debug)]
struct Shown {
    title: String,
    body: String,
    buttons: Vec<String>,
    urgent: bool,
}

/// Shows nothing, remembers everything, and presses `press` right away.
#[derive(Clone, Default)]
struct Desktop {
    shown: Arc<Mutex<Vec<Shown>>>,
    press: Arc<Mutex<Option<String>>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Desktop {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        _app: &str,
        _replaces: u32,
        _icon: &str,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
        #[zbus(connection)] bus: &Connection,
    ) -> u32 {
        let urgent = hints.get("urgency").and_then(|v| u8::try_from(v).ok()) == Some(2);
        let id = {
            let mut shown = self.shown.lock().unwrap();
            shown.push(Shown { title: summary, body, buttons: actions, urgent });
            shown.len() as u32
        };
        let press = self.press.lock().unwrap().clone();
        if let Some(key) = press {
            let bus = bus.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let to = SignalEmitter::new(&bus, "/org/freedesktop/Notifications").unwrap();
                // Real desktops say both, in either order.
                Desktop::notification_closed(&to, id, 2).await.unwrap();
                Desktop::action_invoked(&to, id, &key).await.unwrap();
            });
        }
        id
    }
    async fn close_notification(&self, _id: u32) {}
    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

/// Stands in for the app window.
#[derive(Clone, Default)]
struct App(Arc<Mutex<Vec<String>>>);

#[interface(name = "org.freedesktop.Application")]
impl App {
    async fn activate_action(&self, name: &str, parameter: Vec<OwnedValue>, _platform: HashMap<String, OwnedValue>) {
        self.0.lock().unwrap().push(format!("{name} {}", parameter.len()));
    }
}

struct World {
    daemon: Child,
    service: Option<Child>,
    address: String,
    folder: PathBuf,
    desktop: Desktop,
    app: App,
    _screen: Connection,
}

impl World {
    async fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("zohara-bus-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon has to be installed");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let address = address.trim().to_owned();
        let (desktop, app) = (Desktop::default(), App::default());
        let screen = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", desktop.clone())
            .unwrap()
            .serve_at("/os/zohara/Calendar", app.clone())
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .name("os.zohara.Calendar")
            .unwrap()
            .build()
            .await
            .unwrap();
        let mut world = World { daemon, service: None, address, folder, desktop, app, _screen: screen };
        world.start().await;
        world
    }

    async fn start(&mut self) {
        self.start_in("Asia/Karachi").await;
    }

    async fn start_in(&mut self, zone: &str) {
        let service = Command::new(env!("CARGO_BIN_EXE_zohara-calendar-service"))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            // One bus for both: the location service is on the system's.
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .env("XDG_DATA_HOME", &self.folder)
            .env("TZ", zone)
            .spawn()
            .unwrap();
        self.service = Some(service);
        let bus = self.bus().await;
        let proxy = zbus::fdo::DBusProxy::new(&bus).await.unwrap();
        for _ in 0..200 {
            if proxy.name_has_owner("os.zohara.Calendar1".try_into().unwrap()).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the service did not start");
    }

    fn stop(&mut self) {
        let mut service = self.service.take().unwrap();
        Command::new("kill").arg(service.id().to_string()).status().unwrap();
        assert!(service.wait().unwrap().success());
    }

    async fn bus(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str()).unwrap().build().await.unwrap()
    }

    /// This test is a stranger to the service, so the person has to say yes.
    async fn allowed(&self, level: &str) -> Calendar1Proxy<'static> {
        let calendar = Calendar1Proxy::new(&self.bus().await).await.unwrap();
        self.press(Some("allow"));
        calendar.request_access(level).await.unwrap();
        self.press(None);
        self.desktop.shown.lock().unwrap().clear();
        calendar
    }

    fn press(&self, key: Option<&str>) {
        *self.desktop.press.lock().unwrap() = key.map(str::to_owned);
    }

    async fn shown(&self, count: usize) -> Vec<Shown> {
        for _ in 0..160 {
            let shown = self.desktop.shown.lock().unwrap().clone();
            if shown.len() >= count {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("only {:?} was shown", self.desktop.shown.lock().unwrap());
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for child in self.service.iter_mut().chain([&mut self.daemon]) {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn event(title: &str, start: &str) -> Changes {
    Changes { title: Some(title.into()), start: Some(start.into()), ..Changes::default() }
}

fn karachi(day: &str, time: &str) -> String {
    format!("{day}T{time}:00[Asia/Karachi]")
}

/// Seconds since 1970 of a midnight in Karachi.
fn midnight(day: &str) -> i64 {
    format!("{day}T00:00:00+05:00").parse::<Timestamp>().unwrap().as_second()
}

fn starts(found: &(Vec<Instance>, bool)) -> Vec<&str> {
    assert!(found.1);
    found.0.iter().filter(|i| !i.read_only).map(|i| &i.start[..16]).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_has_to_be_allowed() {
    let world = World::new().await;
    let calendar = Calendar1Proxy::new(&world.bus().await).await.unwrap();
    let january = (midnight("2027-01-01"), midnight("2027-02-01"));
    assert!(matches!(calendar.get_instances(january.0, january.1, &[]).await, Err(Error::AccessDenied(_))));
    assert!(matches!(calendar.create_event("", &event("x", "2027-01-05")).await, Err(Error::AccessDenied(_))));
    assert!(matches!(calendar.request_access("everything").await, Err(Error::Invalid(_))));

    // Allowed to add, which shows nothing of what is there.
    world.press(Some("allow"));
    calendar.request_access("add").await.unwrap();
    let question = world.shown(1).await.remove(0);
    assert!(question.title.starts_with("Allow “bus-"), "{}", question.title);
    assert!(question.body.contains("add events") && question.urgent);
    calendar.create_event("", &event("Dentist", &karachi("2027-01-05", "16:00"))).await.unwrap();
    assert!(matches!(calendar.list_calendars().await, Err(Error::AccessDenied(_))));
    assert_eq!(calendar.access().await.unwrap(), ["add"]);
    // Asking for the same thing again asks nobody.
    calendar.request_access("add").await.unwrap();
    assert_eq!(world.shown(1).await.len(), 1);

    // Busy times say when, and not why.
    calendar.request_access("busy").await.unwrap();
    let four = midnight("2027-01-05") + 16 * 3600;
    assert_eq!(calendar.free_busy(january.0, january.1).await.unwrap(), [(four, four + 3600)]);
    assert!(matches!(calendar.search("Dentist", 5).await, Err(Error::AccessDenied(_))));

    // A no is remembered, and not asked again.
    world.press(Some("deny"));
    assert!(matches!(calendar.request_access("full").await, Err(Error::AccessDenied(_))));
    assert!(matches!(calendar.request_access("full").await, Err(Error::AccessDenied(_))));
    assert_eq!(world.shown(3).await.len(), 3);
    assert_eq!(calendar.access().await.unwrap(), ["add", "busy"]);

    // A stranger cannot hand out permissions, its own least of all.
    let manager = ManagerProxy::new(&world.bus().await).await.unwrap();
    assert!(matches!(manager.set_access("x", &["full"]).await, Err(Error::AccessDenied(_))));
    assert!(matches!(manager.list_apps().await, Err(Error::AccessDenied(_))));

    // Opening the app needs no permission.
    calendar.show("2027-01-05").await.unwrap();
    calendar.compose(&event("Lunch", "2027-01-05")).await.unwrap();
    assert!(matches!(calendar.show("soon").await, Err(Error::Invalid(_))));
    assert_eq!(*world.app.0.lock().unwrap(), ["show 1", "compose 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeating_event_from_start_to_finish() {
    let mut world = World::new().await;
    let calendar = world.allowed("full").await;
    // This is about events alone.
    let hide = CalendarChanges { hidden: Some(true), ..CalendarChanges::default() };
    for days in ["holidays", "religion-islam"] {
        calendar.update_calendar(days, &hide).await.unwrap();
    }
    let mut changes = calendar.receive_changed().await.unwrap();
    let mut class = event("Class", &karachi("2027-01-04", "09:00"));
    class.repeat = Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20270127".into());
    class.end = Some(karachi("2027-01-04", "10:30"));
    let (id, first) = calendar.create_event("", &class).await.unwrap();
    let signal = tokio::time::timeout(Duration::from_secs(5), changes.next()).await.unwrap().unwrap();
    assert_eq!(signal.args().unwrap().revision, first);

    let (from, to) = (midnight("2027-01-01"), midnight("2027-03-01"));
    let all = calendar.get_instances(from, to, &[]).await.unwrap();
    assert_eq!(
        starts(&all),
        [
            "2027-01-04T09:00",
            "2027-01-06T09:00",
            "2027-01-11T09:00",
            "2027-01-13T09:00",
            "2027-01-18T09:00",
            "2027-01-20T09:00",
            "2027-01-25T09:00",
            "2027-01-27T09:00"
        ]
    );
    assert!(all.0[0].repeats && all.0[0].reminds);
    assert_eq!(all.0[0].ends_at - all.0[0].starts_at, 5400);

    // Only the 6th moves to the 7th.
    let moved = Changes { start: Some(karachi("2027-01-07", "11:00")), ..Changes::default() };
    let sixth = &all.0[1].occurrence;
    let (_, second) = calendar.update_event(&id, sixth, "this", first, &moved).await.unwrap();
    // An app that has not noticed is refused.
    let late = calendar.update_event(&id, sixth, "all", first, &event("Old", &karachi("2027-01-04", "09:00"))).await;
    assert!(matches!(late, Err(Error::Conflict(_))));
    let one = calendar.get_event(&id, sixth).await.unwrap();
    assert_eq!(
        (one.start.as_str(), one.end.as_str()),
        ("2027-01-07T11:00:00[Asia/Karachi]", "2027-01-07T12:30:00[Asia/Karachi]")
    );
    assert!(one.changed && one.reminders == [15]);

    // Seen on the 13th: everything starts an hour later, and is called more.
    let later =
        Changes { start: Some(karachi("2027-01-13", "10:00")), title: Some("Physics".into()), ..Changes::default() };
    let (_, third) = calendar.update_event(&id, &all.0[3].occurrence, "all", second, &later).await.unwrap();
    let now = calendar.get_instances(from, to, &[]).await.unwrap();
    assert_eq!(starts(&now)[..4], ["2027-01-04T10:00", "2027-01-07T11:00", "2027-01-11T10:00", "2027-01-13T10:00"]);
    assert_eq!(now.0.len(), 8);
    assert!(now.0.iter().all(|i| i.title == "Physics"));

    // From the 18th on it is somewhere else, as an event of its own.
    let place = Changes { place: Some("Lab".into()), ..Changes::default() };
    let (new_id, fourth) = calendar.update_event(&id, &now.0[4].occurrence, "following", third, &place).await.unwrap();
    assert_ne!(new_id, id);
    let now = calendar.get_instances(from, to, &[]).await.unwrap();
    let labs: Vec<bool> = now.0.iter().map(|i| i.place == "Lab").collect();
    assert_eq!(labs, [false, false, false, false, true, true, true, true]);
    // One undo puts both halves together again, and one more takes them apart.
    let redo = calendar.undo(fourth).await.unwrap();
    assert!(matches!(calendar.get_event(&new_id, "").await, Err(Error::NotFound(_))));
    assert_eq!(calendar.get_instances(from, to, &[]).await.unwrap().0.len(), 8);
    calendar.undo(redo).await.unwrap();
    assert!(calendar.get_event(&new_id, "").await.is_ok());

    // Deleting one, the rest, and bringing it back after a restart.
    calendar.delete_event(&new_id, &now.0[5].occurrence, "this", 0).await.unwrap();
    assert_eq!(calendar.get_instances(from, to, &[]).await.unwrap().0.len(), 7);
    calendar.delete_event(&new_id, "", "all", 0).await.unwrap();
    assert_eq!(calendar.get_instances(from, to, &[]).await.unwrap().0.len(), 4);
    world.stop();
    world.start().await;
    let gone = calendar.list_deleted().await.unwrap();
    assert_eq!((gone.len(), gone[0].title.as_str()), (1, "Physics"));
    calendar.undo(gone[0].revision).await.unwrap();
    assert_eq!(calendar.get_instances(from, to, &[]).await.unwrap().0.len(), 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_are_refused_politely() {
    let world = World::new().await;
    let calendar = world.allowed("full").await;
    let start = karachi("2027-01-05", "16:00");
    let good = event("Dentist", &start);
    let with = |change: fn(&mut Changes)| {
        let mut event = good.clone();
        change(&mut event);
        event
    };
    for bad in [
        Changes { title: Some("No start".into()), ..Changes::default() },
        with(|e| e.start = Some("tomorrow".into())),
        with(|e| e.start = Some("2027-01-05T16:00:00[Mars/Base]".into())),
        with(|e| e.end = Some("2027-01-05T15:00:00[Asia/Karachi]".into())),
        with(|e| e.end = Some("2027-01-06".into())),
        with(|e| e.repeat = Some("FREQ=HOURLY".into())),
        with(|e| e.repeat = Some("often".into())),
        with(|e| e.status = Some("maybe".into())),
        with(|e| e.color = Some("red; background: url(x)".into())),
        with(|e| e.title = Some("x".repeat(20_000))),
        with(|e| e.reminders = Some(vec![i32::MIN])),
        with(|e| e.reminders = Some(vec![5; 1000])),
    ] {
        let refused = calendar.create_event("", &bad).await;
        assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    }
    assert!(matches!(calendar.create_event("nowhere", &good).await, Err(Error::NotFound(_))));
    assert!(matches!(calendar.get_event("nothing", "").await, Err(Error::NotFound(_))));
    assert!(matches!(calendar.undo(9999).await, Err(Error::NotFound(_))));
    assert!(matches!(calendar.get_instances(5, 1, &[]).await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.get_instances(i64::MIN, i64::MAX, &[]).await, Err(Error::Invalid(_))));
    // A misspelt field is an error, not something to lose quietly.
    let bus = world.bus().await;
    let fields = HashMap::from([("titel", zbus::zvariant::Value::from("x"))]);
    let name = Some("os.zohara.Calendar1");
    let answer = bus.call_method(name, "/os/zohara/Calendar1", name, "CreateEvent", &("", fields)).await;
    assert!(answer.is_err());
    // After all that it still works.
    let (id, _) = calendar.create_event("", &good).await.unwrap();
    assert_eq!(calendar.get_event(&id, "").await.unwrap().title, "Dentist");
}

#[tokio::test(flavor = "multi_thread")]
async fn calendars_and_files() {
    let world = World::new().await;
    let calendar = world.allowed("full").await;
    let study = CalendarChanges {
        name: Some("Study".into()),
        color: Some("#E0A84B".into()),
        default: Some(true),
        ..CalendarChanges::default()
    };
    let (study, _) = calendar.create_calendar(&study).await.unwrap();
    let mut exam = event("Exam, final; کتاب", "2027-01-05");
    exam.end = Some("2027-01-07".into());
    let (id, _) = calendar.create_event("", &exam).await.unwrap();
    let kept = calendar.get_event(&id, "").await.unwrap();
    assert_eq!((kept.calendar.as_str(), kept.all_day, kept.color.as_str()), (study.as_str(), true, "#e0a84b"));

    let file = calendar.export_ics(&study).await.unwrap();
    assert!(String::from_utf8(file.clone()).unwrap().contains("DTEND;VALUE=DATE:20270107"));
    let personal = calendar.list_calendars().await.unwrap().into_iter().find(|c| c.name == "Personal").unwrap().id;
    let look = calendar.preview_ics(&file).await.unwrap();
    assert_eq!((look.name.as_str(), look.unchanged, look.titles[0].as_str()), ("Study", 1, "Exam, final; کتاب"));
    let done = calendar.import_ics(&personal, &file).await.unwrap();
    assert_eq!((done.added, done.updated, done.unchanged), (1, 0, 0));
    let again = calendar.import_ics(&personal, &file).await.unwrap();
    assert_eq!((again.added, again.unchanged, again.revision), (0, 1, done.revision));
    let newer = String::from_utf8(file).unwrap().replace("SUMMARY:Exam", "SEQUENCE:9\r\nSUMMARY:Moved exam");
    assert_eq!(calendar.import_ics(&personal, newer.as_bytes()).await.unwrap().updated, 1);
    assert!(matches!(calendar.import_ics(&personal, b"PK\x03\x04").await, Err(Error::Invalid(_))));

    // A hidden calendar shows nothing unless it is asked for.
    let (from, to) = (midnight("2027-01-01"), midnight("2027-02-01"));
    let hide = CalendarChanges { hidden: Some(true), ..CalendarChanges::default() };
    calendar.update_calendar(&study, &hide).await.unwrap();
    let shown = calendar.get_instances(from, to, &[]).await.unwrap().0;
    assert_eq!(shown.iter().filter(|i| !i.read_only).count(), 1);
    assert_eq!(calendar.get_instances(from, to, &[&study, &personal]).await.unwrap().0.len(), 2);
    let gone = calendar.delete_calendar(&study).await.unwrap();
    assert!(matches!(calendar.delete_calendar(&personal).await, Err(Error::Invalid(_))));
    calendar.undo(gone).await.unwrap();
    assert_eq!(calendar.get_event(&id, "").await.unwrap().title, "Exam, final; کتاب");
    assert_eq!(calendar.search("moved EXAM", 10).await.unwrap().len(), 1);
}

/// A start a few seconds from now, so that a reminder at the start is near.
fn soon(seconds: i64) -> String {
    let at = Timestamp::now() + SignedDuration::from_secs(seconds);
    let zone = jiff::tz::TimeZone::get("Asia/Karachi").unwrap();
    format!("{}[Asia/Karachi]", zone.to_datetime(at).strftime("%Y-%m-%dT%H:%M:%S"))
}

#[tokio::test(flavor = "multi_thread")]
async fn reminders_arrive_without_any_app() {
    let mut world = World::new().await;
    let calendar = world.allowed("full").await;
    let mut fired = calendar.receive_reminder_fired().await.unwrap();
    let mut soon_event = event("Call <Ali>", &soon(2));
    soon_event.reminders = Some(vec![0]);
    soon_event.place = Some("A & B".into());
    let (id, _) = calendar.create_event("", &soon_event).await.unwrap();
    let shown = world.shown(1).await.remove(0);
    assert_eq!(shown.title, "Call <Ali>");
    assert!(shown.body.starts_with("Today at ") && shown.body.ends_with(", A &amp; B"), "{}", shown.body);
    assert!(shown.urgent && shown.buttons.contains(&"snooze-5".to_owned()));
    let signal = tokio::time::timeout(Duration::from_secs(5), fired.next()).await.unwrap().unwrap();
    assert_eq!(signal.args().unwrap().id, id);

    // Due while the service is not running: it comes when it is back.
    let mut missed = event("While away", &soon(2));
    missed.reminders = Some(vec![0]);
    calendar.create_event("", &missed).await.unwrap();
    world.stop();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(world.desktop.shown.lock().unwrap().len(), 1);
    world.press(Some("default"));
    world.start().await;
    assert_eq!(world.shown(2).await[1].title, "While away");
    // Pressing it opened the app, and it does not come again.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(*world.app.0.lock().unwrap(), ["open 1"]);
    assert_eq!(world.desktop.shown.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_service_steps_aside_and_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new().await;
    let second = Command::new(env!("CARGO_BIN_EXE_zohara-calendar-service"))
        .env("DBUS_SESSION_BUS_ADDRESS", &world.address)
        .env("XDG_DATA_HOME", &world.folder)
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!second.success());
    let folder = world.folder.join("zohara/calendar");
    let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(folder.clone()), mode(folder.join("calendar.db"))), (0o700, 0o600));
    world.allowed("read").await;
}

/// The calendar's own programs are known by their folder and name, so this
/// asks through one: the service's binary has only itself beside it, and a
/// link to `busctl` would be resolved. A copy is not.
async fn own_call(world: &World, method: &str, arguments: &[&str]) -> String {
    let folder = PathBuf::from(env!("CARGO_BIN_EXE_zohara-calendar-service")).parent().unwrap().to_owned();
    let program = folder.join(format!("zohara-calendar-test-{}", uuid::Uuid::new_v4()));
    let path = std::env::var_os("PATH").unwrap();
    let mut found = std::env::split_paths(&path).map(|p| p.join("dbus-send"));
    std::fs::copy(found.find(|p| p.exists()).expect("dbus-send has to be installed"), &program).unwrap();
    let output = Command::new(&program)
        .env("DBUS_SESSION_BUS_ADDRESS", &world.address)
        .args(["--session", "--print-reply", "--dest=os.zohara.Calendar1", "/os/zohara/Calendar1"])
        .arg(format!("os.zohara.Calendar1.Manager.{method}"))
        .args(arguments)
        .output();
    std::fs::remove_file(&program).unwrap();
    let output = output.unwrap();
    assert!(output.status.success(), "{method}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// A location service that says the person is in London.
struct Place;

#[interface(name = "org.freedesktop.GeoClue2.Manager")]
impl Place {
    async fn get_client(&self) -> zbus::zvariant::OwnedObjectPath {
        "/client".try_into().unwrap()
    }
}

#[derive(Default)]
struct PlaceClient {
    app: String,
    level: u32,
}

#[interface(name = "org.freedesktop.GeoClue2.Client")]
impl PlaceClient {
    async fn start(&self, #[zbus(signal_emitter)] to: SignalEmitter<'_>) {
        // The real one refuses whoever does not say who they are.
        assert_eq!((self.app.as_str(), self.level), ("os.zohara.Calendar", 4));
        let path = |path: &'static str| zbus::zvariant::ObjectPath::try_from(path).unwrap();
        Self::location_updated(&to, path("/"), path("/location")).await.unwrap();
    }
    async fn stop(&self) {}
    #[zbus(property)]
    async fn desktop_id(&self) -> String {
        self.app.clone()
    }
    #[zbus(property)]
    async fn set_desktop_id(&mut self, id: String) {
        self.app = id;
    }
    #[zbus(property)]
    async fn requested_accuracy_level(&self) -> u32 {
        self.level
    }
    #[zbus(property)]
    async fn set_requested_accuracy_level(&mut self, level: u32) {
        self.level = level;
    }
    #[zbus(signal)]
    async fn location_updated(
        to: &SignalEmitter<'_>,
        old: zbus::zvariant::ObjectPath<'_>,
        new: zbus::zvariant::ObjectPath<'_>,
    ) -> zbus::Result<()>;
}

struct PlaceFound;

#[interface(name = "org.freedesktop.GeoClue2.Location")]
impl PlaceFound {
    #[zbus(property)]
    async fn latitude(&self) -> f64 {
        51.5
    }
    #[zbus(property)]
    async fn longitude(&self) -> f64 {
        -0.1
    }
}

fn titles(found: &(Vec<Instance>, bool)) -> Vec<&str> {
    found.0.iter().map(|i| i.title.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn holidays_are_there_without_asking() {
    let world = World::new().await;
    let calendar = world.allowed("full").await;
    assert_eq!(calendar.version().await.unwrap(), env!("CARGO_PKG_VERSION"));
    let all = calendar.list_calendars().await.unwrap();
    let own: Vec<_> = all.iter().filter(|c| c.read_only).map(|c| (c.name.as_str(), c.color.as_str())).collect();
    assert_eq!(own, [("Holidays in Pakistan", "#ef6f82"), ("Islamic days", "#3fae5c")]);

    let year = calendar.get_instances(midnight("2026-01-01"), midnight("2027-01-01"), &[]).await.unwrap();
    for name in ["Quaid-e-Azam Day", "Iqbal Day", "Independence Day", "Ramadan", "Eid-ul-Fitr"] {
        assert!(titles(&year).contains(&name), "{name}: {:?}", titles(&year));
    }
    let quaid = year.0.iter().find(|i| i.title == "Quaid-e-Azam Day").unwrap();
    assert!(quaid.read_only && quaid.all_day && !quaid.busy);
    assert_eq!((quaid.start.as_str(), quaid.end.as_str()), ("2026-12-25", "2026-12-26"));
    let event = calendar.get_event(&quaid.id, &quaid.occurrence).await.unwrap();
    assert_eq!((event.title.as_str(), event.notes.as_str()), ("Quaid-e-Azam Day", "Public holiday in Pakistan."));
    assert!(event.read_only);
    assert_eq!(calendar.search("ramadan", 9).await.unwrap()[0].title, "Ramadan");

    // Ramadan is there once, from its first day to its last, behind the rest.
    let ramadan: Vec<_> = year.0.iter().filter(|i| i.title == "Ramadan").collect();
    assert_eq!((ramadan.len(), ramadan[0].background, ramadan[0].start.as_str()), (1, true, "2026-02-19"));
    let eid = year.0.iter().find(|i| i.title == "Eid-ul-Fitr").unwrap();
    assert_eq!((eid.start.as_str(), eid.background), (ramadan[0].end.as_str(), false));
    // Asked in the middle of it, it says where it began.
    let middle = calendar.get_instances(midnight("2026-03-01"), midnight("2026-03-02"), &[]).await.unwrap();
    assert_eq!((titles(&middle), middle.0[0].start.as_str()), (vec!["Ramadan"], "2026-02-19"));
    // It gives a dot to its first day only.
    assert_eq!(calendar.get_days("2026-02-19", "2026-02-19").await.unwrap()[0].1, 1);
    assert_eq!(calendar.get_days("2026-02-20", "2026-03-10").await.unwrap(), []);

    // They take no time, and nobody can change them.
    assert_eq!(calendar.free_busy(midnight("2026-12-25"), midnight("2026-12-26")).await.unwrap(), []);
    let renamed = event_named("Mine");
    let (id, day) = (quaid.id.as_str(), quaid.occurrence.as_str());
    assert!(matches!(calendar.update_event(id, day, "all", 0, &renamed).await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.delete_event(id, day, "all", 0).await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.create_event("holidays", &event_named("Mine")).await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.delete_calendar("religion-islam").await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.export_ics("holidays").await, Err(Error::Invalid(_))));
    assert!(matches!(calendar.snooze_reminder(id, day, 5).await, Err(Error::Invalid(_))));
    let blue = CalendarChanges { color: Some("#4c8dff".into()), ..CalendarChanges::default() };
    assert!(matches!(calendar.update_calendar("religion-islam", &blue).await, Err(Error::Invalid(_))));

    let hide = CalendarChanges { hidden: Some(true), ..CalendarChanges::default() };
    calendar.update_calendar("holidays", &hide).await.unwrap();
    let year = calendar.get_instances(midnight("2026-01-01"), midnight("2027-01-01"), &[]).await.unwrap();
    assert!(!titles(&year).contains(&"Iqbal Day") && titles(&year).contains(&"Eid-ul-Fitr"));
    assert!(calendar.list_calendars().await.unwrap().iter().any(|c| c.id == "holidays" && c.hidden));
}

fn event_named(title: &str) -> Changes {
    event(title, "2027-01-05")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_can_show_the_calendar() {
    let world = World::new().await;
    let calendar = world.allowed("full").await;
    let first = event("Walk", &karachi("2027-01-05", "09:00"));
    let (id, _) = calendar.create_event("", &first).await.unwrap();
    calendar.create_event("", &event("Late", &karachi("2027-01-05", "23:30"))).await.unwrap();
    calendar.create_event("", &event("Trip", "2027-02-05")).await.unwrap();

    // The dots of a month. The late one goes on into the 6th.
    let days = calendar.get_days("2027-01-04", "2027-01-31").await.unwrap();
    let seen: Vec<_> = days.iter().map(|(day, count, colors)| (day.as_str(), *count, colors.len())).collect();
    // The 6th of January 2027 is also Isra and Miraj in Pakistan.
    assert_eq!(seen[0], ("2027-01-05", 2, 1), "{days:?}");
    assert_eq!(seen[1].0, "2027-01-06");
    let february = calendar.get_days("2027-02-05", "2027-02-05").await.unwrap();
    assert!(february[0].1 >= 2 && february[0].2.contains(&"#ef6f82".to_owned()), "Kashmir Day too: {february:?}");
    assert!(matches!(calendar.get_days("soon", "2027-01-31").await, Err(Error::Invalid(_))));

    let soon = event("Soon", &soon(3600));
    calendar.create_event("", &soon).await.unwrap();
    let next = calendar.get_next(200).await.unwrap();
    assert!(next.iter().any(|i| i.title == "Soon"));
    assert!(next.is_sorted_by_key(|i| i.starts_at));
    assert_eq!(calendar.get_next(1).await.unwrap().len(), 1);

    calendar.open_event(&id, "").await.unwrap();
    assert_eq!(*world.app.0.lock().unwrap(), ["open 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_country_comes_from_the_location_then_the_zone() {
    let mut world = World::new().await;
    let calendar = world.allowed("read").await;
    let names =
        |all: Vec<CalendarInfo>| -> Vec<String> { all.into_iter().filter(|c| c.read_only).map(|c| c.name).collect() };
    assert_eq!(names(calendar.list_calendars().await.unwrap())[0], "Holidays in Pakistan");
    assert!(own_call(&world, "Region", &[]).await.contains("\"zone\""));

    // The same person with a location service, which knows better.
    world.stop();
    let _place = zbus::connection::Builder::address(world.address.as_str())
        .unwrap()
        .serve_at("/org/freedesktop/GeoClue2/Manager", Place)
        .unwrap()
        .serve_at("/client", PlaceClient::default())
        .unwrap()
        .serve_at("/location", PlaceFound)
        .unwrap()
        .name("org.freedesktop.GeoClue2")
        .unwrap()
        .build()
        .await
        .unwrap();
    world.start().await;
    let expected = ["Holidays in United Kingdom", "Islamic days"];
    for _ in 0..100 {
        if names(calendar.list_calendars().await.unwrap()) == expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(names(calendar.list_calendars().await.unwrap()), expected);
    assert!(own_call(&world, "Region", &[]).await.contains("\"location\""));

    // They have flown to New York, and nobody has asked for the place yet.
    drop(_place);
    world.stop();
    world.start_in("America/New_York").await;
    assert_eq!(names(calendar.list_calendars().await.unwrap())[0], "Holidays in United States of America");
}
