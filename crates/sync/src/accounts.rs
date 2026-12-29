//! The connected accounts, and fetching their events now and then.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use zbus::Connection;
use zohara_calendar_client::{self as wire, Error, ManagerProxy, RemoteCalendar};

use crate::google::{self, Known};
use crate::keyring::Keyring;
use crate::microsoft::{self, Link};
use crate::provider::{Found, Provider};
use crate::sign_in::{Pass, SignedIn, away, renew, revoke};
use crate::web::{Result, Trouble};

/// Between two looks at an account while the calendar's window is open, and
/// while it is closed: two or three times a minute. Each look asks only for
/// what has changed, in the calendars that are shown.
const OPEN: Duration = Duration::from_secs(22);
const CLOSED: Duration = OPEN;
/// Between two thorough looks: which calendars there are, and all of them.
const THOROUGH: Duration = Duration::from_secs(15 * 60);
/// How often a person can have it look in a minute.
const PRESSES: usize = 3;
/// A busy other side is left alone for longer each time, up to this.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// A wait that ends later than this comes from a clock that was wrong.
const DAY: i64 = 25 * 3600;

/// After something went wrong that may be over soon. Tests cannot wait.
fn soon() -> Duration {
    let set = if cfg!(debug_assertions) { std::env::var("ZOHARA_CALENDAR_SOON_MS").ok() } else { None };
    set.and_then(|set| set.parse().ok()).map_or(Duration::from_secs(60), Duration::from_millis)
}

/// The least time between two looks at an account that nobody asked for,
/// whatever wakes this program up.
fn gap() -> Duration {
    soon() / 3
}

/// Between two looks when all is well. Tests cannot wait here either.
fn usual(is_open: bool) -> Duration {
    let set = if cfg!(debug_assertions) { std::env::var("ZOHARA_CALENDAR_PACE_MS").ok() } else { None };
    let usual = if is_open { OPEN } else { CLOSED };
    set.and_then(|set| set.parse().ok()).map_or(usual, Duration::from_millis)
}

/// Longer by up to a third, so that all the computers that were switched on,
/// or turned away, at one moment do not come back at one moment.
fn spread(wait: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() as u32;
    wait + wait.mul_f64(f64::from(random) / f64::from(u32::MAX) / 3.0)
}

/// How long to leave an account alone after a try, the `failures`th in a row
/// that went wrong.
fn pause<T>(done: &Result<T>, failures: u32, usual: Duration) -> Duration {
    let more = soon().saturating_mul(1 << failures.saturating_sub(1).min(10));
    spread(match done {
        // What the other side asks for is the least, never the most.
        Err(Trouble::Busy(told)) => (*told).max(more.min(LONGEST)),
        Err(Trouble::Offline(_) | Trouble::Keyring(_)) => more.min(THOROUGH),
        Err(_) => THOROUGH,
        Ok(_) => usual,
    })
}

fn milliseconds(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Account {
    id: String,
    provider: Provider,
    name: String,
    #[serde(default)]
    fetched: i64,
    /// When the other side was last asked, in milliseconds since 1970. This
    /// and the next are kept in the file, so that starting again is no way
    /// around them.
    #[serde(default)]
    asked: i64,
    /// Until when it wants to be left alone.
    #[serde(default)]
    quiet: i64,
    /// When the person last had it look, as often as that counts.
    #[serde(default)]
    pressed: Vec<i64>,
}

/// The time until then. A clock that was wrong must not make it a long one.
fn left(until: i64, now: i64, most: i64) -> Duration {
    let left = until - now;
    Duration::from_millis(if left <= most { left.max(0) as u64 } else { 0 })
}

impl Account {
    /// How long the other side wants to be left alone, whoever asks.
    fn quiet(&self, now: SystemTime) -> Duration {
        left(self.quiet, milliseconds(now), DAY * 1000 * 4 / 3)
    }

    /// How long until a look that nobody asked for.
    fn rest(&self, now: SystemTime) -> Duration {
        let gap = gap().as_millis() as i64;
        self.quiet(now).max(left(self.asked + gap, milliseconds(now), gap))
    }

    /// How long the button does nothing, because it was pressed so often.
    fn enough(&self, now: SystemTime) -> Duration {
        let minute = soon().as_millis() as i64;
        let first = self.pressed.iter().rev().nth(PRESSES - 1);
        first.map_or(Duration::ZERO, |first| left(first + minute, milliseconds(now), minute))
    }
}

/// What is known of the calendars of an account, so that only what has
/// changed is asked for.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    google: HashMap<String, Known>,
    outlook: HashMap<String, Link>,
}

