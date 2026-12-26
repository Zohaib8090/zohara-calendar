//! The line to the calendar service. The window runs on GTK's loop and D-Bus
//! on its own threads, so that a slow answer never freezes the window.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Runtime;
use zohara_calendar_client::{Calendar1Proxy, Error, ManagerProxy, Sync1Proxy};

pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(2).enable_all().build().expect("the system has no threads left")
    })
}

/// Waits for `work`, done on the other threads.
pub async fn away<T: Send + 'static>(
    work: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> Result<T, Error> {
    let done = runtime().spawn(work).await;
    done.unwrap_or_else(|_| Err(Error::Failed("Something went wrong inside the calendar.".into())))
}

#[derive(Clone)]
pub struct Service {
    api: Calendar1Proxy<'static>,
    manager: ManagerProxy<'static>,
    sync: Sync1Proxy<'static>,
}

/// What the program that fetches from accounts has to say.
pub enum Told {
    Accounts,
    /// What went wrong, or nothing.
    SignInEnded(String),
}

impl Service {
    pub async fn connect() -> Result<Self, Error> {
        away(async {
            let bus = zbus::Connection::session().await.map_err(Error::ZBus)?;
            let api = Calendar1Proxy::new(&bus).await.map_err(Error::ZBus)?;
            let manager = ManagerProxy::new(&bus).await.map_err(Error::ZBus)?;
            let sync = Sync1Proxy::new(&bus).await.map_err(Error::ZBus)?;
            // Starts the service, and shows early whether it can be reached.
            api.list_calendars().await?;
            Ok(Service { api, manager, sync })
        })
        .await
    }

    pub fn call<T, W>(&self, work: impl FnOnce(Calendar1Proxy<'static>) -> W) -> impl Future<Output = Result<T, Error>>
    where
        T: Send + 'static,
        W: Future<Output = Result<T, Error>> + Send + 'static,
    {
        away(work(self.api.clone()))
    }

    pub fn manage<T, W>(&self, work: impl FnOnce(ManagerProxy<'static>) -> W) -> impl Future<Output = Result<T, Error>>
    where
        T: Send + 'static,
        W: Future<Output = Result<T, Error>> + Send + 'static,
    {
        away(work(self.manager.clone()))
    }

    pub fn sync<T, W>(&self, work: impl FnOnce(Sync1Proxy<'static>) -> W) -> impl Future<Output = Result<T, Error>>
    where
        T: Send + 'static,
        W: Future<Output = Result<T, Error>> + Send + 'static,
    {
        away(work(self.sync.clone()))
    }

    pub fn sync_signals(&self) -> tokio::sync::mpsc::UnboundedReceiver<Told> {
        use futures_util::StreamExt;
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let sync = self.sync.clone();
        runtime().spawn(async move {
            let Ok(mut accounts) = sync.receive_accounts_changed().await else { return };
            let Ok(mut ended) = sync.receive_sign_in_ended().await else { return };
            loop {
                let news = tokio::select! {
                    () = tell.closed() => return,
                    Some(_) = accounts.next() => Told::Accounts,
                    Some(ended) = ended.next() => {
                        let Ok(ended) = ended.args() else { continue };
                        Told::SignInEnded(ended.problem.clone())
                    }
                    else => return,
                };
                if tell.send(news).is_err() {
                    return;
                }
            }
        });
        told
    }

    /// One message for every change, and when the service has started again.
    pub fn changes(&self) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        use futures_util::StreamExt;
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let api = self.api.clone();
        runtime().spawn(async move {
            let Ok(mut changed) = api.receive_changed().await else { return };
            let Ok(mut owner) = api.inner().receive_owner_changed().await else { return };
            loop {
                tokio::select! {
                    Some(_) = changed.next() => {}
                    Some(owner) = owner.next() => if owner.is_none() { continue },
                    else => return,
                }
                if tell.send(()).is_err() {
                    return;
                }
            }
        });
        told
    }
}

/// What to tell the person when a call failed.
pub fn message(error: &Error) -> String {
    let text = match error {
        Error::ZBus(_) => "The calendar service did not answer".to_owned(),
        Error::Conflict(_) => "This event was changed somewhere else. Please try again".to_owned(),
        other => other.message(),
    };
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}
