//! Fetching from accounts as it really happens: both programs run on a bus of
//! their own, with stand-ins for Google, Microsoft, the browser and the
//! keyring.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};
use zohara_calendar_client::*;

type Secrets = Arc<Mutex<HashMap<String, String>>>;

struct SecretService(Secrets);
#[interface(name = "org.freedesktop.Secret.Service")]
impl SecretService {
    async fn open_session(&self, algorithm: &str, _input: Value<'_>) -> (OwnedValue, OwnedObjectPath) {
        assert_eq!(algorithm, "plain");
        (Value::from("").try_to_owned().unwrap(), OwnedObjectPath::try_from("/session").unwrap())
    }
    async fn search_items(&self, attributes: HashMap<String, String>) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let account = attributes["account"].replace('-', "_");
        let has = self.0.lock().unwrap().contains_key(&account);
        (has.then(|| format!("/item/{account}").try_into().unwrap()).into_iter().collect(), Vec::new())
    }
    async fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        (objects, "/".try_into().unwrap())
    }
    async fn read_alias(&self, _name: &str) -> OwnedObjectPath {
        "/collection".try_into().unwrap()
    }
}

struct Collection(Secrets);
#[interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        replace: bool,
        #[zbus(connection)] bus: &Connection,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        assert!(replace);
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"].try_clone().unwrap();
        let attributes: HashMap<String, String> = attributes.try_into().unwrap();
        let account = attributes["account"].replace('-', "_");
        self.0.lock().unwrap().insert(account.clone(), String::from_utf8(secret.2).unwrap());
        let path: OwnedObjectPath = format!("/item/{account}").try_into().unwrap();
        let _ = bus.object_server().at(path.clone(), Item(self.0.clone(), account)).await;
        (path, "/".try_into().unwrap())
    }
    #[zbus(property)]
    async fn locked(&self) -> bool {
        false
    }
}

struct Item(Secrets, String);
#[interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    async fn get_secret(&self, session: ObjectPath<'_>) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
        let secret = self.0.lock().unwrap()[&self.1].clone();
        (session.into(), Vec::new(), secret.into_bytes(), "text/plain".into())
    }
    async fn delete(&self) -> OwnedObjectPath {
        self.0.lock().unwrap().remove(&self.1);
        "/".try_into().unwrap()
    }
}

/// Says yes to every question.
struct Desktop;
#[interface(name = "org.freedesktop.Notifications")]
impl Desktop {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        _app: &str,
        _replaces: u32,
        _icon: &str,
        _summary: &str,
        _body: &str,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _timeout: i32,
        #[zbus(connection)] bus: &Connection,
    ) -> u32 {
        let bus = bus.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let to = zbus::object_server::SignalEmitter::new(&bus, "/org/freedesktop/Notifications").unwrap();
            Desktop::action_invoked(&to, 1, "allow").await.unwrap();
        });
        1
    }
    async fn close_notification(&self, _id: u32) {}
    #[zbus(signal)]
    async fn action_invoked(emitter: &zbus::object_server::SignalEmitter<'_>, id: u32, key: &str) -> zbus::Result<()>;
}

/// What the stand-in for the internet knows and was asked.
#[derive(Default)]
struct Net {
    /// From the last page that was opened.
    challenge: String,
    scope: String,
    /// Answers by the path they are for, without what follows the `?`.
    answers: HashMap<String, Json>,
    asked: Vec<String>,
    /// Only the newest lasting sign-in works, as at Microsoft.
    lasting: String,
    passes: u32,
    /// Passes up to this one no longer work.
    ended: u32,
    signed_out: bool,
}

type Shared = Arc<Mutex<Net>>;

fn field(query: &str, name: &str) -> Option<String> {
    let mut all = query.split('&').filter_map(|one| one.split_once('='));
    let value = all.find(|(key, _)| *key == name)?.1.replace('+', " ");
    let mut out = Vec::new();
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let code = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&code).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

fn hash(verifier: &str) -> String {
    // The same as in the program, but made by another hand.
    let mut bits = String::new();
    for byte in Sha256::digest(verifier) {
        bits.push_str(&format!("{byte:08b}"));
    }
    while !bits.len().is_multiple_of(6) {
        bits.push('0');
    }
    let letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let of = |six: &[u8]| usize::from_str_radix(std::str::from_utf8(six).unwrap(), 2).unwrap();
    bits.as_bytes().chunks(6).map(|six| letters.as_bytes()[of(six)] as char).collect()
}

