use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::ExitCode;

use tokio::signal::unix::{SignalKind, signal};
use zohara_calendar_service::api::{self, Shared};
use zohara_calendar_service::backup::{self, Recovery};
use zohara_calendar_service::state::State;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// `~/.local/share/zohara/calendar`
fn folder() -> Result<PathBuf, Failure> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"));
    Ok(data.or_else(home).ok_or("there is no home folder")?.join("zohara/calendar"))
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("zohara-calendar-service {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(_) => {
            eprintln!("This keeps the events of Zohara Calendar and is started by the system. It takes no options.");
            return ExitCode::from(2);
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
    let result = runtime.map_err(Failure::from).and_then(|runtime| {
        let result = runtime.block_on(run());
        runtime.shutdown_timeout(std::time::Duration::from_secs(2));
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("zohara-calendar-service: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Failure> {
    // Nobody but the person may read what this writes.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let folder = folder()?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let (store, recovery) = tokio::task::block_in_place(|| backup::open(&folder))?;
    let shared = Shared::new(State { store }, folder);

    let bus = zbus::Connection::session().await?;
    api::serve(&bus, &shared).await?;
    let message = match recovery {
        Recovery::NotNeeded => None,
        Recovery::From(day) => {
            Some(format!("The calendar file was damaged. Your events are back as they were on {day}."))
        }
        Recovery::Empty => Some("The calendar file was damaged and there was no copy to restore.".to_owned()),
    };
    if let Some(message) = message {
        let bus = bus.clone();
        tokio::spawn(async move {
            let kept = "The damaged file was kept in the calendar’s folder.";
            api::report(&bus, "Your calendar was repaired", &format!("{message} {kept}")).await;
        });
    }
    let (mut stop, mut interrupt) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    tokio::select! {
        ended = api::remind(bus.clone(), shared.clone()) => ended?,
        ended = api::follow_place(bus.clone(), shared.clone()) => ended?,
        ended = api::forget_callers(bus, shared) => ended?,
        _ = stop.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}
