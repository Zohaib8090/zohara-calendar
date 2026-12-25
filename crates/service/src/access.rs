//! Who is calling, and what the person has allowed them to do.
//!
//! This holds for apps in a sandbox, whose identity cannot be faked. A normal
//! program runs as the person and could read the file directly, so for those
//! it is a matter of good manners. `apis.md` says so too.

use std::path::{Path, PathBuf};

use zbus::fdo;
use zohara_calendar_client::Error;

pub const ADD: u32 = 1;
pub const BUSY: u32 = 2;
pub const READ: u32 = 4;
pub const CHANGE: u32 = 8;

const LEVELS: [(&str, u32); 4] =
    [("add", ADD), ("busy", BUSY), ("read", READ | BUSY), ("full", ADD | BUSY | READ | CHANGE)];

pub fn level(name: &str) -> Result<u32, Error> {
    let found = LEVELS.iter().find(|(level, _)| *level == name).map(|(_, flags)| *flags);
    found.ok_or_else(|| Error::Invalid("a level is add, busy, read or full".into()))
}

/// The names of the levels that `flags` reaches.
pub fn levels(flags: u32) -> Vec<String> {
    LEVELS.iter().filter(|(_, level)| flags & level == *level).map(|(name, _)| (*name).to_owned()).collect()
}

/// What the question to the person says.
pub fn question(flags: u32) -> &'static str {
    match flags {
        ADD => "add events to your calendar, without seeing the others",
        BUSY => "see when you are busy, but not why",
        f if f & CHANGE != 0 => "see, change and delete everything in your calendar",
        _ => "see everything in your calendar",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// `flatpak:org.example.App` or `/usr/bin/example`.
    pub app: String,
    /// What the person knows it as.
    pub name: String,
    /// One of the calendar's own programs.
    pub own: bool,
    /// One of the desktop's own, put in the system's folder by its package
    /// manager. It may read without asking: the shell shows the calendar.
    pub system: bool,
}

/// Finds out who is behind a name on the bus.
pub async fn identify(bus: &fdo::DBusProxy<'_>, sender: &str) -> Result<Caller, Error> {
    let unknown = || Error::AccessDenied("the calendar cannot tell which app is asking".into());
    let name: zbus::names::BusName<'_> = sender.try_into().map_err(|_| unknown())?;
    let pid =
        bus.get_connection_credentials(name.clone()).await.ok().and_then(|c| c.process_id()).ok_or_else(unknown)?;
    let caller = from_process(Path::new("/proc"), pid, own_folder().as_deref()).ok_or_else(unknown)?;
    // The process could have ended, and its number gone to another one, while
    // it was being looked at. The bus still knows the first one if not.
    let still = bus.get_connection_credentials(name).await.ok().and_then(|c| c.process_id());
    if still == Some(pid) { Ok(caller) } else { Err(unknown()) }
}

/// The folder this service was started from. Its neighbours are its own.
fn own_folder() -> Option<PathBuf> {
    Some(std::fs::canonicalize("/proc/self/exe").ok()?.parent()?.to_owned())
}

fn from_process(proc: &Path, pid: u32, own_folder: Option<&Path>) -> Option<Caller> {
    let process = proc.join(pid.to_string());
    // Every Flatpak has this file, which the app itself cannot change.
    match std::fs::read_to_string(process.join("root/.flatpak-info")) {
        Ok(info) => {
            let id = flatpak_id(&info)?;
            return Some(Caller { app: format!("flatpak:{id}"), name: id, own: false, system: false });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // It is hidden from us, so it may well be a sandbox.
        Err(_) => return None,
    }
    let exe = std::fs::read_link(process.join("exe")).ok()?;
    let exe = exe.to_str()?;
    // An update replaces the file of a program that is still running.
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(exe);
    let path = Path::new(exe);
    let name = path.file_name()?.to_str()?.to_owned();
    let own = path.parent().is_some_and(|folder| Some(folder) == own_folder) && name.starts_with("zohara-calendar");
    let system = !own && path.parent() == Some(Path::new("/usr/bin")) && name.starts_with("zohara-");
    Some(Caller { app: exe.to_owned(), name, own, system })
}

fn flatpak_id(info: &str) -> Option<String> {
    let mut in_section = false;
    for line in info.lines() {
        if let Some(section) = line.strip_prefix('[') {
            in_section = matches!(section, "Application]" | "Runtime]");
        } else if in_section && let Some(id) = line.strip_prefix("name=") {
            let is_id = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            return is_id.then(|| id.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_contain_each_other() {
        assert_eq!(levels(level("full").unwrap()), ["add", "busy", "read", "full"]);
        assert_eq!(levels(level("read").unwrap()), ["busy", "read"]);
        assert_eq!(levels(ADD), ["add"]);
        assert_eq!(levels(0), [""; 0]);
        assert!(level("everything").is_err());
    }

    #[test]
    fn tells_programs_from_sandboxes() {
        let proc = std::env::temp_dir().join(format!("zohara-proc-{}", uuid::Uuid::new_v4()));
        let make = |pid: u32, exe: &str, info: Option<&str>| {
            let root = proc.join(pid.to_string()).join("root");
            std::fs::create_dir_all(&root).unwrap();
            std::os::unix::fs::symlink(exe, proc.join(pid.to_string()).join("exe")).unwrap();
            if let Some(info) = info {
                std::fs::write(root.join(".flatpak-info"), info).unwrap();
            }
        };
        make(1, "/usr/bin/python3", None);
        make(2, "/usr/bin/zohara-calendar (deleted)", None);
        make(3, "/home/x/zohara-calendar", None);
        // A sandbox that dresses up as one of ours is still a sandbox.
        make(4, "/usr/bin/zohara-calendar", Some("[Application]\nname=org.example.App\n[Instance]\nname=x\n"));
        make(7, "/usr/bin/zohara-shell", None);
        make(8, "/usr/bin/zohara-shell", Some("[Application]\nname=org.example.App\n"));
        make(5, "/usr/bin/x", Some("[Instance]\nname=org.example.App\n"));
        let who = |pid| from_process(&proc, pid, Some(Path::new("/usr/bin")));
        assert_eq!(
            who(1).unwrap(),
            Caller { app: "/usr/bin/python3".into(), name: "python3".into(), own: false, system: false }
        );
        assert!(who(2).unwrap().own);
        assert!(!who(3).unwrap().own && !who(3).unwrap().system);
        let sandbox = who(4).unwrap();
        assert_eq!((sandbox.app.as_str(), sandbox.own), ("flatpak:org.example.App", false));
        let shell = from_process(&proc, 7, Some(Path::new("/home/x"))).unwrap();
        assert!(shell.system && !shell.own);
        assert!(!who(8).unwrap().system);
        assert_eq!(who(5), None);
        assert_eq!(who(6), None);
        std::fs::remove_dir_all(&proc).unwrap();
    }
}
