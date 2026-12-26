//! Signing in with the person's own browser. This program never sees a
//! password: the browser comes back to a page on this computer with a code,
//! which is good once, and only together with a number that never left here.

use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::provider::{Provider, Registration};
use crate::web::{Result, Trouble, address, post_form, unescape};

/// How long the browser may take.
const PATIENCE: Duration = Duration::from_secs(15 * 60);

/// A pass that opens the calendar for about an hour.
#[derive(Clone)]
pub struct Pass {
    pub token: String,
    pub until: Instant,
}

pub struct SignedIn {
    pub pass: Pass,
    /// What new passes are made from. This is what the keyring keeps.
    pub lasting: String,
    /// The address, when the answer says it.
    pub owner: Option<String>,
}

pub struct SignIn {
    provider: Provider,
    registration: Registration,
    ports: Vec<TcpListener>,
    redirect: String,
    state: String,
    verifier: String,
}

fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let number = three.iter().fold(0u32, |sum, byte| sum << 8 | u32::from(*byte)) << (8 * (3 - three.len()));
        for at in 0..=three.len() {
            out.push(LETTERS[(number >> (18 - 6 * at) & 63) as usize] as char);
        }
    }
    out
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut number, mut bits) = (Vec::new(), 0u32, 0);
    for byte in text.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        number = (number << 6 | u32::from(value)) & 0xff_ffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((number >> bits) as u8);
        }
    }
    Some(out)
}

impl SignIn {
    pub async fn begin(provider: Provider) -> Result<Self> {
        let missing = || Trouble::Failed("This build cannot connect to that service yet".into());
        let registration = provider.registration().ok_or_else(missing)?;
        let failed = |error: std::io::Error| Trouble::Failed(format!("The sign-in could not begin: {error}"));
        // Only this computer can reach these.
        let first = TcpListener::bind(("127.0.0.1", 0)).await.map_err(failed)?;
        let port = first.local_addr().map_err(failed)?.port();
        let mut ports = vec![first];
        // A browser may take "localhost" to be the newer kind of address.
        ports.extend(TcpListener::bind(("::1", port)).await);
        let redirect = provider.redirect(port);
        Ok(SignIn { provider, registration, ports, redirect, state: random(), verifier: random() })
    }

    pub fn page(&self) -> String {
        let challenge = base64(&Sha256::digest(&self.verifier));
        let mut query = vec![
            ("client_id", &*self.registration.id),
            ("redirect_uri", &*self.redirect),
            ("response_type", "code"),
            ("scope", self.provider.scope()),
            ("state", &*self.state),
            ("code_challenge", &*challenge),
            ("code_challenge_method", "S256"),
        ];
        query.extend(self.provider.extra());
        address(&self.provider.sign_in_page(), &query)
    }

    /// Waits until the browser comes back, and finishes the sign-in.
    pub async fn finish(self) -> Result<SignedIn> {
        let code = tokio::time::timeout(PATIENCE, self.code()).await;
        let code = code.map_err(|_| Trouble::Failed("Nobody signed in, so the calendar stopped waiting".into()))??;
        let work = move || {
            let mut form = vec![
                ("client_id", &*self.registration.id),
                ("grant_type", "authorization_code"),
                ("code", &*code),
                ("redirect_uri", &*self.redirect),
                ("code_verifier", &*self.verifier),
            ];
            if let Some(secret) = &self.registration.secret {
                form.push(("client_secret", secret));
            }
            let answer = post_form(&self.provider.token_page(), &form)?;
            let json = answer.json;
            let pass = read_pass(&json).ok_or_else(|| refused(&json))?;
            if !self.provider.is_enough(json["scope"].as_str().unwrap_or("")) {
                let words = "Seeing your calendar was not allowed. Connect again and leave every box ticked";
                return Err(Trouble::Failed(words.into()));
            }
            let lasting = json["refresh_token"].as_str().ok_or_else(|| refused(&json))?.to_owned();
            Ok(SignedIn { pass, lasting, owner: owner(&json) })
        };
        away(work).await
    }

    async fn code(&self) -> Result<String> {
        loop {
            let (first, second) = (self.ports.first(), self.ports.get(1));
            let accept = async |port: Option<&TcpListener>| match port {
                Some(port) => port.accept().await,
                None => std::future::pending().await,
            };
            let come = tokio::select! {
                come = accept(first) => come,
                come = accept(second) => come,
            };
            let Ok((stream, _)) = come else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let talk = tokio::time::timeout(Duration::from_secs(5), self.talk(stream)).await;
            if let Ok(Some(answer)) = talk {
                return answer;
            }
        }
    }