/// The status and the answer. `wait` in it becomes the `Retry-After` header.
fn reply(net: &Shared, head: &str, body: &str) -> (u16, Json) {
    let mut net = net.lock().unwrap();
    let line = head.lines().next().unwrap();
    let path = line.split(' ').nth(1).unwrap();
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    if line.starts_with("POST") {
        if path.ends_with("/revoke") {
            net.signed_out = true;
            return (200, json!({}));
        }
        assert!(field(body, "client_id").unwrap().starts_with("id-of-"), "{body}");
        let google = path.contains("google");
        assert_eq!(field(body, "client_secret").as_deref(), google.then_some("not-so-secret"));
        let fits = match field(body, "grant_type").unwrap().as_str() {
            "authorization_code" => {
                net.signed_out = false;
                field(body, "code").unwrap() == "the code"
                    && hash(&field(body, "code_verifier").unwrap()) == net.challenge
            }
            _ => !net.signed_out && field(body, "refresh_token").unwrap() == net.lasting,
        };
        if !fits {
            return (400, json!({ "error": "invalid_grant" }));
        }
        net.passes += 1;
        net.lasting = format!("lasting-{}", net.passes);
        return (
            200,
            json!({ "access_token": format!("pass-{}", net.passes), "refresh_token": net.lasting, "expires_in": 3600, "scope": net.scope }),
        );
    }
    let pass = head
        .lines()
        .find_map(|line| line.to_lowercase().strip_prefix("authorization: bearer pass-").map(str::to_owned));
    let pass: u32 = pass.and_then(|pass| pass.trim().parse().ok()).unwrap_or(0);
    if pass <= net.ended || net.signed_out {
        return (401, json!({ "error": { "message": "no" } }));
    }
    net.asked.push(format!("{path}?{query}"));
    // An answer for exactly this comes before one for the path alone.
    let page = ["pageToken", "syncToken", "skip"].iter().find_map(|name| field(query, name));
    let exact = page.map(|page| format!("{path}#{page}")).unwrap_or_else(|| path.to_owned());
    match net.answers.get(&exact) {
        Some(answer) => match answer["code"].as_u64() {
            Some(code) => {
                let reason = answer["reason"].as_str().unwrap_or("");
                (code as u16, json!({ "error": { "message": "planned", "code": reason }, "wait": answer["wait"] }))
            }
            None => (200, answer.clone()),
        },
        None => (404, json!({ "error": { "message": format!("nothing at {exact}") } })),
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let (mut all, mut part) = (Vec::new(), [0; 8192]);
    loop {
        let count = stream.read(&mut part).await.ok()?;
        if count == 0 {
            return None;
        }
        all.extend_from_slice(&part[..count]);
        let text = String::from_utf8_lossy(&all).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length =
                head.lines().find_map(|line| line.to_lowercase().strip_prefix("content-length: ")?.parse().ok());
            let chunked = head.to_lowercase().contains("transfer-encoding: chunked");
            if !chunked && body.len() >= length.unwrap_or(0) {
                return Some((head.to_owned(), body.to_owned()));
            }
            if chunked && body.ends_with("0\r\n\r\n") {
                return Some((head.to_owned(), body.lines().nth(1).unwrap_or("").to_owned()));
            }
        }
    }
}

async fn internet(net: Shared) -> String {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", port.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = port.accept().await.unwrap();
            let net = net.clone();
            tokio::spawn(async move {
                let Some((head, body)) = read_request(&mut stream).await else { return };
                let (status, json) = reply(&net, &head, &body);
                let wait = json["wait"].as_str().map(|wait| format!("Retry-After: {wait}\r\n")).unwrap_or_default();
                let json = json.to_string();
                let head =
                    format!("HTTP/1.1 {status} x\r\n{wait}Content-Length: {}\r\nConnection: close\r\n\r\n", json.len());
                stream.write_all((head + &json).as_bytes()).await.unwrap();
            });
        }
    });
    address
}

struct World {
    children: Vec<Child>,
    address: String,
    folder: PathBuf,
    net: Shared,
    secrets: Secrets,
    base: String,
    /// What is a minute for the program, in milliseconds.
    soon: u32,
    /// Between two looks that nobody asked for, in milliseconds.
    pace: u32,
    _others: Vec<Connection>,
}

fn programs() -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_BIN_EXE_zohara-calendar-sync")).parent().unwrap().to_owned();
    assert!(folder.join("zohara-calendar-service").exists(), "build the whole workspace first");
    folder
}

