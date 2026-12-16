use serde::{Deserialize, Serialize};

pub const IMAP_HOST: &str = "imap.mail.me.com";
pub const IMAP_PORT: u16 = 993;
pub const SMTP_HOST: &str = "smtp.mail.me.com";
pub const SMTP_PORT: u16 = 587;

/// An iCloud Mail account. `password` must be an app-specific password
/// generated at https://account.apple.com (Sign-In and Security).
#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    /// Full address, e.g. name@icloud.com. Used as login and From address.
    pub email: String,
    /// Display name shown to recipients.
    pub display_name: String,
    #[serde(skip_serializing)]
    pub password: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("password", &"<hidden>")
            .finish()
    }
}