    /// Answers one request. Anything but the sign-in coming back is ignored.
    async fn talk(&self, mut stream: TcpStream) -> Option<Result<String>> {
        let (mut head, mut part) = (Vec::new(), [0; 4096]);
        while !head.windows(4).any(|end| end == b"\r\n\r\n") {
            let count = stream.read(&mut part).await.ok()?;
            if count == 0 || head.len() > 32_768 {
                return None;
            }
            head.extend_from_slice(&part[..count]);
        }
        let head = String::from_utf8_lossy(&head);
        let path = head.strip_prefix("GET ")?.split(' ').next()?;
        let query = path.split_once('?').map_or("", |(_, query)| query);
        let field = |name: &str| {
            let mut all = query.split('&').filter_map(|one| one.split_once('='));
            all.find(|(key, _)| *key == name).map(|(_, value)| unescape(value))
        };
        if field("state").as_deref() != Some(&self.state) {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return None;
        }
        let answer = match (field("code"), field("error").as_deref()) {
            (Some(code), None) => Ok(code),
            (_, Some("access_denied" | "consent_required" | "interaction_required")) => {
                let detail = field("error_description").unwrap_or_default();
                // Microsoft's numbers for "ask your administrator".
                let admin = ["AADSTS90094", "AADSTS65004", "AADSTS900941"].iter().any(|code| detail.contains(code));
                Err(Trouble::Failed(if admin && !detail.contains("65004") {
                    "Your work or school has to allow this first. Ask whoever looks after its accounts".into()
                } else {
                    "The sign-in was cancelled in the browser".into()
                }))
            }
            _ => Err(Trouble::Failed("The sign-in did not work. Please try again".into())),
        };
        let (title, text) = match &answer {
            Ok(_) => ("You are signed in", "Calendar is fetching your events. You can close this page.".to_owned()),
            Err(error) => ("Not connected", format!("{error}. You can close this page.")),
        };
        let page = format!(
            "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
             <title>{title}</title><style>:root{{color-scheme:light dark}}body{{font:16px/1.5 Inter,sans-serif;\
             margin:18vh auto 0;max-width:26rem;padding:0 1.5rem}}h1{{font-size:1.35rem;margin:0 0 .3rem}}\
             p{{margin:0;opacity:.75}}</style><h1>{title}</h1><p>{text}</p>"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n",
            page.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(page.as_bytes()).await;
        let _ = stream.shutdown().await;
        Some(answer)
    }
}

fn read_pass(json: &Value) -> Option<Pass> {
    let token = json["access_token"].as_str()?.to_owned();
    let seconds = json["expires_in"].as_u64().unwrap_or(3600).clamp(60, 86_400);
    // A little early, so that it does not end in the middle of something.
    Some(Pass { token, until: Instant::now() + Duration::from_secs(seconds - seconds.min(600) / 5) })
}

fn refused(json: &Value) -> Trouble {
    let error = json["error"].as_str().unwrap_or("no answer");
    let error: String = error.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect();
    Trouble::Failed(format!("The sign-in was refused ({error})"))
}

/// The address in the note about the person that comes with a sign-in. It
/// came straight from the other side, so its signature needs no check.
fn owner(json: &Value) -> Option<String> {
    let note = json["id_token"].as_str()?.split('.').nth(1)?;
    let note: Value = serde_json::from_slice(&from_base64(note)?).ok()?;
    let name = note["email"].as_str().or(note["preferred_username"].as_str())?;
    Some(name.to_owned()).filter(|name| name.contains('@'))
}

/// Makes a new pass from the lasting sign-in. Microsoft replaces that one
/// too, and the new one has to be kept.
pub fn renew(provider: Provider, lasting: &str) -> Result<(Pass, Option<String>)> {
    let missing = || Trouble::Failed("This build cannot connect to that service".into());
    let registration = provider.registration().ok_or_else(missing)?;
    let mut form = vec![("client_id", &*registration.id), ("grant_type", "refresh_token"), ("refresh_token", lasting)];
    if let Some(secret) = &registration.secret {
        form.push(("client_secret", secret));
    }
    if provider == Provider::Microsoft {
        form.push(("scope", provider.scope()));
    }
    let json = post_form(&provider.token_page(), &form)?.json;
    if let Some(pass) = read_pass(&json) {
        let lasting = json["refresh_token"].as_str().filter(|new| *new != lasting).map(str::to_owned);
        return Ok((pass, lasting));
    }
    match json["error"].as_str() {
        Some("invalid_grant" | "interaction_required" | "consent_required" | "login_required") => Err(Trouble::SignIn),
        _ => Err(refused(&json)),
    }
}

/// Ends the sign-in on the other side, where that is possible.
pub fn revoke(provider: Provider, lasting: &str) -> Result<()> {
    if let Some(page) = provider.revoke_page() {
        post_form(&page, &[("token", lasting)])?;
    }
    Ok(())
}

/// Does something that waits, such as a request, without holding anybody up.
pub async fn away<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|_| Err(Trouble::Failed("Something went wrong inside the calendar".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_for_addresses() {
        for text in ["", "a", "ab", "abc", "\u{1F4C5} x?>"] {
            assert_eq!(from_base64(&base64(text.as_bytes())).unwrap(), text.as_bytes());
        }
        // From the standard that this follows, RFC 7636.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(base64(&Sha256::digest(verifier)), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert!(random().len() >= 43 && random() != random());
    }

    #[test]
    fn whose_it_is() {
        let note = base64(br#"{"preferred_username":"sara@example.com"}"#);
        assert_eq!(owner(&serde_json::json!({ "id_token": format!("x.{note}.y") })).unwrap(), "sara@example.com");
        assert_eq!(owner(&serde_json::json!({ "id_token": "x" })), None);
    }
}
