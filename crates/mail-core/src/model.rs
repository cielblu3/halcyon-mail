use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    /// Raw IMAP name, used for SELECT.
    pub name: String,
    /// Role hint for the UI: inbox, sent, drafts, trash, junk, archive or other.
    pub role: String,
    pub selectable: bool,
    /// Hierarchy separator ("/" or "."), for subfolders.
    #[serde(default)]
    pub delimiter: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageSummary {
    pub uid: u32,
    pub from: String,
    pub subject: String,
    /// RFC 3339 date, empty if unknown.
    pub date: String,
    pub seen: bool,
    pub flagged: bool,
    pub size: u32,
    /// Threading headers, used to group conversations.
    pub message_id: String,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub to: String,
    /// Likely has attachments (a multipart/mixed message, or Outlook's X-MS-Has-Attach), judged from
    /// the headers alone so the list needs no extra download.
    #[serde(default)]
    pub has_attachments: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagePage {
    pub folder: String,
    pub total: u32,
    pub page: u32,
    pub page_size: u32,
    pub messages: Vec<MessageSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub filename: String,
    pub content_type: String,
    pub size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageDetail {
    pub uid: u32,
    pub folder: String,
    pub message_id: String,
    pub from: String,
    pub reply_to: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub date: String,
    /// Sanitized HTML, safe to show in a sandboxed iframe. None if the mail is plain text.
    pub html: Option<String>,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub references: Vec<String>,
    /// How to leave the mailing list this message came from (List-Unsubscribe), if it says.
    #[serde(default)]
    pub unsubscribe: Option<Unsubscribe>,
    /// A meeting invitation (or update/cancellation) in the message: its iCalendar text.
    #[serde(default)]
    pub calendar: Option<String>,
}

/// List-Unsubscribe (RFC 2369) and one-click unsubscribe (RFC 8058).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Unsubscribe {
    /// An https:// link: opened in the browser, or POSTed to when `one_click` is set.
    pub http: Option<String>,
    /// A mailto: address (with optional ?subject=...).
    pub mailto: Option<String>,
    /// The sender supports one-click unsubscribe (List-Unsubscribe-Post: List-Unsubscribe=One-Click).
    pub one_click: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OutgoingMessage {
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Message-ID being replied to, for threading.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    /// Overrides the account's display name for this message.
    #[serde(default)]
    pub from_name: Option<String>,
    /// Send from an iCloud alias or custom-domain address instead of the main address.
    #[serde(default)]
    pub from_email: Option<String>,
    /// Formatted body from the editor. `body` is then its plain-text version.
    #[serde(default)]
    pub html: Option<String>,
    /// Message-ID of the draft this was composed from (replaced on save, removed on send).
    #[serde(default)]
    pub draft_id: Option<String>,
    /// Files to attach.
    #[serde(default)]
    pub attachments: Vec<OutgoingAttachment>,
    /// Remind the sender if nobody has replied after this many days.
    #[serde(default)]
    pub follow_up_days: Option<u32>,
    /// An iCalendar object sent along (an answer to an invitation: METHOD:REPLY).
    #[serde(default)]
    pub calendar: Option<String>,
}

/// A file attached in the composer; `data` is base64.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OutgoingAttachment {
    pub filename: String,
    #[serde(default)]
    pub content_type: String,
    pub data: String,
}

/// The bytes of one attachment of a received message.
#[derive(Debug, Clone)]
pub struct AttachmentData {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}
