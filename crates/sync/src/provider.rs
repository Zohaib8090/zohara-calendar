//! What is different between Google and Microsoft when signing in.

use zohara_calendar_client::RemoteCalendar;

use crate::web::{Result, Trouble, get};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Google,
    Microsoft,
}

/// How this program is known to one of them. None of this is a secret that
/// protects anybody: each person's own sign-in does that, and it is in the
/// keyring. It still stays out of the source, because Google asks for that.
#[derive(Clone, Debug)]
pub struct Registration {
    pub id: String,
    pub secret: Option<String>,
}

/// Set when the program is built. In a test build it can also be set later.
fn built_in(name: &str, value: Option<&'static str>) -> Option<String> {
    let later = if cfg!(debug_assertions) { std::env::var(name).ok() } else { None };
    later.or(value.map(str::to_owned)).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

/// Where requests go. Tests put a stand-in here.
fn host(real: &str) -> String {
    let stand_in = if cfg!(debug_assertions) { std::env::var("ZOHARA_CALENDAR_STAND_IN").ok() } else { None };
    match stand_in {
        Some(base) => format!("{base}/{}", real.trim_start_matches("https://")),
        None => real.to_owned(),
    }
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Google, Provider::Microsoft];

    pub fn name(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Microsoft => "microsoft",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.name() == name)
    }

    pub fn registration(self) -> Option<Registration> {
        Some(match self {
            Provider::Google => Registration {
                id: built_in("GOOGLE_CLIENT_ID", option_env!("GOOGLE_CLIENT_ID"))?,
                secret: built_in("GOOGLE_CLIENT_SECRET", option_env!("GOOGLE_CLIENT_SECRET")),
            },
            Provider::Microsoft => {
                Registration { id: built_in("MICROSOFT_CLIENT_ID", option_env!("MICROSOFT_CLIENT_ID"))?, secret: None }
            }
        })
    }

    pub fn sign_in_page(self) -> String {
        host(match self {
            Provider::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Provider::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        })
    }

    pub fn token_page(self) -> String {
        host(match self {
            Provider::Google => "https://oauth2.googleapis.com/token",
            Provider::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        })
    }

    /// Where a sign-in can be ended for good. Microsoft has no such page for
    /// programs.
    pub fn revoke_page(self) -> Option<String> {
        (self == Provider::Google).then(|| host("https://oauth2.googleapis.com/revoke"))
    }

    pub fn data(self) -> String {
        host(match self {
            Provider::Google => "https://www.googleapis.com/calendar/v3",
            Provider::Microsoft => "https://graph.microsoft.com/v1.0",
        })
    }

    /// Reading, and nothing else.
    pub fn scope(self) -> &'static str {
        match self {
            Provider::Google => concat!(
                "https://www.googleapis.com/auth/calendar.calendarlist.readonly ",
                "https://www.googleapis.com/auth/calendar.events.readonly"
            ),
            Provider::Microsoft => "openid profile offline_access https://graph.microsoft.com/Calendars.Read",
        }
    }

    /// Whether the person left every permission ticked.
    pub fn is_enough(self, granted: &str) -> bool {
        let has = |name: &str| {
            granted.split_whitespace().any(|one| one.rsplit('/').next().unwrap_or(one).eq_ignore_ascii_case(name))
        };
        match self {
            Provider::Google => has("calendar.calendarlist.readonly") && has("calendar.events.readonly"),
            Provider::Microsoft => has("Calendars.Read"),
        }
    }

    pub fn extra(self) -> &'static [(&'static str, &'static str)] {
        match self {
            // Without both of these it gives no lasting sign-in the second time.
            Provider::Google => &[("access_type", "offline"), ("prompt", "consent select_account")],
            Provider::Microsoft => &[("response_mode", "query"), ("prompt", "select_account")],
        }
    }

    /// Microsoft allows any port only for this name, Google for the number.
    pub fn redirect(self, port: u16) -> String {
        match self {
            Provider::Google => format!("http://127.0.0.1:{port}"),
            Provider::Microsoft => format!("http://localhost:{port}"),
        }
    }

    pub fn calendars(self, token: &str) -> Result<Found> {
        match self {
            Provider::Google => crate::google::calendars(token),
            Provider::Microsoft => crate::microsoft::calendars(token),
        }
    }
}

/// The calendars of an account, and whose it is.
#[derive(Debug, Default)]
pub struct Found {
    pub owner: String,
    pub calendars: Vec<RemoteCalendar>,
}

/// Reads a list that comes in pages. `next` finds the address of the next.
pub fn pages(
    first: String,
    token: &str,
    prefer: &[&str],
    next: impl Fn(&str, &serde_json::Value) -> Option<String>,
    mut each: impl FnMut(&serde_json::Value),
) -> Result<serde_json::Value> {
    let mut at = first.clone();
    for _ in 0..2_000 {
        let page = get(&at, token, prefer)?;
        each(&page);
        match next(&first, &page) {
            Some(address) => at = address,
            None => return Ok(page),
        }
    }
    Err(Trouble::Failed("The account has more pages than can be read".into()))
}
