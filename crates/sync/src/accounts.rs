//! The connected accounts, and fetching their events now and then.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use zbus::Connection;
use zohara_calendar_client::{self as wire, Error, ManagerProxy};

use crate::google::{self, Known};
use crate::keyring::Keyring;
use crate::microsoft;
use crate::provider::{Found, Provider};
use crate::sign_in::{Pass, SignedIn, away, renew, revoke};
use crate::web::{Result, Trouble};

/// Between two looks at an account.
const USUAL: Duration = Duration::from_secs(15 * 60);
/// A busy other side is left alone for longer each time, up to this.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// A wait that ends later than this comes from a clock that was wrong.
const DAY: i64 = 25 * 3600;

/// After something went wrong that may be over soon. Tests cannot wait.
fn soon() -> Duration {
    let set = if cfg!(debug_assertions) { std::env::var("ZOHARA_CALENDAR_SOON_MS").ok() } else { None };
    set.and_then(|set| set.parse().ok()).map_or(Duration::from_secs(60), Duration::from_millis)
}

/// The least time between two looks at an account, whoever asks for them.
fn gap() -> Duration {
    soon() / 2
}

/// Longer by up to a third, so that all the computers that were switched on,
/// or turned away, at one moment do not come back at one moment.
fn spread(wait: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() as u32;
    wait + wait.mul_f64(f64::from(random) / f64::from(u32::MAX) / 3.0)
}

