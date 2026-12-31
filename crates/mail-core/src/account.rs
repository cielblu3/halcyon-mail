use serde::{Deserialize, Serialize};

pub const IMAP_HOST: &str = "imap.mail.me.com";
pub const IMAP_PORT: u16 = 993;
pub const SMTP_HOST: &str = "smtp.mail.me.com";
pub const SMTP_PORT: u16 = 587;

/// A mail account. `password` is an app-specific password (iCloud: https://account.apple.com,
/// Sign-In and Security). Server settings default to iCloud, so older saved accounts keep working.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    /// Full address, e.g. name@icloud.com. Used as From address and, unless `login` is set, to sign in.
    pub email: String,
    /// Display name shown to recipients.
    pub display_name: String,
    #[serde(skip_serializing)]
    pub password: String,
    /// Provider key: icloud, gmail, yahoo, fastmail or imap (custom).
    pub provider: String,
    /// User name for IMAP/SMTP when it isn't the email address.
    pub login: Option<String>,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// Whether the app must save a copy of sent mail itself (iCloud doesn't; Gmail does it on its own).
    pub save_sent: bool,
    /// Microsoft app (client) ID for accounts that sign in with Microsoft instead of a password.
    /// For those, `password` holds the refresh token.
    pub oauth_client: Option<String>,
    /// Calendar and contacts servers (https addresses) of a custom account, if it has them.
    pub caldav_url: Option<String>,
    pub carddav_url: Option<String>,
}

impl Default for Account {
    fn default() -> Self {
        Self {
            email: String::new(),
            display_name: String::new(),
            password: String::new(),
            provider: "icloud".into(),
            login: None,
            imap_host: IMAP_HOST.into(),
            imap_port: IMAP_PORT,
            smtp_host: SMTP_HOST.into(),
            smtp_port: SMTP_PORT,
            save_sent: true,
            oauth_client: None,
            caldav_url: None,
            carddav_url: None,
        }
    }
}

/// Server settings for a provider that supports app passwords.
pub struct Preset {
    pub provider: &'static str,
    pub name: &'static str,
    pub imap: (&'static str, u16),
    pub smtp: (&'static str, u16),
    pub save_sent: bool,
    /// Where to create an app password.
    pub help: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset { provider: "icloud", name: "iCloud", imap: (IMAP_HOST, IMAP_PORT), smtp: (SMTP_HOST, SMTP_PORT), save_sent: true, help: "https://account.apple.com" },
    Preset { provider: "gmail", name: "Gmail", imap: ("imap.gmail.com", 993), smtp: ("smtp.gmail.com", 587), save_sent: false, help: "https://myaccount.google.com/apppasswords" },
    Preset { provider: "yahoo", name: "Yahoo Mail", imap: ("imap.mail.yahoo.com", 993), smtp: ("smtp.mail.yahoo.com", 587), save_sent: true, help: "https://login.yahoo.com/account/security" },
    Preset { provider: "outlook", name: "Outlook / Microsoft 365", imap: ("outlook.office365.com", 993), smtp: ("smtp-mail.outlook.com", 587), save_sent: false, help: "https://account.microsoft.com" },
    Preset { provider: "fastmail", name: "Fastmail", imap: ("imap.fastmail.com", 993), smtp: ("smtp.fastmail.com", 587), save_sent: true, help: "https://app.fastmail.com/settings/security/apps" },
];

/// Guesses the provider from the address (icloud.com, me.com, mac.com, gmail.com, ...).
pub fn guess_provider(email: &str) -> &'static str {
    let domain = email.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
    match domain.as_str() {
        "icloud.com" | "me.com" | "mac.com" => "icloud",
        "gmail.com" | "googlemail.com" => "gmail",
        "yahoo.com" | "ymail.com" | "rocketmail.com" => "yahoo",
        "fastmail.com" | "fastmail.fm" => "fastmail",
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" | "passport.com" => "outlook",
        d if d.starts_with("hotmail.") || d.starts_with("outlook.") || d.starts_with("live.") => "outlook",
        d if d.starts_with("yahoo.") => "yahoo",
        _ => "icloud", // custom domains on iCloud+ are the common case for this app
    }
}

impl Account {
    /// An account using a provider's preset servers.
    pub fn with_preset(email: &str, display_name: &str, password: &str, provider: &str) -> Account {
        let p = PRESETS.iter().find(|p| p.provider == provider).unwrap_or(&PRESETS[0]);
        // Work and school addresses (Microsoft 365) send through their own server name.
        let smtp_host = if p.provider == "outlook" && guess_provider(email) != "outlook" { "smtp.office365.com" } else { p.smtp.0 };
        Account {
            email: email.into(),
            display_name: display_name.into(),
            password: password.into(),
            provider: p.provider.into(),
            login: None,
            imap_host: p.imap.0.into(),
            imap_port: p.imap.1,
            smtp_host: smtp_host.into(),
            smtp_port: p.smtp.1,
            save_sent: p.save_sent,
            oauth_client: None,
            caldav_url: None,
            carddav_url: None,
        }
    }

