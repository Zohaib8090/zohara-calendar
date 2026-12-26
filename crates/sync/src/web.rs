//! Requests to the internet, and what can go wrong with them.

use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

/// The most that one answer may hold.
const MAX_ANSWER: u64 = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// No connection, or the other side is busy. Worth another try soon.
    Offline(String),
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
}

fn read(done: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Answer> {
    let offline = |error: ureq::Error| Trouble::Offline(format!("No connection: {error}"));
    let mut done = done.map_err(offline)?;
    let status = done.status().as_u16();
    let bytes = done.body_mut().with_config().limit(MAX_ANSWER).read_to_vec().map_err(offline)?;
    Ok(Answer { status, json: serde_json::from_slice(&bytes).unwrap_or(Value::Null) })
}

pub fn post_form(url: &str, form: &[(&str, &str)]) -> Result<Answer> {
    let answer = read(agent().post(url).send_form(form.iter().copied()))?;
    if answer.status == 429 || answer.status >= 500 {
        return Err(Trouble::Offline(format!("The other side is busy ({})", answer.status)));
    }
    Ok(answer)
}

/// Reads something as the person. `prefer` is a header of Microsoft's.
pub fn get(url: &str, token: &str, prefer: &[&str]) -> Result<Value> {
    let mut request = agent().get(url).header("Authorization", format!("Bearer {token}"));
    for prefer in prefer {
        request = request.header("Prefer", *prefer);
    }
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
            if status == 429 || status >= 500 || reason.to_ascii_lowercase().contains("ratelimit") {
                return Err(Trouble::Offline(format!("The other side is busy ({status})")));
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
    fn addresses_go_there_and_back() {
        for text in ["a b&c=d/é?#%", "", "100%", "x%2"] {
            assert_eq!(unescape(&escape(text)), text);
        }
        assert_eq!(unescape("a+b%20c%zz%"), "a b c%zz%");
        assert_eq!(address("https://x/y", &[("a", "1&2"), ("b", "")]), "https://x/y?a=1%262&b=");
    }
}
