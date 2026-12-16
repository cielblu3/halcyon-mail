//! Stores the app-specific password in Windows Credential Manager
//! (Keychain on macOS, Secret Service on Linux).
use anyhow::Result;

const SERVICE: &str = "icloud-mail-rs";

pub fn save_password(email: &str, password: &str) -> Result<()> {
    keyring::Entry::new(SERVICE, email)?.set_password(password)?;
    Ok(())
}

pub fn load_password(email: &str) -> Result<Option<String>> {
    match keyring::Entry::new(SERVICE, email)?.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn delete_password(email: &str) -> Result<()> {
    match keyring::Entry::new(SERVICE, email)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