    /// Whether this account signs in with Microsoft (OAuth) rather than a password.
    pub fn uses_oauth(&self) -> bool {
        self.provider == "outlook"
    }

    /// Where this account's calendars are (CalDAV), unless it uses Microsoft Graph.
    pub fn caldav_root(&self) -> Option<&str> {
        match self.provider.as_str() {
            "icloud" => Some(crate::caldav::ICLOUD_CALDAV),
            "yahoo" => Some("https://caldav.calendar.yahoo.com/"),
            "fastmail" => Some("https://caldav.fastmail.com/dav/"),
            _ => self.caldav_url.as_deref().filter(|u| !u.is_empty()),
        }
    }

    /// Where this account's contacts are (CardDAV), unless it uses Microsoft Graph.
    pub fn carddav_root(&self) -> Option<&str> {
        match self.provider.as_str() {
            "icloud" => Some(crate::carddav::ICLOUD_CARDDAV),
            "yahoo" => Some("https://carddav.address.yahoo.com/"),
            "fastmail" => Some("https://carddav.fastmail.com/dav/"),
            _ => self.carddav_url.as_deref().filter(|u| !u.is_empty()),
        }
    }

    pub fn has_calendars(&self) -> bool {
        self.uses_oauth() || self.caldav_root().is_some()
    }

    pub fn has_contacts(&self) -> bool {
        self.uses_oauth() || self.carddav_root().is_some()
    }

    /// The user name to sign in with.
    pub fn login_name(&self) -> &str {
        self.login.as_deref().filter(|l| !l.is_empty()).unwrap_or(&self.email)
    }

    /// Friendly provider name for the UI.
    pub fn provider_name(&self) -> &str {
        PRESETS.iter().find(|p| p.provider == self.provider).map(|p| p.name).unwrap_or("IMAP")
    }
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("email", &self.email)
            .field("provider", &self.provider)
            .field("imap_host", &self.imap_host)
            .field("password", &"<hidden>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_defaults() {
        let old: Account = serde_json::from_str(r#"{"email":"a@icloud.com","display_name":"A"}"#).unwrap();
        assert_eq!((old.imap_host.as_str(), old.smtp_port, old.save_sent), (IMAP_HOST, 587, true));
        let g = Account::with_preset("x@gmail.com", "X", "pw", guess_provider("x@gmail.com"));
        assert_eq!((g.imap_host.as_str(), g.save_sent, g.login_name()), ("imap.gmail.com", false, "x@gmail.com"));
        assert_eq!(guess_provider("me@custom.example"), "icloud");
        assert_eq!(guess_provider("y@yahoo.co.uk"), "yahoo");
        assert_eq!(guess_provider("z@hotmail.co.uk"), "outlook");
        assert_eq!(Account::with_preset("z@contoso.com", "Z", "rt", "outlook").smtp_host, "smtp.office365.com");
        let o = Account::with_preset("z@outlook.com", "Z", "rt", "outlook");
        assert!(o.has_calendars() && o.caldav_root().is_none() && !g.has_calendars() && !g.has_contacts());
        assert!(o.uses_oauth() && !o.save_sent && o.smtp_host == "smtp-mail.outlook.com");
    }
}
