//! The D-Bus face, for the calendar's own programs only.

use std::sync::{Arc, Mutex};

use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, interface};
use zohara_calendar_client::{Account, Error};
use zohara_calendar_service::access;

use crate::accounts::Accounts;
use crate::provider::Provider;
use crate::sign_in::SignIn;

pub const NAME: &str = "os.zohara.CalendarSync1";
pub const PATH: &str = "/os/zohara/CalendarSync1";

type Result<T> = std::result::Result<T, Error>;

pub struct Sync1 {
    accounts: Arc<Accounts>,
    /// The sign-in that waits for the browser.
    waiting: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

async fn own(bus: &Connection, header: &Header<'_>) -> Result<()> {
    let sender = header.sender().ok_or_else(|| Error::AccessDenied("the caller has no name".into()))?;
    let caller = access::identify(&fdo::DBusProxy::new(bus).await?, sender.as_str()).await?;
    if caller.own { Ok(()) } else { Err(Error::AccessDenied("only for the calendar's own programs".into())) }
}

impl Sync1 {
    pub fn new(accounts: Arc<Accounts>) -> Self {
        Sync1 { accounts, waiting: Arc::default() }
    }

    fn stop(&self) -> bool {
        let mut waiting = self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        waiting.take().is_some_and(|task| {
            let running = !task.is_finished();
            task.abort();
            running
        })
    }
}

#[interface(name = "os.zohara.CalendarSync1")]
impl Sync1 {
    async fn list_providers(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<String>> {
        own(bus, &header).await?;
        let known = Provider::ALL.into_iter().filter(|provider| provider.registration().is_some());
        Ok(known.map(|provider| provider.name().to_owned()).collect())
    }

    async fn list_accounts(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<Vec<Account>> {
        own(bus, &header).await?;
        Ok(self.accounts.show())
    }

    async fn connect(
        &self,
        provider: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<String> {
        own(bus, &header).await?;
        let provider = Provider::named(provider).ok_or_else(|| Error::Invalid("google or microsoft".into()))?;
        let sign_in = SignIn::begin(provider).await.map_err(|trouble| Error::Failed(trouble.to_string()))?;
        let page = sign_in.page();
        self.stop();
        let (accounts, bus) = (self.accounts.clone(), bus.clone());
        let task = tokio::spawn(async move {
            let done = async { accounts.add(provider, sign_in.finish().await?).await }.await;
            let (account, problem) = match done {
                Ok(id) => (id, String::new()),
                Err(trouble) => (String::new(), trouble.to_string()),
            };
            if let Ok(emitter) = SignalEmitter::new(&bus, PATH) {
                let _ = Sync1::sign_in_ended(&emitter, &account, &problem).await;
            }
        });
        *self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(task);
        Ok(page)
    }

    async fn cancel(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<()> {
        own(bus, &header).await?;
        if self.stop() {
            Sync1::sign_in_ended(&emitter, "", "").await?;
        }
        Ok(())
    }

    async fn disconnect(
        &self,
        account: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<()> {
        own(bus, &header).await?;
        self.accounts.remove(account).await
    }

    async fn refresh(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> Result<(u32, String)> {
        own(bus, &header).await?;
        Ok(self.accounts.refresh().await)
    }

    #[zbus(signal)]
    async fn sign_in_ended(emitter: &SignalEmitter<'_>, account: &str, problem: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

pub async fn tell(bus: Connection, accounts: Arc<Accounts>) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(&bus, PATH)?;
    loop {
        accounts.changed.notified().await;
        Sync1::accounts_changed(&emitter).await?;
    }
}
