//! Stores the app-specific password (or, for Outlook.com, the Microsoft refresh token)
//! in Windows Credential Manager (Keychain on macOS, Secret Service on Linux).
//!
//! Windows limits one credential to 1280 characters, and Microsoft refresh tokens can be
//! longer, so long secrets are split over a few entries ("email#1", "email#2", ...).
use anyhow::Result;

const SERVICE: &str = "icloud-mail-rs";
const CHUNK: usize = 1000;
const MARK: &str = "\u{1}chunks:";

fn entry(user: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, user)?)
}

fn get(user: &str) -> Result<Option<String>> {
    match entry(user)?.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn remove(user: &str) -> Result<()> {
    match entry(user)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Splits a secret into chunks of at most CHUNK characters.
pub fn split(secret: &str) -> Vec<String> {
    let chars: Vec<char> = secret.chars().collect();
    chars.chunks(CHUNK).map(|c| c.iter().collect()).collect()
}

fn chunk_count(stored: &str) -> Option<usize> {
    stored.strip_prefix(MARK).and_then(|n| n.parse().ok())
}

fn remove_chunks(email: &str) -> Result<()> {
    if let Some(n) = get(email)?.as_deref().and_then(chunk_count) {
        for i in 1..=n {
            remove(&format!("{email}#{i}"))?;
        }
    }
    Ok(())
}

pub fn save_password(email: &str, password: &str) -> Result<()> {
    remove_chunks(email)?;
    if password.chars().count() <= CHUNK {
        return entry(email)?.set_password(password).map_err(Into::into);
    }
    let parts = split(password);
    for (i, p) in parts.iter().enumerate() {
        entry(&format!("{email}#{}", i + 1))?.set_password(p)?;
    }
    entry(email)?.set_password(&format!("{MARK}{}", parts.len()))?;
    Ok(())
}

pub fn load_password(email: &str) -> Result<Option<String>> {
    let Some(stored) = get(email)? else { return Ok(None) };
    let Some(n) = chunk_count(&stored) else { return Ok(Some(stored)) };
    let mut out = String::new();
    for i in 1..=n {
        match get(&format!("{email}#{i}"))? {
            Some(p) => out.push_str(&p),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

pub fn delete_password(email: &str) -> Result<()> {
    remove_chunks(email)?;
    remove(email)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_secrets_split_into_small_chunks() {
        let s: String = "ab€".repeat(900);
        let parts = super::split(&s);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.chars().count() <= super::CHUNK));
        assert_eq!(parts.concat(), s);
        assert_eq!(super::chunk_count("\u{1}chunks:3"), Some(3));
        assert_eq!(super::chunk_count("an app password"), None);
    }
}