impl World {
    async fn new(keyring: bool) -> Self {
        let folder = std::env::temp_dir().join(format!("zohara-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        // Not the usual settings, which would start this computer's keyring.
        let settings = folder.join("bus.conf");
        let policy = "<allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/>";
        let text = format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><policy context=\"default\">{policy}</policy></busconfig>",
            folder.display()
        );
        std::fs::write(&settings, text).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", settings.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon has to be installed");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let net = Shared::default();
        let base = internet(net.clone()).await;
        let mut world = World {
            children: vec![daemon],
            address: address.trim().to_owned(),
            folder,
            net,
            secrets: Secrets::default(),
            base,
            soon: 0,
            pace: 22_000,
            _others: Vec::new(),
        };
        let bus = world.bus().await;
        bus.object_server().at("/org/freedesktop/Notifications", Desktop).await.unwrap();
        bus.request_name("org.freedesktop.Notifications").await.unwrap();
        world._others.push(bus);
        if keyring {
            let bus = world.bus().await;
            let server = bus.object_server();
            server.at("/org/freedesktop/secrets", SecretService(world.secrets.clone())).await.unwrap();
            server.at("/collection", Collection(world.secrets.clone())).await.unwrap();
            bus.request_name("org.freedesktop.secrets").await.unwrap();
            world._others.push(bus);
        }
        world.start("zohara-calendar-service", "os.zohara.Calendar1").await;
        world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
        world
    }

    async fn bus(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str()).unwrap().build().await.unwrap()
    }

    async fn start(&mut self, program: &str, name: &str) {
        let child = Command::new(programs().join(program))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .env("XDG_DATA_HOME", self.folder.join("data"))
            .env("XDG_CACHE_HOME", self.folder.join("cache"))
            .env("TZ", "Asia/Karachi")
            .env("ZOHARA_CALENDAR_STAND_IN", &self.base)
            .env("ZOHARA_CALENDAR_SOON_MS", self.soon.to_string())
            .env("ZOHARA_CALENDAR_PACE_MS", self.pace.to_string())
            .env("GOOGLE_CLIENT_ID", "id-of-google")
            .env("GOOGLE_CLIENT_SECRET", "not-so-secret")
            .env("MICROSOFT_CLIENT_ID", "id-of-microsoft")
            .spawn()
            .unwrap();
        self.children.push(child);
        let bus = self.bus().await;
        let proxy = zbus::fdo::DBusProxy::new(&bus).await.unwrap();
        for _ in 0..200 {
            if proxy.name_has_owner(name.try_into().unwrap()).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{program} did not start");
    }

    fn stop(&mut self, at: usize) {
        let mut child = self.children.remove(at);
        Command::new("kill").arg(child.id().to_string()).status().unwrap();
        assert!(child.wait().unwrap().success());
    }

    /// Calls something as one of the calendar's own programs.
    async fn own(&self, name: &str, method: &str, arguments: &[&str]) -> Result<String, String> {
        let program = programs().join(format!("zohara-calendar-test-{}", uuid::Uuid::new_v4()));
        let path = std::env::var_os("PATH").unwrap();
        let mut found = std::env::split_paths(&path).map(|p| p.join("dbus-send"));
        std::fs::copy(found.find(|p| p.exists()).expect("dbus-send has to be installed"), &program).unwrap();
        let object =
            if name == "os.zohara.CalendarSync1" { "/os/zohara/CalendarSync1" } else { "/os/zohara/Calendar1" };
        let interface = if name == "os.zohara.CalendarSync1" { name } else { "os.zohara.Calendar1.Manager" };
        let mut command = Command::new(&program);
        command
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .args(["--session", "--print-reply=literal", "--reply-timeout=60000", &format!("--dest={name}"), object])
            .arg(format!("{interface}.{method}"))
            .args(arguments);
        // Another test that starts a program at this moment holds the new file
        // open for an instant, and what is open cannot be run.
        let run = move || loop {
            match command.output() {
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                done => return done.unwrap(),
            }
        };
        let output = tokio::task::spawn_blocking(run).await.unwrap();
        std::fs::remove_file(&program).unwrap();
        if output.status.success() {
            Ok(String::from_utf8(output.stdout).unwrap())
        } else {
            Err(String::from_utf8(output.stderr).unwrap())
        }
    }

    async fn sync(&self, method: &str, arguments: &[&str]) -> Result<String, String> {
        self.own("os.zohara.CalendarSync1", method, arguments).await
    }

    /// Does what the person and the browser do.
    async fn sign_in(&self, provider: &str, granted: Option<&str>) -> (String, String) {
        let proxy = Sync1Proxy::new(&self.bus().await).await.unwrap();
        let mut ended = proxy.receive_sign_in_ended().await.unwrap();
        let page = self.sync("Connect", &[&format!("string:{provider}")]).await.unwrap();
        let query = page.trim().split_once('?').unwrap().1;
        let get = |name: &str| field(query, name).unwrap();
        assert_eq!((get("client_id"), get("response_type")), (format!("id-of-{provider}"), "code".to_owned()));
        assert_eq!(get("code_challenge_method"), "S256");
        {
            let mut net = self.net.lock().unwrap();
            net.challenge = get("code_challenge");
            net.scope = granted.map_or(get("scope"), str::to_owned);
        }
        let back = get("redirect_uri");
        let host = back.strip_prefix("http://").unwrap().to_owned();
        assert!(host.starts_with(if provider == "google" { "127.0.0.1:" } else { "localhost:" }), "{host}");
        // Somebody else on this computer who does not know the secret number.
        let no = browse(&host, "/?code=evil&state=guess").await;
        assert!(no.starts_with("HTTP/1.1 404"));
        let yes = browse(&host, &format!("/?state={}&code=the%20code", get("state"))).await;
        assert!(yes.contains("You are signed in"), "{yes}");
        let ended = tokio::time::timeout(Duration::from_secs(20), ended.next()).await.unwrap().unwrap();
        let ended = ended.args().unwrap();
        (ended.account.clone(), ended.problem.clone())
    }

    async fn calendar(&self) -> Calendar1Proxy<'static> {
        let calendar = Calendar1Proxy::new(&self.bus().await).await.unwrap();
        calendar.request_access("full").await.unwrap();
        calendar
    }

    fn answer(&self, path: &str, answer: Json) {
        self.net.lock().unwrap().answers.insert(path.into(), answer);
    }
}

