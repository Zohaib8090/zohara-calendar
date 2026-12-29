//! Fetches events from the person's Google and Outlook accounts and hands
//! them to the calendar service. It only reads: nothing is ever written to an
//! account. The service itself has no network, and this has no database.

mod accounts;
mod api;
mod google;
mod keyring;
mod microsoft;
mod provider;
mod sign_in;
mod text;
mod web;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::signal::unix::{SignalKind, signal};
use zbus::fdo;

use crate::accounts::Accounts;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// How long it stays when nobody has an account.
const IDLE: Duration = Duration::from_secs(20 * 60);

fn folder(variable: &str, usual: &str) -> Result<PathBuf, Failure> {
    let set = std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
    let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(usual));
    Ok(set.or_else(home).ok_or("there is no home folder")?.join("zohara/calendar"))
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("zohara-calendar-sync {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(_) => {
            eprintln!("This fetches events for Zohara Calendar and is started by the system. It takes no options.");
            return ExitCode::from(2);
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
    let result = runtime.map_err(Failure::from).and_then(|runtime| {
        let result = runtime.block_on(run());
        runtime.shutdown_timeout(Duration::from_secs(1));
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("zohara-calendar-sync: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Failure> {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let bus = zbus::Connection::session().await?;
    let accounts =
        Accounts::open(&bus, &folder("XDG_DATA_HOME", ".local/share")?, &folder("XDG_CACHE_HOME", ".cache")?)?;
    bus.object_server().at(api::PATH, api::Sync1::new(accounts.clone())).await?;
    bus.request_name_with_flags(api::NAME, fdo::RequestNameFlags::DoNotQueue.into()).await?;
    let (mut stop, mut interrupt) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    let work = accounts.clone();
    tokio::select! {
        () = work.run() => {}
        ended = api::tell(bus.clone(), accounts.clone()) => ended?,
        ended = follow(bus, accounts.clone()) => ended?,
        () = idle(accounts) => {}
        _ = stop.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}

/// Starts over when the calendar service does, and when a keyring appears.
/// Also sees whether the calendar's window is open.
async fn follow(bus: zbus::Connection, accounts: Arc<Accounts>) -> zbus::Result<()> {
    const WINDOW: &str = "os.zohara.Calendar";
    let names = fdo::DBusProxy::new(&bus).await?;
    let mut changes = names.receive_name_owner_changed().await?;
    accounts.window(names.name_has_owner(WINDOW.try_into()?).await?);
    while let Some(change) = changes.next().await {
        let change = change.args()?;
        if change.name() == WINDOW {
            accounts.window(change.new_owner().is_some());
        }
        if change.new_owner().is_none() {
            continue;
        }
        match change.name().as_str() {
            "os.zohara.Calendar1" => accounts.give_again(),
            name if name == keyring::Keyring::name() => accounts.fetch_soon(),
            _ => {}
        }
    }
    Ok(())
}

/// Ends when there has been no account for a while. The bus starts it again.
async fn idle(accounts: Arc<Accounts>) {
    let mut empty = Duration::ZERO;
    let step = Duration::from_secs(60);
    while empty < IDLE {
        tokio::time::sleep(step).await;
        empty = if accounts.is_empty() { empty + step } else { Duration::ZERO };
    }
}
