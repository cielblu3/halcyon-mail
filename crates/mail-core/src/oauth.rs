//! Microsoft sign-in (OAuth 2.0 authorization code + PKCE) for Outlook.com, Hotmail and Live
//! accounts, which no longer accept app passwords for IMAP/SMTP.
//!
//! The app opens the Microsoft sign-in page in the browser, receives the code on a loopback
//! address (http://localhost:<port>), and keeps only the refresh token, in Credential Manager.
//! Access tokens last about an hour; they are kept in memory and renewed when needed.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use ring::rand::SecureRandom;

use crate::{Account, secrets};

pub const AUTHORITY: &str = "https://login.microsoftonline.com/common/oauth2/v2.0";
pub const SCOPES: &str = "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access";
/// Calendars and contacts live in Microsoft Graph, which needs access tokens of its own.
pub const GRAPH_SCOPES: &str = "https://graph.microsoft.com/Calendars.ReadWrite https://graph.microsoft.com/Contacts.ReadWrite offline_access";

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Random URL-safe text (for the PKCE verifier and the state value).
pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    ring::rand::SystemRandom::new().fill(&mut buf).expect("system random");
    b64url(&buf)
}

/// S256 challenge for a PKCE verifier.
pub fn challenge(verifier: &str) -> String {
    b64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref())
}

/// Percent-encodes for URLs and form bodies.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads `key` from a query string like "code=...&state=...".
pub fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| decode(v))
    })
}

/// The browser page that asks the user to sign in.
pub fn authorize_url(client_id: &str, redirect: &str, challenge: &str, state: &str, login_hint: &str) -> String {
    format!(
        "{AUTHORITY}/authorize?client_id={}&response_type=code&redirect_uri={}&response_mode=query&scope={}\
         &code_challenge={challenge}&code_challenge_method=S256&state={state}&login_hint={}&prompt=select_account",
        encode(client_id),
        encode(redirect),
        // Asked for together, so the person agrees once; tokens are then fetched for each part.
        encode(&format!("{SCOPES} {}", GRAPH_SCOPES.trim_end_matches(" offline_access"))),
        encode(login_hint)
    )
}

pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_in: u64,
}

async fn token_request(form: &str) -> Result<Tokens> {
    let r = crate::carddav::http(
        "POST",
        &format!("{AUTHORITY}/token"),
        "Content-Type: application/x-www-form-urlencoded\r\nAccept: application/json\r\n",
        form,
    )
    .await?;
    let v: serde_json::Value = serde_json::from_str(&r.body).map_err(|_| anyhow!("Microsoft sign-in answered HTTP {}", r.status))?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        let desc = v.get("error_description").and_then(|d| d.as_str()).unwrap_or("").lines().next().unwrap_or("");
        bail!("Microsoft sign-in failed: {e}. {desc}");
    }
    let access = v.get("access_token").and_then(|a| a.as_str()).ok_or_else(|| anyhow!("Microsoft sent no access token"))?;
    Ok(Tokens {
        access: access.to_string(),
        refresh: v.get("refresh_token").and_then(|a| a.as_str()).map(str::to_string),
        expires_in: v.get("expires_in").and_then(|e| e.as_u64().or_else(|| e.as_str().and_then(|s| s.parse().ok()))).unwrap_or(3600),
    })
}

/// Swaps the code from the browser for tokens.
pub async fn exchange_code(client_id: &str, code: &str, verifier: &str, redirect: &str) -> Result<Tokens> {
    let form = format!(
        "client_id={}&grant_type=authorization_code&code={}&redirect_uri={}&code_verifier={}&scope={}",
        encode(client_id),
        encode(code),
        encode(redirect),
        encode(verifier),
        encode(SCOPES)
    );
    token_request(&form).await
}

pub async fn refresh(client_id: &str, refresh_token: &str, scopes: &str) -> Result<Tokens> {
    let form = format!(
        "client_id={}&grant_type=refresh_token&refresh_token={}&scope={}",
        encode(client_id),
        encode(refresh_token),
        encode(scopes)
    );
    token_request(&form).await
}

static CACHE: Mutex<Option<HashMap<String, (String, Instant)>>> = Mutex::new(None);

/// Remembers a fresh access token for an address.
pub fn remember(email: &str, t: &Tokens) {
    remember_as(email.to_lowercase(), t);
}

fn graph_key(email: &str) -> String {
    format!("{}\0graph", email.to_lowercase())
}

fn remember_as(key: String, t: &Tokens) {
    let until = Instant::now() + Duration::from_secs(t.expires_in.saturating_sub(300).max(60));
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (t.access.clone(), until));
}

pub fn forget(email: &str) {
    if let Some(m) = CACHE.lock().unwrap().as_mut() {
        m.remove(&email.to_lowercase());
        m.remove(&graph_key(email));
    }
}

/// A valid access token for an OAuth account (`account.password` holds the refresh token).
/// Saves the new refresh token when Microsoft rotates it.
pub async fn access_token(account: &Account) -> Result<String> {
    token_for(account, account.email.to_lowercase(), SCOPES).await
}

/// An access token for the account's calendars and contacts.
pub async fn graph_token(account: &Account) -> Result<String> {
    token_for(account, graph_key(&account.email), GRAPH_SCOPES).await
}

async fn token_for(account: &Account, key: String, scopes: &str) -> Result<String> {
    if let Some((tok, until)) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key).cloned()) {
        if Instant::now() < until {
            return Ok(tok);
        }
    }
    let client_id = account.oauth_client.as_deref().filter(|c| !c.is_empty()).ok_or_else(|| anyhow!("No Microsoft app ID is set for {}", account.email))?;
    // The refresh token in the account may be stale if it was rotated: prefer the stored one.
    let stored = secrets::load_password(&account.email).ok().flatten();
    let rt = stored.as_deref().unwrap_or(&account.password);
    let t = refresh(client_id, rt, scopes).await.map_err(|e| anyhow!("{e} Open Settings › Accounts and choose Sign In Again."))?;
    if let Some(new_rt) = &t.refresh {
        if new_rt != rt {
            let _ = secrets::save_password(&account.email, new_rt);
        }
    }
    remember_as(key, &t);
    Ok(t.access)
}

/// SASL XOAUTH2 string (before base64): "user=...\x01auth=Bearer ...\x01\x01".
pub fn xoauth2(user: &str, token: &str) -> String {
    format!("user={user}\x01auth=Bearer {token}\x01\x01")
}

pub struct XOAuth2(pub String);

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        // A second challenge carries the error as JSON; answering empty ends the exchange.
        std::mem::take(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_urls() {
        // RFC 7636 appendix B
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random_token(32).len(), 43);
        assert_eq!(encode("a b/c@d"), "a%20b%2Fc%40d");
        assert_eq!(query_param("code=M.C1%2Fx&state=abc", "code").as_deref(), Some("M.C1/x"));
        assert_eq!(query_param("error=access_denied&error_description=The+user+said+no", "error_description").as_deref(), Some("The user said no"));
        let u = authorize_url("cid", "http://localhost:5000", "ch", "st", "me@outlook.com");
        assert!(u.contains("graph.microsoft.com%2FContacts.ReadWrite") && u.contains("redirect_uri=http%3A%2F%2Flocalhost%3A5000") && u.contains("offline_access") && u.contains("login_hint=me%40outlook.com"));
        assert_eq!(xoauth2("me@outlook.com", "T"), "user=me@outlook.com\x01auth=Bearer T\x01\x01");
    }
}
