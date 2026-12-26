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
/// After something went wrong that may be over soon.
const SOON: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Account {
    id: String,
    provider: Provider,
    name: String,
    #[serde(default)]
    fetched: i64,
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
            lock(&self.list).push(Account { id: id.clone(), provider, name, fetched: 0 });
            self.save()?;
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
        let accounts = lock(&self.list).clone();
        for account in accounts {
            let now = SystemTime::now();
            let due = lock(&self.live).get(&account.id).and_then(|live| live.next).is_none_or(|next| {
                // The clock may have been set back.
                next <= now || next > now + USUAL * 2
            });
            if !due && !all {
                continue;
            }
            let done = self.fetch(&account, all).await;
            {
                let mut live = lock(&self.live);
                let live = live.entry(account.id.clone()).or_default();
                live.failures = if done.is_ok() { 0 } else { live.failures + 1 };
                let wait = match &done {
                    Err(Trouble::Offline(_) | Trouble::Keyring(_)) => USUAL.min(SOON * live.failures),
                    _ => USUAL,
                };
                live.next = Some(SystemTime::now() + wait);
                live.trouble = done.as_ref().err().cloned();
            }
            match &done {
                Ok(()) => {
                    let mut list = lock(&self.list);
                    if let Some(kept) = list.iter_mut().find(|kept| kept.id == account.id) {
                        kept.fetched = jiff::Timestamp::now().as_second();
                    }
                }
                // Nothing in here names the account or an event.
                Err(trouble) => eprintln!("an account was not fetched: {trouble}"),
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

    /// Fetches everything now and says how it went.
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