/// How long to leave an account alone after a try, the `failures`th in a row
/// that went wrong.
fn pause(done: &Result<()>, failures: u32) -> Duration {
    let more = soon().saturating_mul(1 << failures.saturating_sub(1).min(10));
    spread(match done {
        // What the other side asks for is the least, never the most.
        Err(Trouble::Busy(told)) => (*told).max(more.min(LONGEST)),
        Err(Trouble::Offline(_) | Trouble::Keyring(_)) => more.min(USUAL),
        _ => USUAL,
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
}

impl Account {
    /// Whether nothing may be asked now, not even if the person wants it.
    fn must_wait(&self, now: SystemTime) -> bool {
        let now = milliseconds(now);
        let is_quiet = now < self.quiet && self.quiet <= now + DAY * 1000 * 4 / 3;
        let just_asked = self.asked <= now && now - self.asked < gap().as_millis() as i64;
        is_quiet || just_asked
    }
}

/// What is known about an account while this runs.
#[derive(Default)]
struct Live {
    pass: Option<Pass>,
    trouble: Option<Trouble>,
    failures: u32,
    next: Option<SystemTime>,
    /// What each calendar held when the service last got it.
    given: HashMap<String, u64>,
}

pub struct Accounts {
    bus: Connection,
    list: Mutex<Vec<Account>>,
    live: Mutex<HashMap<String, Live>>,
    file: PathBuf,
    cache: PathBuf,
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
        let live = lock(&self.live);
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
        lock(&self.list).iter().map(show).collect()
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
            lock(&self.list).push(Account { id: id.clone(), provider, name, fetched: 0, asked: 0, quiet: 0 });
            self.save()?;
        } else if let Some(account) = lock(&self.list).iter_mut().find(|account| account.id == id) {
            // Whoever has just signed in again wants to see that it works.
            account.asked = 0;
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

    async fn fetch(&self, account: &Account, ask: bool) -> Result<()> {
        let done = self.fetch_with(account, ask).await;
        if done != Err(Trouble::SignIn) {
            return done;
        }
        // The pass may have ended early. A new one shows whether that was it.
        let had = lock(&self.live).get_mut(&account.id).and_then(|live| live.pass.take());
        if had.is_some() { self.fetch_with(account, ask).await } else { done }
    }

    async fn fetch_with(&self, account: &Account, ask: bool) -> Result<()> {
        let token = self.pass(account, ask).await?.token;
        let service =
            |error: Error| Trouble::Failed(format!("The calendar did not take the events: {}", error.message()));
        let manager = ManagerProxy::new(&self.bus).await.map_err(|error| service(error.into()))?;
        let (provider, id) = (account.provider, account.id.clone());
        let read = {
            let token = token.clone();
            away(move || match provider {
                Provider::Google => google::list(&token),
                Provider::Microsoft => microsoft::calendars(&token).map(|found| (found, google::Usual::new())),
            })
        };
        let (Found { calendars, .. }, usual) = read.await?;
        manager.put_account(&id, &account.name, &calendars).await.map_err(service)?;

        let path = self.cache_of(&id);
        // It can always be fetched again, so a broken file is an empty one.
        let kept = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let mut kept: HashMap<String, Known> = kept.unwrap_or_default();
        kept.retain(|remote, _| calendars.iter().any(|calendar| calendar.remote == *remote));
        let mut first_trouble = None;
        for calendar in calendars {
            let (token, remote) = (token.clone(), calendar.remote.clone());
            let file = match provider {
                Provider::Google => {
                    let mut known = kept.remove(&remote).unwrap_or_default();
                    let usual = usual.get(&remote).cloned().unwrap_or_default();
                    let done = away(move || {
                        let mut done = google::fetch(&token, &remote, &mut known);
                        if done == Err(Trouble::Gone) {
                            known = Known::default();
                            done = google::fetch(&token, &remote, &mut known);
                        }
                        let file = google::file(&known, &usual);
                        Ok((known, done.map(|()| file)))
                    });
                    let (known, file) = done.await?;
                    kept.insert(calendar.remote.clone(), known);
                    file
                }
                Provider::Microsoft => {
                    let today = jiff::tz::TimeZone::system().to_datetime(jiff::Timestamp::now()).date();
                    away(move || microsoft::fetch(&token, &remote, today).map(|items| microsoft::file(&items))).await
                }
            };
            let file = match file {
                Ok(file) => file,
                Err(Trouble::SignIn) => return Err(Trouble::SignIn),
                // More requests would only make it worse, or fail as well.
                Err(trouble @ (Trouble::Busy(_) | Trouble::Offline(_))) => {
                    first_trouble = Some(trouble);
                    break;
                }
                // One calendar that cannot be read does not stop the others.
                Err(trouble) => {
                    first_trouble.get_or_insert(trouble);
                    continue;
                }
            };
            let new = mark(&file);
            let same = lock(&self.live).get(&id).is_some_and(|live| live.given.get(&calendar.remote) == Some(&new));
            if !same {
                manager.put_account_events(&id, &calendar.remote, &file).await.map_err(service)?;
                let mut live = lock(&self.live);
                live.entry(id.clone()).or_default().given.insert(calendar.remote.clone(), new);
            }
        }
        if provider == Provider::Google {
            let bytes = serde_json::to_vec(&kept).unwrap_or_default();
            if let Err(error) = write(&path, &bytes) {
                eprintln!("what is known about an account was not saved: {error}");
            }
        }
        first_trouble.map_or(Ok(()), Err)
    }

    /// Fetches from every account whose time has come, or from all of them.
    /// Only when the person asked for it may the keyring ask for a password.
    async fn round(&self, all: bool) {
        let _turn = self.turn.lock().await;
        let accounts: Vec<String> = lock(&self.list).iter().map(|account| account.id.clone()).collect();
        for id in accounts {
            let now = SystemTime::now();
            // Read here, because an account before it may have been told to
            // wait for this one as well.
            let account = lock(&self.list).iter().find(|account| account.id == id).cloned();
            let Some(account) = account.filter(|account| !account.must_wait(now)) else { continue };
            let due = lock(&self.live).get(&account.id).and_then(|live| live.next).is_none_or(|next| {
                // The clock may have been set back.
                next <= now || next > now + LONGEST * 48
            });
            if !due && !all {
                continue;
            }
            let done = self.fetch(&account, all).await;
            let wait = {
                let mut live = lock(&self.live);
                let live = live.entry(account.id.clone()).or_default();
                live.failures = if done.is_ok() { 0 } else { live.failures + 1 };
                let wait = pause(&done, live.failures);
                live.next = Some(SystemTime::now() + wait);
                live.trouble = done.as_ref().err().cloned();
                wait
            };
            let now = SystemTime::now();
            for kept in lock(&self.list).iter_mut() {
                if kept.id == account.id {
                    // Without an answer nothing was asked of anybody.
                    let asked = !matches!(done, Err(Trouble::Offline(_) | Trouble::Keyring(_)));
                    kept.asked = if asked { milliseconds(now) } else { 0 };
                    if done.is_ok() {
                        (kept.fetched, kept.quiet) = (milliseconds(now) / 1000, 0);
                    }
                }
                // The limit can be on the calendar as a whole, not on one person.
                if matches!(done, Err(Trouble::Busy(_))) && kept.provider == account.provider {
                    kept.quiet = kept.quiet.max(milliseconds(now + wait));
                }
            }
            if let Err(trouble) = &done {
                // Nothing in here names the account or an event.
                eprintln!("an account was not fetched: {trouble}");
            }
            if let Err(error) = self.save() {
                eprintln!("{error}");
            }
            self.changed.notify_one();
        }
    }

    /// The calendar service may have started again, perhaps with nothing.
    pub fn give_again(&self) {
        for live in lock(&self.live).values_mut() {
            live.given.clear();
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

    /// Fetches now, except what was fetched a moment ago and what has to wait.
    pub async fn refresh(&self) {
        self.round(true).await;
    }

    pub async fn run(&self) {
        loop {
            self.round(false).await;
            // Short waits by the clock on the wall, because the other clock
            // stands still while the computer sleeps.
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(20)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_differ() {
        let minutes = |done: &Result<()>, failures| pause(done, failures).as_secs_f64() / 60.0;
        let busy = |told: u64| Err(Trouble::Busy(Duration::from_secs(told * 60)));
        for (done, failures, least) in [
            (Ok(()), 0, 15.0),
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
        };
        assert!(account(-5, -1).must_wait(now) && account(-500, 60).must_wait(now));
        assert!(!account(-31, -1).must_wait(now) && !account(9_999, -1).must_wait(now));
        assert!(!account(-500, 40 * 86_400).must_wait(now));
    }
}