/// What is known about an account while this runs.
#[derive(Default)]
struct Live {
    pass: Option<Pass>,
    trouble: Option<Trouble>,
    failures: u32,
    next: Option<SystemTime>,
    /// When to look thoroughly again.
    thorough: Option<SystemTime>,
    calendars: Vec<RemoteCalendar>,
    /// Google's usual reminders of each calendar.
    usual: google::Usual,
    kept: Option<Kept>,
    /// Calendars that cannot be read, and why. Left alone until the next
    /// thorough look.
    broken: HashMap<String, Trouble>,
    /// How often in a row Outlook spoke of a change that made no difference.
    in_vain: HashMap<String, u32>,
    /// When the list of accounts was last written because of this one.
    saved: Option<Instant>,
    /// What each calendar held when the service last got it.
    given: HashMap<String, u64>,
}

pub struct Accounts {
    bus: Connection,
    list: Mutex<Vec<Account>>,
    live: Mutex<HashMap<String, Live>>,
    file: PathBuf,
    cache: PathBuf,
    is_open: AtomicBool,
    /// One at a time: fetching, connecting and disconnecting.
    turn: tokio::sync::Mutex<()>,
    pub wake: Notify,
    pub changed: Notify,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Half a file never replaces a whole one.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    let partial = path.with_extension("partial");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(partial, path)
}

