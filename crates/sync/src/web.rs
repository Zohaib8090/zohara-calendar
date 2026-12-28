//! Requests to the internet, and what can go wrong with them.

use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

/// The most that one answer may hold.
const MAX_ANSWER: u64 = 64 << 20;
/// Between the beginnings of two requests, whichever account they are for.
/// Google allows a person ten a second and Microsoft more; this is four.
const PACE: Duration = Duration::from_millis(250);
/// The longest wait that is believed when the other side asks for one.
const MAX_WAIT: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// No connection. Worth another try soon.
    Offline(String),
    /// Too many requests, or trouble on the other side. Nothing may be asked
    /// for at least this long.
    Busy(Duration),
    /// The person has to sign in again.
    SignIn,
    /// The other side has forgotten where we were. Start from the beginning.
    Gone,
    /// The keyring is locked, missing or refuses.
    Keyring(String),
    Failed(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Trouble::Offline(why) | Trouble::Keyring(why) | Trouble::Failed(why) => f.write_str(why),
            Trouble::Busy(_) => f.write_str("There were too many requests, so the calendar waits a little"),
            Trouble::SignIn => f.write_str("Please sign in again"),
            Trouble::Gone => f.write_str("The account has to be read from the beginning"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Trouble>;

fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(90)))
            .timeout_connect(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            // A sign-in must never follow a redirect to somebody else.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(concat!("ZoharaCalendar/", env!("CARGO_PKG_VERSION")))
            .build()
            .into()
    })
}

/// An answer that the other side meant, whatever it says.
pub struct Answer {
    pub status: u16,
    pub json: Value,
    /// How long the other side wants to be left alone.
    wait: Duration,
}

/// Waits until it is this request's turn, so that they never come in a burst.
fn pace() {
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    let turn = {
        let mut next = NEXT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let turn = next.map_or(now, |next| next.max(now));
        *next = Some(turn + PACE);
        turn
    };
    std::thread::sleep(turn - now);
}

/// `Retry-After` is a number of seconds, or the moment to come back at.
fn wait(header: &str, now: jiff::Timestamp) -> Duration {
    let header = header.trim();
    let seconds = header.parse::<f64>().ok().filter(|seconds| seconds.is_finite()).or_else(|| {
        let at = jiff::fmt::rfc2822::parse(header).ok()?.timestamp();
        Some(at.as_second().saturating_sub(now.as_second()) as f64)
    });
    Duration::from_secs_f64(seconds.unwrap_or(0.0).clamp(0.0, MAX_WAIT.as_secs_f64()))
}

fn read(done: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Answer> {
    let offline = |error: ureq::Error| Trouble::Offline(format!("No connection: {error}"));
    let mut done = done.map_err(offline)?;
    let status = done.status().as_u16();
    let header = done.headers().get("retry-after").and_then(|value| value.to_str().ok());
    let wait = wait(header.unwrap_or(""), jiff::Timestamp::now());
    let bytes = done.body_mut().with_config().limit(MAX_ANSWER).read_to_vec().map_err(offline)?;
    Ok(Answer { status, json: serde_json::from_slice(&bytes).unwrap_or(Value::Null), wait })
}

pub fn post_form(url: &str, form: &[(&str, &str)]) -> Result<Answer> {
    pace();
    let answer = read(agent().post(url).send_form(form.iter().copied()))?;
    if answer.status == 429 || answer.status >= 500 {
        return Err(Trouble::Busy(answer.wait));
    }
    Ok(answer)
}

/// Reads something as the person. `prefer` is a header of Microsoft's.
pub fn get(url: &str, token: &str, prefer: &[&str]) -> Result<Value> {
    let mut request = agent().get(url).header("Authorization", format!("Bearer {token}"));
    for prefer in prefer {
        request = request.header("Prefer", *prefer);
    }
    pace();
    let answer = read(request.call())?;
    match answer.status {
        200 if answer.json.is_object() => Ok(answer.json),
        401 => Err(Trouble::SignIn),
        410 => Err(Trouble::Gone),
        status => {
            let error = &answer.json["error"];
            let reason = error["errors"][0]["reason"].as_str().or(error["code"].as_str()).unwrap_or("");
            let words = error["message"].as_str().unwrap_or("no reason given");
            let words: String = words.chars().filter(|c| !c.is_control()).take(200).collect();
            // Too many requests, which Google also calls forbidden.
            let reason = reason.to_ascii_lowercase();
            let too_many = ["ratelimit", "quotaexceeded", "dailylimit"].iter().any(|word| reason.contains(word));
            if status == 429 || status >= 500 || too_many {
                return Err(Trouble::Busy(answer.wait));
            }
            Err(Trouble::Failed(format!("The account refused ({status}): {words}")))
        }
    }
}

/// Writes a part of an address so that nothing in it can end the part.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        let code = text.get(at + 1..at + 3).and_then(|two| u8::from_str_radix(two, 16).ok());
        match (bytes[at], code) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
                continue;
            }
            (b'+', _) => out.push(b' '),
            (byte, _) => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    let query: Vec<String> = query.iter().map(|(key, value)| format!("{key}={}", escape(value))).collect();
    format!("{base}?{}", query.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_as_long_as_it_is_told() {
        let now: jiff::Timestamp = "2026-12-28T18:00:00Z".parse().unwrap();
        let seconds = |header| wait(header, now).as_secs();
        assert_eq!((seconds("120"), seconds(" 0 "), seconds("")), (120, 0, 0));
        assert_eq!(seconds("Mon, 28 Dec 2026 18:05:00 GMT"), 300);
        assert_eq!((seconds("Mon, 28 Dec 2026 17:00:00 GMT"), seconds("soon"), seconds("-5")), (0, 0, 0));
        assert_eq!((seconds("99999999999"), seconds("inf")), (86_400, 0));
    }

    #[test]
    fn never_in_a_burst() {
        let begin = Instant::now();
        (0..4).for_each(|_| pace());
        assert!(begin.elapsed() >= PACE * 3);
    }

    #[test]
    fn addresses_go_there_and_back() {
        for text in ["a b&c=d/é?#%", "", "100%", "x%2"] {
            assert_eq!(unescape(&escape(text)), text);
        }
        assert_eq!(unescape("a+b%20c%zz%"), "a b c%zz%");
        assert_eq!(address("https://x/y", &[("a", "1&2"), ("b", "")]), "https://x/y?a=1%262&b=");
    }
}