async fn browse(host: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(host).await.unwrap();
    stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).await.unwrap();
    let mut page = String::new();
    stream.read_to_string(&mut page).await.unwrap();
    page
}

impl Drop for World {
    fn drop(&mut self) {
        for child in self.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Seconds since 1970 around January 2027.
const JANUARY: (i64, i64) = (1_798_700_000, 1_801_500_000);

/// What the connected calendars show, as "05 16:00 Title".
async fn shown(calendar: &Calendar1Proxy<'_>) -> Vec<String> {
    let calendars = calendar.list_calendars().await.unwrap();
    let copies: Vec<&str> = calendars.iter().filter(|c| !c.account.is_empty()).map(|c| c.id.as_str()).collect();
    if copies.is_empty() {
        return Vec::new();
    }
    let found = calendar.get_instances(JANUARY.0, JANUARY.1, &copies).await.unwrap().0;
    assert!(found.iter().all(|instance| instance.read_only));
    let zone = jiff::tz::TimeZone::get("Asia/Karachi").unwrap();
    let at =
        |seconds| zone.to_datetime(jiff::Timestamp::from_second(seconds).unwrap()).strftime("%d %H:%M").to_string();
    found.iter().map(|i| format!("{} {}", at(i.starts_at), i.title)).collect()
}

/// Waits for the next round, which comes by itself after signing in.
async fn until(calendar: &Calendar1Proxy<'_>, wanted: &[&str]) {
    let mut last = Vec::new();
    for _ in 0..200 {
        last = shown(calendar).await;
        if last == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("shows {last:?} and not {wanted:?}");
}

fn google_event(id: &str, title: &str, start: &str, end: &str) -> Json {
    json!({ "id": id, "status": "confirmed", "summary": title,
        "start": { "dateTime": start, "timeZone": "Asia/Karachi" }, "end": { "dateTime": end, "timeZone": "Asia/Karachi" } })
}

const GOOGLE: &str = "/www.googleapis.com/calendar/v3";

#[tokio::test(flavor = "multi_thread")]
async fn google_from_the_first_sign_in_to_the_last_trace() {
    let mut world = World::new(true).await;
    let calendar = world.calendar().await;
    assert_eq!(world.sync("ListProviders", &[]).await.unwrap().split_whitespace().last(), Some("]"));

    // A calendar on a second page, one that is hidden there, and holidays.
    let one = |id: &str, name: &str, more: Json| {
        let mut one = json!({ "id": id, "summary": name, "backgroundColor": "#9fe1e7", "selected": true });
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        one
    };
    let list = format!("{GOOGLE}/users/me/calendarList");
    let mine = one("sara@gmail.com", "Sara", json!({ "primary": true }));
    world.answer(&list, json!({ "items": [mine], "nextPageToken": "two" }));
    let holidays = one("en.pk#holiday@group.v.calendar.google.com", "Holidays in Pakistan", json!({}));
    let family = one("family@group.calendar.google.com", "Family", json!({ "selected": false }));
    world.answer(&format!("{list}#two"), json!({ "items": [holidays, family] }));
    let events = format!("{GOOGLE}/calendars/sara%40gmail.com/events");
    let mut class = google_event("s", "Class", "2027-01-05T16:00:00+05:00", "2027-01-05T17:00:00+05:00");
    class["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=3"]);
    let dentist = google_event("d", "Dentist", "2027-01-06T10:00:00+05:00", "2027-01-06T11:00:00+05:00");
    world.answer(&events, json!({ "items": [class], "nextPageToken": "more" }));
    world.answer(&format!("{events}#more"), json!({ "items": [dentist], "nextSyncToken": "t1" }));
    let nothing = json!({ "items": [], "nextSyncToken": "e" });
    for other in ["en.pk%23holiday%40group.v.calendar.google.com", "family%40group.calendar.google.com"] {
        world.answer(&format!("{GOOGLE}/calendars/{other}/events"), nothing.clone());
        world.answer(&format!("{GOOGLE}/calendars/{other}/events#e"), nothing.clone());
    }

    let (account, problem) = world.sign_in("google", None).await;
    assert_eq!(problem, "");
    until(&calendar, &["05 16:00 Class", "06 10:00 Dentist", "12 16:00 Class", "19 16:00 Class"]).await;
    let calendars = calendar.list_calendars().await.unwrap();
    let hidden: Vec<bool> = calendars.iter().filter(|c| c.account == "sara@gmail.com").map(|c| c.hidden).collect();
    assert_eq!(hidden, [false, true, true]);

    // The sign-in is in the keyring and nowhere else, nor is any pass.
    assert_eq!(world.secrets.lock().unwrap().values().collect::<Vec<_>>(), ["lasting-1"]);
    let mut files = vec![world.folder.clone()];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(path).unwrap().map(|entry| entry.unwrap().path()));
        } else if path.is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(!text.contains("lasting-") && !text.contains("pass-1"), "{}", path.display());
        }
    }

    // Afterwards only what is new: a day moved, an event gone.
    let mut moved = google_event("s_2", "Class", "2027-01-13T18:00:00+05:00", "2027-01-13T19:00:00+05:00");
    moved["recurringEventId"] = json!("s");
    moved["originalStartTime"] = json!({ "dateTime": "2027-01-12T16:00:00+05:00", "timeZone": "Asia/Karachi" });
    let changes = json!({ "items": [moved, { "id": "d", "status": "cancelled" }], "nextSyncToken": "t2" });
    world.answer(&format!("{events}#t1"), changes);
    world.sync("Refresh", &[]).await.unwrap();
    assert_eq!(shown(&calendar).await, ["05 16:00 Class", "13 18:00 Class", "19 16:00 Class"]);
    // Nothing of this is a change of the person's, to be undone.
    assert!(calendar.list_changes(100).await.unwrap().iter().all(|change| !change.what.contains("Class")));
    assert!(calendar.list_deleted().await.unwrap().is_empty());

    // It remembers across a restart, and gets a new pass by itself.
    world.stop(2);
    world.answer(&format!("{events}#t2"), json!({ "items": [], "nextSyncToken": "t3" }));
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    world.sync("Refresh", &[]).await.unwrap();
    assert_eq!(shown(&calendar).await.len(), 3);
    assert_eq!(world.secrets.lock().unwrap().values().collect::<Vec<_>>(), ["lasting-2"]);

    // Google forgets where we were, so everything is read again.
    world.answer(&format!("{events}#t3"), json!({ "code": 410 }));
    let lunch = google_event("l", "Lunch", "2027-01-07T13:00:00+05:00", "2027-01-07T14:00:00+05:00");
    world.answer(&events, json!({ "items": [lunch], "nextSyncToken": "t4" }));
    world.sync("Refresh", &[]).await.unwrap();
    assert_eq!(shown(&calendar).await, ["07 13:00 Lunch"]);

    // Busy for a while: what is there stays.
    world.answer(&format!("{events}#t4"), json!({ "code": 503 }));
    world.sync("Refresh", &[]).await.unwrap();
    assert_eq!(shown(&calendar).await, ["07 13:00 Lunch"]);
    assert!(world.sync("ListAccounts", &[]).await.unwrap().contains("busy"));
    world.answer(&format!("{events}#t4"), json!({ "items": [], "nextSyncToken": "t4" }));

    // A pass that ends early is replaced without a word.
    {
        let mut net = world.net.lock().unwrap();
        net.ended = net.passes;
    }
    world.sync("Refresh", &[]).await.unwrap();
    assert!(!world.sync("ListAccounts", &[]).await.unwrap().contains("busy"));

    // Ended from Google's side, the person has to know, and sign in again.
    world.net.lock().unwrap().signed_out = true;
    world.sync("Refresh", &[]).await.unwrap();
    assert!(world.sync("ListAccounts", &[]).await.unwrap().contains("sign-in"));
    assert_eq!(shown(&calendar).await, ["07 13:00 Lunch"]);
    assert_eq!(world.sign_in("google", None).await, (account.clone(), String::new()));
    world.sync("Refresh", &[]).await.unwrap();
    assert!(!world.sync("ListAccounts", &[]).await.unwrap().contains("sign-in"));

    // Disconnected, there is nothing left here, and Google was told.
    world.sync("Disconnect", &[&format!("string:{account}")]).await.unwrap();
    assert!(world.net.lock().unwrap().signed_out);
    assert!(world.secrets.lock().unwrap().is_empty());
    assert!(calendar.list_calendars().await.unwrap().iter().all(|c| c.account.is_empty()));
    assert_eq!(std::fs::read_dir(world.folder.join("cache/zohara/calendar")).unwrap().count(), 0);
    assert!(
        !std::fs::read_to_string(world.folder.join("data/zohara/calendar/accounts.json")).unwrap().contains("sara")
    );
    assert!(world.sync("Disconnect", &[&format!("string:{account}")]).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn outlook_and_what_can_go_wrong() {
    let mut world = World::new(true).await;
    let calendar = world.calendar().await;
    let own = json!({ "id": "A=", "name": "Calendar", "color": "auto", "hexColor": "", "isDefaultCalendar": true, "canEdit": true,
        "owner": { "name": "Sara", "address": "sara@outlook.com" } });
    world.answer(GRAPH, json!({ "value": [own] }));
    let day = |id: &str, title: &str, day: &str, hour: u8| {
        json!({ "id": id, "type": "singleInstance", "subject": title, "originalStartTimeZone": "Pakistan Standard Time",
            "start": { "dateTime": format!("{day}T{hour:02}:00:00.0000000"), "timeZone": "UTC" },
            "end": { "dateTime": format!("{day}T{:02}:30:00.0000000", hour), "timeZone": "UTC" } })
    };
    let view = format!("{GRAPH}/A%3D/calendarView");
    let next = format!("{}{view}?skip=2", world.base);
    world.answer(&view, json!({ "value": [day("1", "Meeting", "2027-01-05", 4)], "@odata.nextLink": next }));
    world.answer(&format!("{view}#2"), json!({ "value": [day("2", "Review", "2027-01-06", 4)] }));

    // Without the one permission that matters there is nothing to fetch.
    let (_, problem) = world.sign_in("microsoft", Some("openid profile")).await;
    assert!(problem.contains("leave every box ticked"), "{problem}");
    assert!(world.secrets.lock().unwrap().is_empty());

    let (account, problem) = world.sign_in("microsoft", None).await;
    assert_eq!(problem, "");
    until(&calendar, &["05 09:00 Meeting", "06 09:00 Review"]).await;
    {
        let net = world.net.lock().unwrap();
        let asked = net.asked.iter().find(|asked| asked.contains("calendarView?startDateTime")).unwrap();
        assert!(asked.contains("subject") && !asked.contains("attendees"), "{asked}");
    }

    // The calendar service starts with an empty folder, and gets it all again.
    world.stop(1);
    std::fs::remove_file(world.folder.join("data/zohara/calendar/calendar.db")).unwrap();
    world.start("zohara-calendar-service", "os.zohara.Calendar1").await;
    let calendar = world.calendar().await;
    until(&calendar, &["05 09:00 Meeting", "06 09:00 Review"]).await;

    // Strangers get nowhere, not even to the list of accounts.
    let stranger = Sync1Proxy::new(&world.bus().await).await.unwrap();
    assert!(matches!(stranger.list_accounts().await, Err(Error::AccessDenied(_))));
    assert!(matches!(stranger.connect("google").await, Err(Error::AccessDenied(_))));
    assert!(matches!(stranger.disconnect(&account).await, Err(Error::AccessDenied(_))));
    let manager = ManagerProxy::new(&world.bus().await).await.unwrap();
    assert!(matches!(manager.remove_account(&account).await, Err(Error::AccessDenied(_))));

    // Stopped by the person: the page no longer answers.
    let mut ended = stranger.receive_sign_in_ended().await.unwrap();
    let page = world.sync("Connect", &["string:microsoft"]).await.unwrap();
    world.sync("Cancel", &[]).await.unwrap();
    let said = ended.next().await.unwrap();
    assert_eq!((said.args().unwrap().account.as_str(), said.args().unwrap().problem.as_str()), ("", ""));
    let back = field(page.trim().split_once('?').unwrap().1, "redirect_uri").unwrap();
    assert!(TcpStream::connect(back.strip_prefix("http://").unwrap()).await.is_err());

    world.sync("Disconnect", &[&format!("string:{account}")]).await.unwrap();
    assert!(world.secrets.lock().unwrap().is_empty() && shown(&calendar).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_keyring_no_account() {
    let world = World::new(false).await;
    let list = format!("{GOOGLE}/users/me/calendarList");
    world.answer(&list, json!({ "items": [{ "id": "sara@gmail.com", "summary": "Sara", "primary": true }] }));
    let (account, problem) = world.sign_in("google", None).await;
    assert_eq!(account, "");
    assert!(problem.contains("no keyring"), "{problem}");
    assert!(!world.folder.join("data/zohara/calendar/accounts.json").exists());
}

const GRAPH: &str = "/graph.microsoft.com/v1.0/me/calendars";

impl World {
    fn asked(&self) -> usize {
        self.net.lock().unwrap().asked.len()
    }

    /// What was asked since then, without what follows the `?`.
    fn asked_since(&self, at: usize) -> Vec<String> {
        let net = self.net.lock().unwrap();
        net.asked[at..].iter().map(|one| one.split('?').next().unwrap().to_owned()).collect()
    }

    /// Outlook says what is new since `at`, and to go on from `then`.
    fn news(&self, calendar: &str, at: &str, then: &str, news: Json) {
        let path = format!("{GRAPH}/{calendar}/calendarView/delta");
        let link = format!("{}{path}?skip={then}", self.base);
        let key = if at.is_empty() { path } else { format!("{path}#{at}") };
        self.answer(&key, json!({ "value": news, "@odata.deltaLink": link }));
    }

    async fn rested(&self, wanted: usize) {
        for _ in 0..200 {
            if self.sync("ListAccounts", &[]).await.unwrap().contains("ok") && self.asked() == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("asked {} and not {wanted}: {:?}", self.asked(), self.asked_since(0));
    }
}

/// The person presses the button all the time, and the other side is not asked
/// more often for it.
#[tokio::test(flavor = "multi_thread")]
async fn requests_are_few() {
    let mut world = World::new(true).await;
    world.stop(2);
    world.soon = 12_000;
    world.pace = 600_000;
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    let one = |id: &str| json!({ "id": id, "name": id, "isDefaultCalendar": id == "A", "owner": { "address": "sara@outlook.com" } });
    world.answer(GRAPH, json!({ "value": [one("A"), one("B"), one("C")] }));
    for id in ["A", "B", "C"] {
        world.answer(&format!("{GRAPH}/{id}/calendarView"), json!({ "value": [] }));
        world.news(id, "", "a", json!([]));
        world.news(id, "a", "a", json!([]));
    }
    assert_eq!(world.sign_in("microsoft", None).await.1, "");
    // Once for signing in, and then the list and three calendars, each with
    // the place to go on from.
    let first = 1 + 1 + 3 * 2;
    world.rested(first).await;

    // Three times in a minute it looks at everything, and then it says no,
    // also after the program has started again.
    for _ in 0..3 {
        assert!(world.sync("Refresh", &[]).await.unwrap().contains("uint32 0"));
    }
    let last = std::time::Instant::now();
    assert_eq!(world.asked(), first + 3 * 4);
    for _ in 0..5 {
        let said = world.sync("Refresh", &[]).await.unwrap();
        assert!(said.contains("You can refresh again in") && !said.contains("uint32 0"), "{said}");
    }
    assert_eq!(world.asked(), first + 3 * 4);
    world.stop(2);
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    assert!(world.sync("Refresh", &[]).await.unwrap().contains("You can refresh again in"));

    // Too much at the first calendar: the other two are left alone, and so is
    // everything until the time is over that Microsoft asked for.
    tokio::time::sleep(Duration::from_secs(13).saturating_sub(last.elapsed())).await;
    let before = world.asked();
    world.answer(&format!("{GRAPH}/A/calendarView"), json!({ "code": 429, "wait": "14" }));
    assert!(world.sync("Refresh", &[]).await.unwrap().contains("too many requests"));
    let busy = std::time::Instant::now();
    assert_eq!(world.asked(), before + 2);
    assert!(world.sync("ListAccounts", &[]).await.unwrap().contains("busy"));
    world.answer(&format!("{GRAPH}/A/calendarView"), json!({ "value": [] }));
    world.stop(2);
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    while busy.elapsed() < Duration::from_millis(13_500) {
        assert!(world.sync("Refresh", &[]).await.unwrap().contains("Too many requests. Try again in"));
        assert_eq!(world.asked(), before + 2);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // At most a third longer than asked, and then it goes on by itself.
    for _ in 0..200 {
        if world.asked() == before + 2 + 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(world.asked(), before + 2 + 4);

    // Google says the same thing with another number.
    let list = format!("{GOOGLE}/users/me/calendarList");
    world.answer(&list, json!({ "code": 403, "reason": "rateLimitExceeded" }));
    assert!(world.sign_in("google", None).await.1.contains("too many requests"));
}

/// Without anybody pressing anything, a change is there soon, and one small
/// request is all that a calendar costs while there is none.
#[tokio::test(flavor = "multi_thread")]
async fn changes_come_by_themselves() {
    let mut world = World::new(true).await;
    world.stop(2);
    world.pace = 300;
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    let calendar = world.calendar().await;
    let one = |id: &str, more: Json| {
        let mut one =
            json!({ "id": id, "name": id, "isDefaultCalendar": id == "A", "owner": { "address": "sara@outlook.com" } });
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        one
    };
    // The second is hidden, and the third cannot tell what has changed.
    let holidays = one("Holidays", json!({ "canEdit": false }));
    world.answer(GRAPH, json!({ "value": [one("A", json!({})), holidays, one("C", json!({}))] }));
    let event = |title: &str, hour: u8| {
        json!({ "id": title, "type": "singleInstance", "subject": title,
            "start": { "dateTime": format!("2027-01-05T{hour:02}:00:00.0000000") },
            "end": { "dateTime": format!("2027-01-05T{hour:02}:30:00.0000000") } })
    };
    let view = |id: &str| format!("{GRAPH}/{id}/calendarView");
    world.answer(&view("A"), json!({ "value": [event("Meeting", 4)] }));
    world.answer(&view("Holidays"), json!({ "value": [] }));
    world.answer(&view("C"), json!({ "value": [event("Club", 5)] }));
    for id in ["A", "Holidays"] {
        world.news(id, "", "a", json!([{ "id": "Meeting" }]));
        world.news(id, "a", "a", json!([]));
    }
    assert_eq!(world.sign_in("microsoft", None).await.1, "");
    until(&calendar, &["05 09:00 Meeting", "05 10:00 Club"]).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let quiet = world.asked();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let asked = world.asked_since(quiet);
    let small = format!("{}/delta", view("A"));
    assert!((3..=8).contains(&asked.len()) && asked.iter().all(|one| *one == small), "{asked:?}");

    // Something changes. If it cannot be read at first, it is not forgotten.
    world.answer(&view("A"), json!({ "code": 500 }));
    world.news("A", "b", "b", json!([]));
    world.news("A", "a", "b", json!([{ "id": "Meeting" }]));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(world.sync("ListAccounts", &[]).await.unwrap().contains("busy"));
    world.answer(&view("A"), json!({ "value": [event("Meeting, later", 7)] }));
    until(&calendar, &["05 10:00 Club", "05 12:00 Meeting, later"]).await;
    assert!(!world.sync("ListAccounts", &[]).await.unwrap().contains("busy"));

    // Shown from now on, so it is looked at as well.
    let calendars = calendar.list_calendars().await.unwrap();
    let hidden = calendars.iter().find(|calendar| calendar.name == "Holidays").unwrap();
    assert!(hidden.hidden);
    let show = CalendarChanges { hidden: Some(false), ..CalendarChanges::default() };
    calendar.update_calendar(&hidden.id, &show).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let shown = world.asked();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(world.asked_since(shown).contains(&format!("{}/delta", view("Holidays"))));

    // Microsoft has forgotten where we were: everything is read again.
    world.answer(&format!("{small}#b"), json!({ "code": 410 }));
    world.answer(&view("A"), json!({ "value": [] }));
    until(&calendar, &["05 10:00 Club"]).await;
}

/// With GNOME's keyring instead of a stand-in.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs gnome-keyring-daemon"]
async fn a_real_keyring() {
    let mut world = World::new(false).await;
    let home = world.folder.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut keyring = Command::new("gnome-keyring-daemon")
        .args(["--unlock", "--foreground", "--components=secrets"])
        .env("DBUS_SESSION_BUS_ADDRESS", &world.address)
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut keyring.stdin.take().unwrap(), b"a password").unwrap();
    world.children.push(keyring);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let calendar = world.calendar().await;
    let owner = json!({ "address": "sara@outlook.com" });
    let one = json!({ "id": "A", "name": "Calendar", "isDefaultCalendar": true, "canEdit": true, "owner": owner });
    world.answer(GRAPH, json!({ "value": [one] }));
    let event = json!({ "id": "1", "type": "singleInstance", "subject": "Meeting", "isAllDay": true,
        "start": { "dateTime": "2027-01-05T00:00:00.0000000" }, "end": { "dateTime": "2027-01-06T00:00:00.0000000" } });
    world.answer(&format!("{GRAPH}/A/calendarView"), json!({ "value": [event] }));
    let (account, problem) = world.sign_in("microsoft", None).await;
    assert_eq!(problem, "");
    until(&calendar, &["05 00:00 Meeting"]).await;
    // A new process has only what the keyring gives it.
    world.stop(2);
    world.start("zohara-calendar-sync", "os.zohara.CalendarSync1").await;
    world.sync("Refresh", &[]).await.unwrap();
    let list = world.sync("ListAccounts", &[]).await.unwrap();
    assert!(!list.contains("sign-in") && !list.contains("keyring"), "{list}");
    assert_eq!(world.net.lock().unwrap().passes, 2);
    world.sync("Disconnect", &[&format!("string:{account}")]).await.unwrap();
    assert!(shown(&calendar).await.is_empty());
}