fn mark(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

impl Accounts {
    pub fn open(bus: &Connection, data: &Path, cache: &Path) -> std::io::Result<Arc<Self>> {
        let file = data.join("accounts.json");
        let list = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Arc::new(Accounts {
            bus: bus.clone(),
            list: Mutex::new(list),
            live: Mutex::default(),
            file,
            cache: cache.to_owned(),
            is_open: AtomicBool::new(false),
            turn: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
            changed: Notify::new(),
        }))
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.list).is_empty()
    }

    fn save(&self) -> Result<()> {
        let text = serde_json::to_vec_pretty(&*lock(&self.list)).unwrap_or_default();
        write(&self.file, &text)
            .map_err(|error| Trouble::Failed(format!("The list of accounts was not saved: {error}")))
    }

    pub fn show(&self) -> Vec<wire::Account> {
        // Always in this order, so that nobody waits for each other.
        let (list, live) = (lock(&self.list), lock(&self.live));
        let show = |account: &Account| {
            let trouble = live.get(&account.id).and_then(|live| live.trouble.as_ref());
            let state = match trouble {
                None if account.fetched == 0 => "new",
                None => "ok",
                Some(Trouble::Offline(_) | Trouble::Gone) => "offline",
                Some(Trouble::Busy(_)) => "busy",
                Some(Trouble::SignIn) => "sign-in",
                Some(Trouble::Keyring(_)) => "keyring",
                Some(Trouble::Failed(_)) => "failed",
            };
            wire::Account {
                id: account.id.clone(),
                provider: account.provider.name().into(),
                name: account.name.clone(),
                state: state.into(),
                problem: trouble.map(ToString::to_string).unwrap_or_default(),
                fetched: account.fetched,
            }
        };
        list.iter().map(show).collect()
    }

    fn cache_of(&self, account: &str) -> PathBuf {
        self.cache.join(format!("{account}.json"))
    }

    /// Adds the account that somebody just signed in to, or renews it.
    pub async fn add(&self, provider: Provider, signed: SignedIn) -> Result<String> {
        let _turn = self.turn.lock().await;
        let token = signed.pass.token.clone();
        let found = away(move || provider.calendars(&token)).await?;
        let name = signed.owner.unwrap_or(found.owner);
        let name = if name.is_empty() { "Outlook".to_owned() } else { name };
        let known = {
            let list = lock(&self.list);
            let same = |a: &&Account| a.provider == provider && a.name.eq_ignore_ascii_case(&name);
            list.iter().find(same).map(|account| account.id.clone())
        };
        let id = known.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // Without a place for the sign-in there is no account.
        Keyring::new(&self.bus).keep(&id, &format!("Zohara Calendar: {name}"), &signed.lasting).await?;
        if known.is_none() {
            lock(&self.list).push(Account {
                id: id.clone(),
                provider,
                name,
                fetched: 0,
                asked: 0,
                quiet: 0,
                pressed: Vec::new(),
            });
            self.save()?;
        } else if let Some(account) = lock(&self.list).iter_mut().find(|account| account.id == id) {
            // Whoever has just signed in again wants to see that it works.
            account.asked = 0;
            account.pressed.clear();
        }
        lock(&self.live).insert(id.clone(), Live { pass: Some(signed.pass), ..Live::default() });
        self.changed.notify_one();
        self.wake.notify_one();
        Ok(id)
    }

    /// Forgets everything about an account, the sign-in first: if that does
    /// not work, the person has to know, and it stays in the list.
    pub async fn remove(&self, id: &str) -> std::result::Result<(), Error> {
        let _turn = self.turn.lock().await;
        let account = lock(&self.list).iter().find(|account| account.id == id).cloned();
        let account = account.ok_or_else(|| Error::NotFound("there is no such account".into()))?;
        let failed = |trouble: Trouble| Error::Failed(trouble.to_string());
        let keyring = Keyring::new(&self.bus);
        if let Some(lasting) = keyring.read(id, true).await.map_err(failed)? {
            // It may well be offline. What matters is that it is gone from here.
            let ended = away(move || revoke(account.provider, &lasting)).await;
            if let Err(error) = ended {
                eprintln!("the sign-in was not ended on the other side: {error}");
            }
            keyring.forget(id).await.map_err(failed)?;
        }
        ManagerProxy::new(&self.bus).await?.remove_account(id).await?;
        let _ = std::fs::remove_file(self.cache_of(id));
        lock(&self.list).retain(|account| account.id != id);
        lock(&self.live).remove(id);
        self.save().map_err(failed)?;
        self.changed.notify_one();
        Ok(())
    }

    async fn pass(&self, account: &Account, ask: bool) -> Result<Pass> {
        let known = lock(&self.live).get(&account.id).and_then(|live| live.pass.clone());
        if let Some(pass) = known.filter(|pass| pass.until > Instant::now()) {
            return Ok(pass);
        }
        let keyring = Keyring::new(&self.bus);
        let lasting = keyring.read(&account.id, ask).await?.ok_or(Trouble::SignIn)?;
        let provider = account.provider;
        let (pass, new) = away(move || renew(provider, &lasting)).await?;
        if let Some(new) = new {
            keyring.keep(&account.id, &format!("Zohara Calendar: {}", account.name), &new).await?;
        }
        lock(&self.live).entry(account.id.clone()).or_default().pass = Some(pass.clone());
        Ok(pass)
    }

    async fn fetch(&self, account: &Account, by_person: bool) -> Result<Option<Trouble>> {
        let done = self.fetch_with(account, by_person).await;
        if done != Err(Trouble::SignIn) {
            return done;
        }
        // The pass may have ended early. A new one shows whether that was it.
        let had = lock(&self.live).get_mut(&account.id).and_then(|live| live.pass.take());
        if had.is_some() { self.fetch_with(account, by_person).await } else { done }
    }

    /// Fetches what is new. The answer has the first trouble with a single
    /// calendar, which is no reason to leave the others alone.
    async fn fetch_with(&self, account: &Account, by_person: bool) -> Result<Option<Trouble>> {
        let id = &account.id;
        let token = self.pass(account, by_person).await?.token;
        let (thorough, kept) = {
            let mut live = lock(&self.live);
            let live = live.entry(id.clone()).or_default();
            let now = SystemTime::now();
            // Longer than it can be means that the clock was set back.
            let due = live.thorough.is_none_or(|at| at <= now || at > now + THOROUGH * 2);
            (by_person || due, live.kept.take())
        };
        let mut kept = kept.unwrap_or_else(|| {
            // It can always be fetched again, so a broken file is an empty one.
            let bytes = std::fs::read(self.cache_of(id)).ok();
            bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
        });
        let mut is_new = false;
        let done = self.look(account, &token, thorough, &mut kept, &mut is_new).await;
        // Otherwise the file is a little old, and still a place to go on from.
        if is_new || thorough {
            let bytes = serde_json::to_vec(&kept).unwrap_or_default();
            if let Err(error) = write(&self.cache_of(id), &bytes) {
                eprintln!("what is known about an account was not saved: {error}");
            }
        }
        let mut live = lock(&self.live);
        let live = live.entry(id.clone()).or_default();
        live.kept = Some(kept);
        if thorough && done.is_ok() {
            live.thorough = Some(SystemTime::now() + spread(THOROUGH));
        }
        done.map(|()| live.broken.values().next().cloned())
    }

    async fn look(
        &self,
        account: &Account,
        token: &str,
        thorough: bool,
        kept: &mut Kept,
        is_new: &mut bool,
    ) -> Result<()> {
        let id = &account.id;
        let service =
            |error: Error| Trouble::Failed(format!("The calendar did not take the events: {}", error.message()));
        let manager = ManagerProxy::new(&self.bus).await.map_err(|error| service(error.into()))?;
        let (mut calendars, usual) = if thorough {
            let (provider, token) = (account.provider, token.to_owned());
            let (Found { calendars, .. }, usual) = away(move || match provider {
                Provider::Google => google::list(&token),
                Provider::Microsoft => microsoft::calendars(&token).map(|found| (found, google::Usual::new())),
            })
            .await?;
            manager.put_account(id, &account.name, &calendars).await.map_err(service)?;
            let is_there = |remote: &String| calendars.iter().any(|calendar| calendar.remote == *remote);
            kept.google.retain(|remote, _| is_there(remote));
            kept.outlook.retain(|remote, _| is_there(remote));
            let mut live = lock(&self.live);
            let live = live.entry(id.clone()).or_default();
            (live.calendars, live.usual) = (calendars.clone(), usual.clone());
            live.broken.clear();
            (calendars, usual)
        } else {
            let live = lock(&self.live);
            let live = live.get(id);
            live.map(|live| (live.calendars.clone(), live.usual.clone())).unwrap_or_default()
        };
        // Those that nobody looks at can wait for the next thorough look.
        let hidden = manager.hidden_of_account(id).await.map_err(service)?;
        if thorough {
            calendars.sort_by_key(|calendar| hidden.contains(&calendar.remote));
        } else {
            let live = lock(&self.live);
            let broken = live.get(id).map(|live| &live.broken);
            calendars.retain(|calendar| {
                !hidden.contains(&calendar.remote)
                    && !broken.is_some_and(|broken| broken.contains_key(&calendar.remote))
            });
        }
        for RemoteCalendar { remote, .. } in calendars {
            let has = lock(&self.live).get(id).is_some_and(|live| live.given.contains_key(&remote));
            let all = thorough || !has;
            let read = match account.provider {
                Provider::Google => {
                    let usual = usual.get(&remote).cloned().unwrap_or_default();
                    self.read_google(token, &remote, usual, all, kept, is_new).await
                }
                Provider::Microsoft => self.read_outlook(token, &remote, all, kept).await,
            };
            let (file, link) = match read {
                Ok(Some(read)) => read,
                Ok(None) => continue,
                // More requests would only make it worse, or fail as well.
                Err(trouble @ (Trouble::SignIn | Trouble::Busy(_) | Trouble::Offline(_))) => return Err(trouble),
                // One calendar that cannot be read does not stop the others.
                Err(trouble) => {
                    lock(&self.live).entry(id.clone()).or_default().broken.insert(remote, trouble);
                    continue;
                }
            };
            let new = mark(&file);
            let same = lock(&self.live).get(id).is_some_and(|live| live.given.get(&remote) == Some(&new));
            if !same {
                // If this does not work, it is all given again.
                let forget = |live: &mut HashMap<String, Live>| live.get_mut(id).and_then(|l| l.given.remove(&remote));
                forget(&mut lock(&self.live));
                manager.put_account_events(id, &remote, &file).await.map_err(service)?;
                lock(&self.live).entry(id.clone()).or_default().given.insert(remote.clone(), new);
            }
            // Only now, or a change could be seen and never shown.
            if let Some(link) = link {
                let mut live = lock(&self.live);
                let in_vain = live.entry(id.clone()).or_default().in_vain.entry(remote.clone()).or_default();
                *in_vain = if same && !all { *in_vain + 1 } else { 0 };
                if *in_vain >= 5 {
                    // Not worth reading everything for, again and again. The
                    // next thorough look begins anew.
                    kept.outlook.remove(&remote);
                    continue;
                }
                kept.outlook.insert(remote, link);
            }
        }
        Ok(())
    }

    /// The events of a calendar, or nothing when they are the same as before.
    async fn read_google(
        &self,
        token: &str,
        remote: &str,
        usual: Vec<i64>,
        all: bool,
        kept: &mut Kept,
        is_new: &mut bool,
    ) -> Result<Option<(Vec<u8>, Option<Link>)>> {
        let mut known = kept.google.remove(remote).unwrap_or_default();
        let (token, calendar) = (token.to_owned(), remote.to_owned());
        let (known, done) = away(move || {
            let mut done = google::fetch(&token, &calendar, &mut known);
            if done == Err(Trouble::Gone) {
                known = Known::default();
                done = google::fetch(&token, &calendar, &mut known);
            }
            let file = done.map(|new| (new, (new || all).then(|| google::file(&known, &usual))));
            Ok((known, file))
        })
        .await?;
        kept.google.insert(remote.to_owned(), known);
        let (new, file) = done?;
        *is_new |= new;
        Ok(file.map(|file| (file, None)))
    }

    /// Microsoft only tells here that something has changed. Then the days
    /// are read again, because what it tells of a series is not complete.
    async fn read_outlook(
        &self,
        token: &str,
        remote: &str,
        all: bool,
        kept: &mut Kept,
    ) -> Result<Option<(Vec<u8>, Option<Link>)>> {
        let today = jiff::tz::TimeZone::system().to_datetime(jiff::Timestamp::now()).date();
        let (token, calendar) = (token.to_owned(), remote.to_owned());
        let link = kept.outlook.get(remote).filter(|link| link.fits(today)).cloned();
        let read = move || {
            // Without a link it is looked at only as often as it was before
            // there were any.
            let (link, changed) = match link {
                Some(link) if !all => link.look(&token).map(|(link, changed)| (Some(link), changed)),
                None if all => microsoft::Link::new(&token, &calendar, today).map(|link| (Some(link), true)),
                link => Ok((link, false)),
            }
            .or_else(|trouble| match trouble {
                Trouble::Gone | Trouble::Failed(_) => Ok((None, true)),
                other => Err(other),
            })?;
            if !changed && !all {
                return Ok((link, None));
            }
            let items = microsoft::fetch(&token, &calendar, today)?;
            Ok((link, Some(microsoft::file(&items))))
        };
        let (link, file) = away(read).await?;
        match (&link, file) {
            (_, Some(file)) => {
                if link.is_none() {
                    kept.outlook.remove(remote);
                }
                Ok(Some((file, link)))
            }
            (Some(link), None) => {
                kept.outlook.insert(remote.to_owned(), link.clone());
                Ok(None)
            }
            (None, None) => Ok(None),
        }
    }

    /// Looks at every account whose time has come, or at all of them because
    /// the person wants it. Only then may the keyring ask for a password.
    /// Says how many were looked at.
    async fn round(&self, by_person: bool) -> usize {
        let _turn = self.turn.lock().await;
        let accounts: Vec<String> = lock(&self.list).iter().map(|account| account.id.clone()).collect();
        let mut looked = 0;
        for id in accounts {
            let now = SystemTime::now();
            // Read here, because an account before it may have been told to
            // wait for this one as well.
            let account = {
                let mut list = lock(&self.list);
                let Some(account) = list.iter_mut().find(|account| account.id == id) else { continue };
                let wait = if by_person { account.quiet(now).max(account.enough(now)) } else { account.rest(now) };
                if !wait.is_zero() || (!by_person && !self.wait_for(account, now).is_zero()) {
                    continue;
                }
                if by_person {
                    account.pressed.push(milliseconds(now));
                    let old = account.pressed.len().saturating_sub(PRESSES);
                    account.pressed.drain(..old);
                }
                account.clone()
            };
            looked += 1;
            let done = self.fetch(&account, by_person).await;
            let usual = usual(self.is_open.load(Ordering::Relaxed));
            let (wait, is_other, is_long) = {
                let mut live = lock(&self.live);
                let live = live.entry(account.id.clone()).or_default();
                live.failures = if done.is_ok() { 0 } else { live.failures + 1 };
                let wait = pause(&done, live.failures, usual);
                live.next = Some(SystemTime::now() + wait);
                let trouble = done.clone().unwrap_or_else(Some);
                let is_other = trouble != live.trouble;
                live.trouble = trouble;
                // The disk need not hear of every look at which nothing happened.
                let is_long = live.saved.is_none_or(|at| at.elapsed() > THOROUGH);
                if is_long {
                    live.saved = Some(Instant::now());
                }
                (wait, is_other, is_long)
            };
            let now = SystemTime::now();
            for kept in lock(&self.list).iter_mut() {
                if kept.id == account.id {
                    // Without an answer nothing was asked of anybody.
                    let asked = !matches!(done, Err(Trouble::Offline(_) | Trouble::Keyring(_)));
                    kept.asked = if asked { milliseconds(now) } else { 0 };
                    if done.is_ok() {
                        kept.quiet = 0;
                    }
                    if done == Ok(None) {
                        kept.fetched = milliseconds(now) / 1000;
                    }
                }
                // The limit can be on the calendar as a whole, not on one person.
                if matches!(done, Err(Trouble::Busy(_))) && kept.provider == account.provider {
                    kept.quiet = kept.quiet.max(milliseconds(now + wait));
                }
            }
            if let (true, Err(trouble)) = (is_other, &done) {
                // Nothing in here names the account or an event.
                eprintln!("an account was not fetched: {trouble}");
            }
            if (by_person || is_other || is_long || done.is_err())
                && let Err(error) = self.save()
            {
                eprintln!("{error}");
            }
            self.changed.notify_one();
        }
        looked
    }

    /// The calendar service may have started again, perhaps with nothing.
    pub fn give_again(&self) {
        for live in lock(&self.live).values_mut() {
            live.given.clear();
            live.thorough = None;
            live.next = None;
        }
        self.wake.notify_one();
    }

    pub fn fetch_soon(&self) {
        for live in lock(&self.live).values_mut() {
            live.next = None;
        }
        self.wake.notify_one();
    }

    /// The calendar's window was opened or closed.
    pub fn window(&self, is_open: bool) {
        if !self.is_open.swap(is_open, Ordering::Relaxed) && is_open {
            self.fetch_soon();
        }
    }

    /// Fetches now, unless the person has asked for it all the time or the
    /// other side wants to be left alone. Then the answer is for how many
    /// seconds, and always what to tell the person.
    pub async fn refresh(&self) -> (u32, String) {
        if self.round(true).await > 0 {
            let live = lock(&self.live);
            let trouble = live.values().find_map(|live| live.trouble.as_ref());
            return (0, trouble.map(ToString::to_string).unwrap_or_default());
        }
        let now = SystemTime::now();
        let list = lock(&self.list);
        let Some(account) = list.iter().min_by_key(|one| one.quiet(now).max(one.enough(now))) else {
            return (0, "No account is connected".into());
        };
        let (quiet, enough) = (account.quiet(now), account.enough(now));
        let seconds = quiet.max(enough).as_secs_f64().ceil().max(1.0) as u32;
        let time = match seconds {
            1 => "a second".to_owned(),
            2..100 => format!("{seconds} seconds"),
            _ => format!("{} minutes", seconds.div_ceil(60)),
        };
        // Short, or a narrow window would cut off the time.
        let words = if quiet > enough { "Too many requests. Try again in" } else { "You can refresh again in" };
        (seconds, format!("{words} {time}"))
    }

    /// How long until this account's time has come.
    fn wait_for(&self, account: &Account, now: SystemTime) -> Duration {
        let next = lock(&self.live).get(&account.id).and_then(|live| live.next);
        let wait = next.and_then(|next| next.duration_since(now).ok()).unwrap_or_default();
        // The clock may have been set back.
        let wait = if wait > LONGEST * 48 { Duration::ZERO } else { wait };
        wait.max(account.rest(now))
    }

    pub async fn run(&self) {
        // Short waits by the clock on the wall, because the other clock stands
        // still while the computer sleeps.
        const LONG: Duration = Duration::from_secs(10);
        loop {
            self.round(false).await;
            let wait = {
                let (list, now) = (lock(&self.list), SystemTime::now());
                list.iter().map(|account| self.wait_for(account, now)).min().unwrap_or(LONG)
            };
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(wait.clamp(Duration::from_millis(50), LONG)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_differ() {
        let minutes = |done: &Result<()>, failures| pause(done, failures, OPEN).as_secs_f64() / 60.0;
        let busy = |told: u64| Err(Trouble::Busy(Duration::from_secs(told * 60)));
        for (done, failures, least) in [
            (Ok(()), 0, 22.0 / 60.0),
            (Err(Trouble::SignIn), 1, 15.0),
            (busy(0), 1, 1.0),
            (busy(0), 3, 4.0),
            (busy(0), 40, 60.0),
            (busy(10), 1, 10.0),
            (busy(300), 9, 300.0),
            (Err(Trouble::Offline(String::new())), 2, 2.0),
            (Err(Trouble::Offline(String::new())), 40, 15.0),
        ] {
            let found: Vec<f64> = (0..50).map(|_| minutes(&done, failures)).collect();
            assert!(found.iter().all(|wait| (least..=least * 1.34).contains(wait)), "{done:?} {failures}: {found:?}");
            assert!(found.iter().any(|wait| *wait != found[0]));
        }
    }

    #[test]
    fn a_wrong_clock_does_not_stop_it_for_ever() {
        let now = SystemTime::now();
        let account = |asked: i64, quiet: i64| Account {
            id: String::new(),
            provider: Provider::Google,
            name: String::new(),
            fetched: 0,
            asked: milliseconds(now) + asked * 1000,
            quiet: milliseconds(now) + quiet * 1000,
            pressed: Vec::new(),
        };
        let rest = |asked, quiet| account(asked, quiet).rest(now).as_secs();
        assert_eq!((rest(-5, -1), rest(-500, 60)), (15, 60));
        assert_eq!((rest(-21, -1), rest(9_999, -1), rest(-500, 40 * 86_400)), (0, 0, 0));

        let mut account = account(-500, -1);
        let mut enough = |pressed: &[i64]| {
            account.pressed = pressed.iter().map(|at| milliseconds(now) + at * 1000).collect();
            account.enough(now).as_secs()
        };
        assert_eq!((enough(&[-20, -10]), enough(&[-50, -20, -10, -5])), (0, 40));
        assert_eq!((enough(&[-61, -10, -5]), enough(&[9_999, 9_999, 9_999])), (0, 0));
    }
}
