use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, Result, anyhow};
use async_imap::types::{Fetch, Flag, NameAttribute};
use futures::TryStreamExt;
use mail_parser::{Address, MessageParser, MimeHeaders};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, pki_types::ServerName};

use crate::account::Account;
use crate::model::*;

pub(crate) type Session = async_imap::Session<TlsStream<TcpStream>>;

/// A long-lived IMAP connection that remembers which mailbox is selected,
/// so repeated actions in the same folder skip the SELECT round trip.
#[derive(Default)]
struct Conn {
    session: Mutex<Option<Session>>,
    selected: StdMutex<Option<String>>,
}

const CACHE_SIZE: usize = 300;

/// Parsed messages kept in memory so reopening (or a prefetched message) is instant.
#[derive(Default)]
struct BodyCache {
    map: HashMap<(String, u32), MessageDetail>,
    order: VecDeque<(String, u32)>,
}

impl BodyCache {
    fn get(&self, folder: &str, uid: u32) -> Option<MessageDetail> {
        self.map.get(&(folder.to_string(), uid)).cloned()
    }
    fn contains(&self, folder: &str, uid: u32) -> bool {
        self.map.contains_key(&(folder.to_string(), uid))
    }
    fn put(&mut self, d: MessageDetail) {
        let key = (d.folder.clone(), d.uid);
        if self.map.insert(key.clone(), d).is_none() {
            self.order.push_back(key);
            while self.order.len() > CACHE_SIZE {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }
    fn remove(&mut self, folder: &str, uid: u32) {
        self.map.remove(&(folder.to_string(), uid));
    }
}

/// Two IMAP connections: `fg` answers what the user clicks, `bg` prefetches
/// message bodies and stores flag changes, so neither waits on the other.
pub struct ImapClient {
    account: Account,
    fg: Conn,
    bg: Conn,
    cache: StdMutex<BodyCache>,
    folders: StdMutex<Option<Vec<Folder>>>,
}

/// Runs `$body` with a connected session of `$conn`; on failure reconnects once and retries.
macro_rules! with_session {
    ($self:ident . $conn:ident, $s:ident, $sel:ident => $body:expr) => {{
        let conn = &$self.$conn;
        let mut guard = conn.session.lock().await;
        let mut attempt = 0;
        loop {
            if guard.is_none() {
                *conn.selected.lock().unwrap() = None;
                *guard = Some(connect(&$self.account).await?);
            }
            let $s = guard.as_mut().unwrap();
            let $sel = &conn.selected;
            // A connection that silently died (Wi-Fi dropped, PC woke from sleep) must not hang forever.
            let result = match tokio::time::timeout(std::time::Duration::from_secs(90), async { $body }).await {
                Ok(r) => r,
                Err(_) => Err(anyhow!("The mail server didn't answer in time")),
            };
            match result {
                Ok(v) => break Ok(v),
                Err(e) if attempt == 0 => {
                    tracing_drop(&e);
                    *guard = None;
                    attempt += 1;
                }
                Err(e) => {
                    *guard = None;
                    break Err(e);
                }
            }
        }
    }};
}

/// SELECTs `folder` unless it is already the selected mailbox on this connection.
async fn select_cached(s: &mut Session, selected: &StdMutex<Option<String>>, folder: &str) -> Result<()> {
    if selected.lock().unwrap().as_deref() == Some(folder) {
        return Ok(());
    }
    *selected.lock().unwrap() = None;
    s.select(folder).await?;
    *selected.lock().unwrap() = Some(folder.to_string());
    Ok(())
}

/// Parses a raw RFC 5322 message into what the reader shows.
/// The attachments shown to the user, in a stable order (index = position in this list).
fn listed_attachments<'a>(m: &'a mail_parser::Message<'a>) -> impl Iterator<Item = AttachmentData> + 'a {
    m.attachments()
        .filter(|a| a.content_id().is_none() || !a.is_binary() || a.attachment_name().is_some())
        .map(|a| AttachmentData {
            filename: safe_filename(a.attachment_name().unwrap_or("attachment")),
            content_type: a
                .content_type()
                .map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")))
                .unwrap_or_else(|| "application/octet-stream".into()),
            data: a.contents().to_vec(),
        })
}

/// A file name that is safe to save on Windows: no folders, no reserved characters.
pub fn safe_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut out: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    out = out.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if out.is_empty() || reserved.contains(&stem.as_str()) {
        out = format!("attachment {out}").trim().to_string();
    }
    if out.chars().count() > 150 {
        out = out.chars().rev().take(150).collect::<Vec<_>>().into_iter().rev().collect();
    }
    out
}

/// Parses a message we already hold (one just sent) into what the reader shows.
pub fn parse_message(folder: &str, uid: u32, raw: &[u8]) -> Result<MessageDetail> {
    detail_from_raw(folder, uid, raw)
}

fn detail_from_raw(folder: &str, uid: u32, raw: &[u8]) -> Result<MessageDetail> {
    let m = MessageParser::default()
        .parse(raw)
        .ok_or_else(|| anyhow!("Could not parse message"))?;
    // Only real text/html parts count as HTML; mail-parser can also synthesize
    // HTML from plain text, which we don't want.
    let html = m
        .html_part(0)
        .filter(|p| p.is_text_html())
        .and_then(|_| m.body_html(0))
        // Pictures go in after cleaning, so megabytes of them don't have to pass through the sanitizer.
        .map(|h| inline_cid_images(&sanitize_html(&h), &m));
    let attachments = listed_attachments(&m)
        .map(|a| Attachment {
            filename: a.filename,
            content_type: a.content_type,
            size: a.data.len(),
        })
        .collect();
    Ok(MessageDetail {
        uid,
        folder: folder.to_string(),
        message_id: m.message_id().map(|id| format!("<{id}>")).unwrap_or_default(),
        from: fmt_addr(m.from()).join(", "),
        reply_to: fmt_addr(m.reply_to().or(m.from())).join(", "),
        to: fmt_addr(m.to()),
        cc: fmt_addr(m.cc()),
        subject: m.subject().unwrap_or("(no subject)").to_string(),
        date: m.date().map(|d| d.to_rfc3339()).unwrap_or_default(),
        html,
        text: m.body_text(0).map(|t| t.into_owned()).unwrap_or_default(),
        attachments,
        references: m
            .references()
            .as_text_list()
            .map(|l| l.iter().map(|r| format!("<{r}>")).collect())
            .unwrap_or_default(),
        unsubscribe: parse_unsubscribe(m.header_raw("List-Unsubscribe"), m.header_raw("List-Unsubscribe-Post")),
        calendar: invitation(&m),
    })
}

/// The iCalendar part of a meeting invitation (text/calendar, or an attached .ics with a METHOD).
fn invitation(m: &mail_parser::Message<'_>) -> Option<String> {
    for p in &m.parts {
        let is_cal = p.content_type().is_some_and(|c| {
            let t = format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")).to_ascii_lowercase();
            t == "text/calendar" || t == "application/ics"
        }) || p.attachment_name().is_some_and(|n| n.to_ascii_lowercase().ends_with(".ics"));
        if !is_cal {
            continue;
        }
        let text = String::from_utf8_lossy(p.contents()).to_string();
        if crate::ics::method(&text).is_some() && text.contains("BEGIN:VEVENT") {
            return Some(text);
        }
    }
    None
}

/// Reads List-Unsubscribe: "<https://...>, <mailto:...>" (angle brackets, comma separated).
pub fn parse_unsubscribe(list: Option<&str>, post: Option<&str>) -> Option<crate::model::Unsubscribe> {
    let list = list?;
    let mut out = crate::model::Unsubscribe::default();
    for part in list.split('<').skip(1) {
        let Some(end) = part.find('>') else { continue };
        let url: String = part[..end].chars().filter(|c| !c.is_whitespace()).collect();
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("https://") && out.http.is_none() {
            out.http = Some(url);
        } else if lower.starts_with("mailto:") && out.mailto.is_none() {
            out.mailto = Some(url);
        }
    }
    out.one_click = out.http.is_some()
        && post.is_some_and(|p| p.to_ascii_lowercase().replace(char::is_whitespace, "").contains("list-unsubscribe=one-click"));
    (out.http.is_some() || out.mailto.is_some()).then_some(out)
}

fn tracing_drop(e: &anyhow::Error) {
    eprintln!("IMAP error, reconnecting: {e:#}");
}

pub(crate) async fn connect(account: &Account) -> Result<Session> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)] // ring provider: no extra C toolchain needed on Windows
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let host = account.imap_host.as_str();
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(15), TcpStream::connect((host, account.imap_port)))
        .await
        .map_err(|_| anyhow!("Could not reach {host} (timed out)"))?
        .with_context(|| format!("Could not reach {host}"))?;
    let tls = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from(host.to_string())?, tcp)
        .await
        .with_context(|| format!("TLS handshake with {host} failed"))?;
    let mut client = async_imap::Client::new(tls);
    client
        .read_response()
        .await?
        .ok_or_else(|| anyhow!("The mail server closed the connection before greeting"))?;
    if account.uses_oauth() {
        let token = crate::oauth::access_token(account).await?;
        return match client.authenticate("XOAUTH2", crate::oauth::XOAuth2(crate::oauth::xoauth2(account.login_name(), &token))).await {
            Ok(s) => Ok(s),
            Err((e, _)) => {
                crate::oauth::forget(&account.email);
                Err(anyhow!("Microsoft refused the sign-in ({e}). Check that IMAP is turned on in Outlook settings (Mail › Forwarding and IMAP); for a work or school account, ask your IT admin."))
            }
        };
    }
    client
        .login(account.login_name(), &account.password)
        .await
        .map_err(|(e, _)| anyhow!("Sign-in failed ({e}). Use an app-specific password, not your regular {} password.", account.provider_name()))
}

fn role_of(name: &str, attrs: &[NameAttribute<'_>]) -> &'static str {
    for a in attrs {
        match a {
            NameAttribute::Sent => return "sent",
            NameAttribute::Drafts => return "drafts",
            NameAttribute::Trash => return "trash",
            NameAttribute::Junk => return "junk",
            NameAttribute::Archive => return "archive",
            _ => {}
        }
    }
    match name.to_ascii_lowercase().as_str() {
        "inbox" => "inbox",
        "sent messages" => "sent",
        "drafts" => "drafts",
        "deleted messages" => "trash",
        "junk" => "junk",
        "archive" => "archive",
        "snoozed" => "snoozed",
        _ => "other",
    }
}

fn fmt_addr(a: Option<&Address<'_>>) -> Vec<String> {
    let Some(a) = a else { return vec![] };
    a.iter()
        .map(|x| match (x.name(), x.address()) {
            (Some(n), Some(e)) => format!("{n} <{e}>"),
            (None, Some(e)) => e.to_string(),
            (Some(n), None) => n.to_string(),
            (None, None) => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn summary_from(f: &Fetch) -> Option<MessageSummary> {
    let uid = f.uid?;
    let header = f.header().unwrap_or_default();
    let parsed = MessageParser::default().parse_headers(header);
    let (from, subject, date) = match &parsed {
        Some(m) => (
            fmt_addr(m.from()).join(", "),
            m.subject().unwrap_or("(no subject)").to_string(),
            m.date().map(|d| d.to_rfc3339()).unwrap_or_default(),
        ),
        None => (String::new(), "(unreadable)".into(), String::new()),
    };
    let ids = |h: &mail_parser::HeaderValue| -> Vec<String> {
        h.as_text_list().map(|v| v.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
    };
    let (message_id, in_reply_to, references, to) = match &parsed {
        Some(m) => (
            m.message_id().unwrap_or_default().to_string(),
            ids(m.in_reply_to()),
            ids(m.references()),
            fmt_addr(m.to()).join(", "),
        ),
        None => Default::default(),
    };
    let flags: Vec<Flag<'_>> = f.flags().collect();
    Some(MessageSummary {
        uid,
        from,
        subject,
        date,
        seen: flags.contains(&Flag::Seen),
        flagged: flags.contains(&Flag::Flagged),
        size: f.size.unwrap_or(0),
        message_id,
        in_reply_to,
        references,
        to,
        has_attachments: false,
    })
}


/// True when the message structure has a real attachment: a part marked as an attachment, an
/// attached email, or a file part. Pictures shown inside the message (with a Content-ID) and the
/// text/HTML bodies don't count.
pub(crate) fn has_real_attachment(b: &async_imap::imap_proto::BodyStructure<'_>) -> bool {
    use async_imap::imap_proto::BodyStructure as B;
    let disp = |c: &async_imap::imap_proto::BodyContentCommon<'_>| c.disposition.as_ref().map(|d| d.ty.to_ascii_lowercase());
    match b {
        B::Multipart { bodies, .. } => bodies.iter().any(has_real_attachment),
        B::Message { .. } => true,
        B::Text { common, .. } => disp(common).as_deref() == Some("attachment"),
        B::Basic { common, other, .. } => {
            let sub = common.ty.subtype.to_ascii_lowercase();
            if sub.ends_with("signature") || sub == "pgp-encrypted" { return false; }
            if disp(common).as_deref() == Some("attachment") { return true; }
            // Inline pictures referenced from the HTML carry a Content-ID.
            other.id.is_none()
        }
    }
}

/// Fills in `has_attachments` from BODYSTRUCTURE, as a separate request so a server reply the
/// parser can't read never stops the list from loading.
pub(crate) async fn mark_attachments(s: &mut Session, msgs: &mut [MessageSummary]) {
    if msgs.is_empty() { return; }
    let set = uid_set(&msgs.iter().map(|m| m.uid).collect::<Vec<_>>());
    let Ok(stream) = s.uid_fetch(&set, "(UID BODYSTRUCTURE)").await else { return };
    let Ok(fetches) = stream.try_collect::<Vec<Fetch>>().await else { return };
    let found: std::collections::HashMap<u32, bool> = fetches
        .iter()
        .filter_map(|f| Some((f.uid?, f.bodystructure().is_some_and(has_real_attachment))))
        .collect();
    for m in msgs.iter_mut() {
        if let Some(v) = found.get(&m.uid) { m.has_attachments = *v; }
    }
}

/// Quotes text for an IMAP SEARCH: removes line breaks and escapes `"` and `\\`.
pub fn imap_quote(s: &str) -> String {
    let clean: String = s.trim().chars().filter(|c| *c != '\r' && *c != '\n').collect();
    format!("\"{}\"", clean.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Compact IMAP UID set, e.g. `1:3,7,9:10`.
pub fn uid_set(uids: &[u32]) -> String {
    let mut v: Vec<u32> = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start;
        while i + 1 < v.len() && v[i + 1] == end + 1 { i += 1; end = v[i]; }
        out.push(if start == end { start.to_string() } else { format!("{start}:{end}") });
        i += 1;
    }
    out.join(",")
}

/// Sanitizes HTML mail: removes scripts, event handlers, forms and embeds,
/// but keeps the styling (style attributes and <style> blocks) that makes
/// newsletters and receipts look right. Remote images are NOT removed here;
/// the UI blocks them with a per-message Content-Security-Policy until the
/// user allows them.
/// The <title> (and other head-only text) is dropped, so it does not show up as a stray line above the mail.
pub fn sanitize_html(html: &str) -> String {
    let mut b = ammonia::Builder::default();
    b.url_schemes(["http", "https", "mailto", "data", "tel", "cid"].into())
        .add_tags(["style", "center", "font", "big", "small", "u", "s", "strike", "hr", "span", "div"])
        .rm_clean_content_tags(["style"])
        .add_clean_content_tags(["title", "noscript", "template"])
        .add_generic_attributes([
            "style", "class", "id", "align", "valign", "bgcolor", "background", "width", "height",
            "border", "cellpadding", "cellspacing", "color", "face", "size", "dir", "role",
        ])
        .add_tag_attributes("img", ["src", "srcset", "alt", "width", "height"])
        .add_tag_attributes("a", ["href", "name", "target"])
        .id_prefix(Some("m-"))
        .strip_comments(true)
        .link_rel(Some("noopener noreferrer"));
    b.clean(html).to_string()
}

/// Shown where a message points at an embedded picture it doesn't contain.
const BLANK_IMAGE: &str = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

/// Replaces `cid:` references in sanitized HTML with data: URLs taken from the message's
/// inline parts, so embedded pictures (logos, signatures) show up.
fn inline_cid_images(html: &str, m: &mail_parser::Message<'_>) -> String {
    use base64::Engine;
    if !html.contains("cid:") {
        return html.to_string();
    }
    let mut parts: HashMap<&str, &mail_parser::MessagePart<'_>> = HashMap::new();
    for p in m.parts.iter().filter(|p| p.is_binary()) {
        if let Some(cid) = p.content_id() {
            parts.entry(cid.trim_matches(|c| c == '<' || c == '>')).or_insert(p);
        }
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("cid:") {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        // Only in an attribute value or a CSS url(), never in the text of the message.
        let is_url = ["=\"", "(", "('", "(\"", "(&quot;"].iter().any(|p| before.ends_with(p));
        if !is_url {
            out.push_str("cid:");
            rest = &tail[4..];
            continue;
        }
        let mut end = tail.find(['"', '\'', ')', '<', '>', ' ']).unwrap_or(tail.len());
        if let Some(q) = tail[..end].find("&quot;") {
            end = q;
        }
        let id = tail[4..end].replace("&amp;", "&");
        let part = parts.get(id.as_str()).or_else(|| parts.get(percent_decode(&id).as_str()));
        match part {
            Some(p) => {
                let ctype = p
                    .content_type()
                    .map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")))
                    .filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || "/+-.".contains(c)))
                    .unwrap_or_else(|| "application/octet-stream".into());
                out.push_str(&format!("data:{ctype};base64,"));
                base64::engine::general_purpose::STANDARD.encode_string(p.contents(), &mut out);
            }
            None => out.push_str(BLANK_IMAGE),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Decodes %XX escapes (some senders write `cid:logo%40mail`).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl ImapClient {
    pub fn new(account: Account) -> Self {
        Self {
            account,
            fg: Conn::default(),
            bg: Conn::default(),
            cache: StdMutex::new(BodyCache::default()),
            folders: StdMutex::new(None),
        }
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    /// Connects and signs in, to validate credentials.
    pub async fn check_login(&self) -> Result<()> {
        let mut guard = self.fg.session.lock().await;
        *guard = Some(connect(&self.account).await?);
        *self.fg.selected.lock().unwrap() = None;
        Ok(())
    }

    pub async fn folders(&self) -> Result<Vec<Folder>> {
        let list = self.fetch_folders().await?;
        *self.folders.lock().unwrap() = Some(list.clone());
        Ok(list)
    }

    /// The mailbox with a given role (sent, drafts, trash...), from the cached list when possible.
    async fn folder_for(&self, role: &str, fallback: &str) -> Result<String> {
        let cached = self.folders.lock().unwrap().clone();
        let list = match cached {
            Some(l) => l,
            None => self.folders().await?,
        };
        Ok(list.into_iter().find(|f| f.role == role).map(|f| f.name).unwrap_or_else(|| fallback.into()))
    }

    async fn fetch_folders(&self) -> Result<Vec<Folder>> {
        with_session!(self.fg, s, _sel => async {
            let names: Vec<_> = s.list(Some(""), Some("*")).await?.try_collect().await?;
            let mut out: Vec<Folder> = names
                .iter()
                .map(|n| Folder {
                    name: n.name().to_string(),
                    role: role_of(n.name(), n.attributes()).to_string(),
                    selectable: !n.attributes().contains(&NameAttribute::NoSelect),
                    delimiter: n.delimiter().map(|d| d.to_string()),
                })
                .collect();
            let order = |r: &str| ["inbox", "drafts", "sent", "archive", "junk", "trash"]
                .iter().position(|x| *x == r).unwrap_or(99);
            out.sort_by(|a, b| order(&a.role).cmp(&order(&b.role)).then(a.name.cmp(&b.name)));
            Ok::<_, anyhow::Error>(out)
        }.await)
    }

    /// Newest-first page of message headers. Page 0 is the most recent.
    pub async fn list_messages(&self, folder: &str, page: u32, page_size: u32) -> Result<MessagePage> {
        with_session!(self.fg, s, sel => async {
            *sel.lock().unwrap() = None;
            let mb = s.select(folder).await?;
            *sel.lock().unwrap() = Some(folder.to_string());
            let total = mb.exists;
            let mut messages = Vec::new();
            let end = total.saturating_sub(page * page_size);
            if end > 0 {
                let start = end.saturating_sub(page_size).max(1);
                let fetches: Vec<Fetch> = s
                    .fetch(format!("{start}:{end}"), "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER])")
                    .await?
                    .try_collect()
                    .await?;
                let mut fetches = fetches;
                fetches.sort_by(|a, b| b.message.cmp(&a.message));
                messages = fetches.iter().filter_map(summary_from).collect();
                mark_attachments(s, &mut messages).await;
            }
            Ok::<_, anyhow::Error>(MessagePage { folder: folder.to_string(), total, page, page_size, messages })
        }.await)
    }

    /// Makes sure a mailbox exists (creates it if needed) and returns its name.
    pub async fn ensure_folder(&self, name: &str) -> Result<String> {
        let list = self.folders().await?;
        if let Some(f) = list.iter().find(|f| f.name.eq_ignore_ascii_case(name)) {
            return Ok(f.name.clone());
        }
        with_session!(self.fg, s, _sel => async {
            s.create(name).await?;
            Ok::<_, anyhow::Error>(())
        }.await)?;
        let _ = self.folders().await;
        Ok(name.to_string())
    }

    /// Creates a new mailbox. `name` is the full name, parent path included.
    pub async fn create_folder(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() { return Err(anyhow!("Enter a name for the folder")); }
        let list = self.folders().await?;
        if list.iter().any(|f| f.name.eq_ignore_ascii_case(name)) {
            return Err(anyhow!("A folder called \"{name}\" already exists"));
        }
        with_session!(self.fg, s, _sel => async {
            s.create(name).await?;
            Ok::<_, anyhow::Error>(())
        }.await)?;
        let _ = self.folders().await;
        Ok(())
    }

    /// Renames a mailbox you made (its subfolders move with it).
    pub async fn rename_folder(&self, from: &str, to: &str) -> Result<()> {
        let to = to.trim();
        if to.is_empty() { return Err(anyhow!("Enter a name for the folder")); }
        if from == to { return Ok(()); }
        let list = self.folders().await?;
        match list.iter().find(|f| f.name == from) {
            None => return Err(anyhow!("That folder no longer exists")),
            Some(f) if f.role != "other" => return Err(anyhow!("Built-in mailboxes can't be renamed")),
            _ => {}
        }
        if list.iter().any(|f| f.name.eq_ignore_ascii_case(to) && f.name != from) {
            return Err(anyhow!("A folder called \"{to}\" already exists"));
        }
        with_session!(self.fg, s, sel => async {
            if sel.lock().unwrap().is_some() {
                let _ = s.close().await;
                *sel.lock().unwrap() = None;
            }
            s.rename(from, to).await?;
            Ok::<_, anyhow::Error>(())
        }.await)?;
        let _ = self.folders().await;
        Ok(())
    }

    /// Deletes a mailbox you made, and its subfolders. Their messages are moved to Trash first.
    /// Returns how many messages went to Trash.
    pub async fn delete_folder(&self, name: &str) -> Result<u32> {
        let list = self.folders().await?;
        match list.iter().find(|f| f.name == name) {
            None => return Err(anyhow!("That folder no longer exists")),
            Some(f) if f.role != "other" => return Err(anyhow!("Built-in mailboxes can't be deleted")),
            _ => {}
        }
        let trash = self.folder_for("trash", "Deleted Messages").await?;
        // Subfolders first, deepest first, then the folder itself.
        let mut doomed: Vec<Folder> = list
            .iter()
            .filter(|f| f.name == name || f.delimiter.as_deref().is_some_and(|d| f.name.starts_with(&format!("{name}{d}"))))
            .cloned()
            .collect();
        if doomed.iter().any(|f| f.role != "other") {
            return Err(anyhow!("This folder holds a built-in mailbox and can't be deleted"));
        }
        doomed.sort_by(|a, b| b.name.len().cmp(&a.name.len()));
        let moved = with_session!(self.fg, s, sel => async {
            let mut moved = 0u32;
            for f in &doomed {
                if f.selectable {
                    *sel.lock().unwrap() = None;
                    let mb = s.select(&f.name).await?;
                    if mb.exists > 0 {
                        s.copy("1:*", &trash).await?;
                        moved += mb.exists;
                    }
                    let _ = s.close().await;
                }
                s.delete(&f.name).await?;
            }
            Ok::<_, anyhow::Error>(moved)
        }.await)?;
        let _ = self.folders().await;
        Ok(moved)
    }

    /// UIDs in `folder` of the message with this Message-ID.
    pub async fn find_by_message_id(&self, folder: &str, message_id: &str) -> Result<Vec<u32>> {
        let id = format!("<{}>", message_id.trim().trim_matches(|c| c == '<' || c == '>'));
        self.search_uids(folder, &format!("HEADER Message-ID {}", imap_quote(&id))).await
    }

    /// Newest messages in `folder` from any of these senders.
    pub async fn from_any(&self, folder: &str, senders: &[String], limit: usize) -> Result<Vec<MessageSummary>> {
        let list: Vec<String> = senders.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).take(30).map(|s| format!("FROM {}", imap_quote(s))).collect();
        let Some(mut query) = list.last().cloned() else { return Ok(Vec::new()) };
        for t in list.iter().rev().skip(1) {
            query = format!("OR {t} {query}");
        }
        let uids = self.search_uids(folder, &query).await?;
        self.summaries(folder, uids, limit).await
    }

    /// Downloads one attachment (by its index in `MessageDetail::attachments`).
    pub async fn attachment(&self, folder: &str, uid: u32, index: usize) -> Result<AttachmentData> {
        let raw = self.raw(folder, uid).await?;
        let m = MessageParser::default().parse(&raw).ok_or_else(|| anyhow!("Could not parse message"))?;
        listed_attachments(&m).nth(index).ok_or_else(|| anyhow!("Attachment not found"))
    }

    /// Downloads all attachments of a message.
    pub async fn attachments(&self, folder: &str, uid: u32) -> Result<Vec<AttachmentData>> {
        let raw = self.raw(folder, uid).await?;
        let m = MessageParser::default().parse(&raw).ok_or_else(|| anyhow!("Could not parse message"))?;
        Ok(listed_attachments(&m).collect())
    }

    pub async fn raw(&self, folder: &str, uid: u32) -> Result<Vec<u8>> {
        with_session!(self.fg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let fetches: Vec<Fetch> = s.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])").await?.try_collect().await?;
            let body = fetches
                .iter()
                .find(|f| f.uid == Some(uid))
                .and_then(|f| f.body())
                .ok_or_else(|| anyhow!("Message not found"))?;
            Ok::<_, anyhow::Error>(body.to_vec())
        }.await)
    }

    /// Searches a mailbox on the server (sender, recipients, subject and, where
    /// iCloud allows it, the body). Newest first, at most `limit` results.
    pub async fn search(&self, folder: &str, query: &str, limit: usize) -> Result<Vec<MessageSummary>> {
        let q = imap_quote(query);
        if q == "\"\"" { return Ok(Vec::new()); }
        let full = format!("CHARSET UTF-8 OR OR OR FROM {q} TO {q} SUBJECT {q} BODY {q}");
        let basic = format!("CHARSET UTF-8 OR OR FROM {q} TO {q} SUBJECT {q}");
        let uids = match self.search_uids(folder, &full).await {
            Ok(u) => u,
            Err(_) => self.search_uids(folder, &basic).await?,
        };
        self.summaries(folder, uids, limit).await
    }

    /// Messages in `folder` that belong to the same conversation as any of `message_ids`
    /// (they reply to or reference one of them, or are one of them).
    pub async fn related(&self, folder: &str, message_ids: &[String]) -> Result<Vec<MessageSummary>> {
        let ids: Vec<&String> = message_ids.iter().filter(|m| !m.is_empty()).take(6).collect();
        if ids.is_empty() { return Ok(Vec::new()); }
        let mut terms: Vec<String> = Vec::new();
        for id in ids {
            let q = imap_quote(&format!("<{}>", id.trim_matches(|c| c == '<' || c == '>')));
            terms.push(format!("HEADER Message-ID {q}"));
            terms.push(format!("HEADER In-Reply-To {q}"));
            terms.push(format!("HEADER References {q}"));
        }
        let mut query = terms.pop().unwrap();
        while let Some(t) = terms.pop() {
            query = format!("OR {t} {query}");
        }
        let uids = self.search_uids(folder, &query).await?;
        self.summaries(folder, uids, 50).await
    }

    /// Headers of the newest `count` messages in a mailbox, fetched on the background
    /// connection so it never slows down what the user is doing.
    pub async fn recent(&self, folder: &str, count: usize) -> Result<Vec<MessageSummary>> {
        let uids = self.search_uids(folder, "ALL").await?;
        self.summaries(folder, uids, count).await
    }

    async fn search_uids(&self, folder: &str, query: &str) -> Result<Vec<u32>> {
        with_session!(self.bg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let found = s.uid_search(query).await?;
            Ok::<_, anyhow::Error>(found.into_iter().collect::<Vec<u32>>())
        }.await)
    }

    /// How many messages in `folder` reply to the message with this Message-ID.
    pub async fn replies_to(&self, folder: &str, message_id: &str) -> Result<usize> {
        let id = format!("<{}>", message_id.trim().trim_matches(|c| c == '<' || c == '>'));
        let q = imap_quote(&id);
        Ok(self.search_uids(folder, &format!("OR HEADER In-Reply-To {q} HEADER References {q}")).await?.len())
    }

    async fn summaries(&self, folder: &str, mut uids: Vec<u32>, limit: usize) -> Result<Vec<MessageSummary>> {
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        if uids.is_empty() { return Ok(Vec::new()); }
        let set = uid_set(&uids);
        with_session!(self.bg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let fetches: Vec<Fetch> = s
                .uid_fetch(&set, "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER])")
                .await?
                .try_collect()
                .await?;
            let mut out: Vec<MessageSummary> = fetches.iter().filter_map(summary_from).collect();
            mark_attachments(s, &mut out).await;
            out.sort_by(|a, b| b.uid.cmp(&a.uid));
            Ok::<_, anyhow::Error>(out)
        }.await)
    }

    /// Downloads and parses a full message (or returns it from the cache).
    /// Does not change its read state.
    pub async fn get_message(&self, folder: &str, uid: u32) -> Result<MessageDetail> {
        if let Some(d) = self.cache.lock().unwrap().get(folder, uid) {
            return Ok(d);
        }
        let raw = with_session!(self.fg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let fetches: Vec<Fetch> = s.uid_fetch(uid.to_string(), "BODY.PEEK[]").await?.try_collect().await?;
            let raw = fetches
                .iter()
                .find_map(|f| f.body().map(<[u8]>::to_vec))
                .ok_or_else(|| anyhow!("Message {uid} not found"))?;
            Ok::<_, anyhow::Error>(raw)
        }.await)?;
        let detail = detail_from_raw(folder, uid, &raw)?;
        self.cache.lock().unwrap().put(detail.clone());
        Ok(detail)
    }

    /// Downloads messages the user is likely to open next, on the background
    /// connection, so opening them is instant. Returns how many were fetched.
    /// A message body already in the memory cache, if any.
    pub fn cached_detail(&self, folder: &str, uid: u32) -> Option<MessageDetail> {
        self.cache.lock().unwrap().get(folder, uid)
    }

    pub async fn prefetch(&self, folder: &str, uids: &[u32]) -> Result<usize> {
        let wanted: Vec<u32> = {
            let cache = self.cache.lock().unwrap();
            uids.iter().copied().filter(|u| !cache.contains(folder, *u)).take(20).collect()
        };
        if wanted.is_empty() {
            return Ok(0);
        }
        let set = wanted.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
        let raws: Vec<(u32, Vec<u8>)> = with_session!(self.bg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let fetches: Vec<Fetch> = s.uid_fetch(&set, "(UID BODY.PEEK[])").await?.try_collect().await?;
            Ok::<_, anyhow::Error>(
                fetches.iter().filter_map(|f| Some((f.uid?, f.body()?.to_vec()))).collect(),
            )
        }.await)?;
        let n = raws.len();
        for (uid, raw) in raws {
            if let Ok(d) = detail_from_raw(folder, uid, &raw) {
                self.cache.lock().unwrap().put(d);
            }
        }
        Ok(n)
    }

    pub async fn set_seen(&self, folder: &str, uid: u32, seen: bool) -> Result<()> {
        self.set_flag(folder, &[uid], "\\Seen", seen).await
    }
    /// Add or remove a flag (e.g. `\Seen`, `\Flagged`) on many messages.
    pub async fn set_flag(&self, folder: &str, uids: &[u32], flag: &str, on: bool) -> Result<()> {
        if uids.is_empty() { return Ok(()); }
        let op = format!("{}FLAGS.SILENT ({})", if on { "+" } else { "-" }, flag);
        let set = uid_set(uids);
        with_session!(self.bg, s, sel => async {
            select_cached(s, sel, folder).await?;
            let _: Vec<_> = s.uid_store(&set, &op).await?.try_collect().await?;
            Ok::<_, anyhow::Error>(())
        }.await)
    }
    pub async fn delete(&self, folder: &str, uid: u32) -> Result<()> {
        self.delete_many(folder, &[uid]).await
    }
    /// Move messages to Trash; inside Trash they are removed for good.
    pub async fn delete_many(&self, folder: &str, uids: &[u32]) -> Result<()> {
        let trash = self.folder_for("trash", "Deleted Messages").await?;
        let dest = if folder == trash { None } else { Some(trash) };
        self.relocate(folder, uids, dest.as_deref()).await
    }
    /// Move messages to another mailbox.
    pub async fn move_many(&self, folder: &str, uids: &[u32], dest: &str) -> Result<()> {
        if folder == dest { return Ok(()); }
        self.relocate(folder, uids, Some(dest)).await
    }
    async fn relocate(&self, folder: &str, uids: &[u32], dest: Option<&str>) -> Result<()> {
        if uids.is_empty() { return Ok(()); }
        {
            let mut c = self.cache.lock().unwrap();
            for u in uids { c.remove(folder, *u); }
        }
        let set = uid_set(uids);
        with_session!(self.fg, s, sel => async {
            select_cached(s, sel, folder).await?;
            if let Some(d) = dest {
                s.uid_copy(&set, d).await?;
            }
            let _: Vec<_> = s.uid_store(&set, "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
            let _: Vec<_> = s.expunge().await?.try_collect().await?;
            Ok::<_, anyhow::Error>(())
        }.await)
    }
    /// Permanently remove everything in Trash. Returns how many messages were removed.
    pub async fn empty_trash(&self) -> Result<u32> {
        let trash = self.folder_for("trash", "Deleted Messages").await?;
        with_session!(self.fg, s, sel => async {
            *sel.lock().unwrap() = None;
            let mb = s.select(&trash).await?;
            *sel.lock().unwrap() = Some(trash.clone());
            if mb.exists == 0 { return Ok::<_, anyhow::Error>(0); }
            let _: Vec<_> = s.store("1:*", "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
            let _: Vec<_> = s.expunge().await?.try_collect().await?;
            Ok::<_, anyhow::Error>(mb.exists)
        }.await)
    }
    pub async fn save_to_sent(&self, raw: &[u8]) -> Result<String> {
        let sent = self.folder_for("sent", "Sent Messages").await?;
        if !self.account.save_sent {
            // The provider files sent mail itself (Gmail); a second copy would be a duplicate.
            return Ok(sent);
        }
        with_session!(self.bg, s, _sel => async {
            s.append(&sent, Some("(\\Seen)"), None, raw).await?;
            Ok::<_, anyhow::Error>(())
        }.await)?;
        Ok(sent)
    }

    async fn drafts_folder(&self) -> Result<String> {
        self.folder_for("drafts", "Drafts").await
    }

    /// Removes every copy of a draft (matched by its Message-ID) from Drafts.
    pub async fn delete_draft(&self, draft_id: &str) -> Result<()> {
        let drafts = self.drafts_folder().await?;
        let id = draft_id.replace('"', "");
        with_session!(self.bg, s, sel => async {
            select_cached(s, sel, &drafts).await?;
            let uids = s.uid_search(format!("HEADER Message-ID \"{id}\"")).await?;
            if !uids.is_empty() {
                let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
                let _: Vec<_> = s.uid_store(&set, "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
                let _: Vec<_> = s.expunge().await?.try_collect().await?;
            }
            Ok::<_, anyhow::Error>(())
        }.await)
    }

    /// Saves a draft to the Drafts mailbox, replacing the previous copy with the same id.
    pub async fn save_draft(&self, raw: &[u8], draft_id: &str) -> Result<()> {
        self.delete_draft(draft_id).await?;
        let drafts = self.drafts_folder().await?;
        with_session!(self.bg, s, _sel => async {
            s.append(&drafts, Some("(\\Seen \\Draft)"), None, raw).await?;
            Ok::<_, anyhow::Error>(())
        }.await)
    }

    pub async fn logout(&self) {
        for conn in [&self.fg, &self.bg] {
            if let Some(mut s) = conn.session.lock().await.take() {
                let _ = s.logout().await;
            }
        }
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::has_real_attachment;
    use async_imap::imap_proto::{AttributeValue, Response};
    fn check(bs: &str) -> bool {
        let line = format!("* 1 FETCH (UID 5 BODYSTRUCTURE {bs})\r\n");
        let (_, r) = Response::parse(line.as_bytes()).expect("parses");
        let Response::Fetch(_, attrs) = r else { panic!("not a fetch") };
        attrs.iter().find_map(|a| if let AttributeValue::BodyStructure(b) = a { Some(has_real_attachment(b)) } else { None }).unwrap()
    }
    const TEXT: &str = r#"("text" "plain" ("charset" "utf-8") NIL NIL "7bit" 10 1 NIL NIL NIL NIL)"#;
    const HTML: &str = r#"("text" "html" ("charset" "utf-8") NIL NIL "quoted-printable" 100 4 NIL NIL NIL NIL)"#;
    #[test]
    fn html_with_inline_pictures_is_not_an_attachment() {
        let img = r#"("image" "png" ("name" "logo.png") "<logo@x>" NIL "base64" 2000 NIL ("inline" ("filename" "logo.png")) NIL NIL)"#;
        let bs = format!(r#"(({TEXT}{HTML} "alternative" ("boundary" "a") NIL NIL NIL){img}{img} "related" ("boundary" "b") NIL NIL NIL)"#);
        assert!(!check(&bs));
        // Wrapped in multipart/mixed as some shops send it: still no attachment.
        assert!(!check(&format!(r#"({bs} "mixed" ("boundary" "c") NIL NIL NIL)"#)));
        assert!(!check(&format!(r#"(({TEXT}{HTML} "alternative" ("boundary" "a") NIL NIL NIL) "mixed" ("boundary" "c") NIL NIL NIL)"#)));
    }
    #[test]
    fn files_are_attachments() {
        let pdf = r#"("application" "pdf" ("name" "Receipt.pdf") NIL NIL "base64" 77000 NIL ("attachment" ("filename" "Receipt.pdf")) NIL NIL)"#;
        assert!(check(&format!(r#"({HTML}{pdf} "mixed" ("boundary" "c") NIL NIL NIL)"#)));
        let pic = r#"("image" "jpeg" ("name" "IMG_1.jpg") NIL NIL "base64" 90000 NIL NIL NIL NIL)"#;
        assert!(check(&format!(r#"({TEXT}{pic} "mixed" ("boundary" "c") NIL NIL NIL)"#)));
        let sig = r#"("application" "pkcs7-signature" ("name" "smime.p7s") NIL NIL "base64" 4000 NIL ("attachment" ("filename" "smime.p7s")) NIL NIL)"#;
        assert!(!check(&format!(r#"({TEXT}{sig} "signed" ("boundary" "c") NIL NIL NIL)"#)));
        assert!(!check(TEXT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizer_strips_scripts_but_keeps_styling() {
        let out = sanitize_html(r#"<style>p{color:red}</style><p onclick="x()" style="font-size:20px">Hi</p><script>alert(1)</script><iframe src="https://x"></iframe><img src="data:image/png;base64,AA==">"#);
        assert!(!out.contains("<script"));
        assert!(!out.contains("onclick"));
        assert!(!out.contains("iframe"));
        assert!(out.contains("<style>p{color:red}</style>"), "{out}");
        assert!(out.contains("font-size:20px"));
        assert!(out.contains("data:image/png"));
    }

    #[test]
    fn folder_roles_fall_back_to_icloud_names() {
        assert_eq!(role_of("Sent Messages", &[]), "sent");
        assert_eq!(role_of("Deleted Messages", &[]), "trash");
        assert_eq!(role_of("INBOX", &[]), "inbox");
    }
}

#[cfg(test)]
mod html_tests {
    use mail_parser::MessageParser;
    use super::{detail_from_raw, parse_unsubscribe};

    #[test]
    fn html_only_mail_is_treated_as_html() {
        let raw = b"From: a@b.c\r\nSubject: x\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p style=\"color:blue\">Hello</p>";
        let m = MessageParser::default().parse(&raw[..]).unwrap();
        assert!(m.html_part(0).unwrap().is_text_html());
    }

    #[test]
    fn plain_text_mail_is_not_html() {
        let raw = b"From: a@b.c\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nHello";
        let m = MessageParser::default().parse(&raw[..]).unwrap();
        assert!(!m.html_part(0).map(|p| p.is_text_html()).unwrap_or(false));
    }

    #[test]
    fn uid_set_compacts_ranges() {
        assert_eq!(super::uid_set(&[9, 1, 2, 3, 7, 10, 3]), "1:3,7,9:10");
        assert_eq!(super::uid_set(&[5]), "5");
    }

    #[test]
    fn title_is_not_shown_in_body() {
        let html = "<html><head><title>Welcome!</title><style>p{color:red}</style></head><body><p>Hi</p></body></html>";
        let out = super::sanitize_html(html);
        assert!(!out.contains("Welcome!"), "{out}");
        assert!(out.contains("color:red") && out.contains("Hi"), "{out}");
    }

    #[test]
    fn quotes_search_text() {
        assert_eq!(super::imap_quote(" a\"b\\c\r\n "), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn reads_list_unsubscribe() {
        let u = parse_unsubscribe(Some(" <mailto:leave@news.example?subject=unsubscribe>,\r\n <https://news.example/u?id=1>"), Some("List-Unsubscribe=One-Click")).unwrap();
        assert_eq!(u.http.as_deref(), Some("https://news.example/u?id=1"));
        assert_eq!(u.mailto.as_deref(), Some("mailto:leave@news.example?subject=unsubscribe"));
        assert!(u.one_click);
        let m = parse_unsubscribe(Some("<http://insecure.example/u>, <mailto:x@y.example>"), None).unwrap();
        assert_eq!((m.http, m.one_click), (None, false));
        assert!(parse_unsubscribe(None, None).is_none());
        let raw = b"From: News <news@example.org>\r\nTo: me@icloud.com\r\nSubject: Hi\r\nList-Unsubscribe: <https://example.org/u/1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nHello";
        let d = detail_from_raw("INBOX", 1, raw).unwrap();
        assert_eq!(d.unsubscribe.map(|u| (u.http, u.one_click)), Some((Some("https://example.org/u/1".into()), true)));
    }

    #[test]
    fn filenames_are_safe() {
        assert_eq!(super::safe_filename("..\\..\\evil/inv:oice?.pdf"), "inv_oice_.pdf");
        assert_eq!(super::safe_filename("CON.txt"), "attachment CON.txt");
        assert_eq!(super::safe_filename("  "), "attachment");
    }
}

#[cfg(test)]
mod inline_image_tests {
    use super::*;

    #[test]
    fn embedded_pictures_become_data_urls() {
        let raw = "From: a@b.c\r\nMessage-ID: <1@b.c>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=B\r\n\r\n\
            --B\r\nContent-Type: text/html\r\n\r\n\
            <p>see cid:img1 here</p><img src=\"cid:img1\"><img src='cid:img10'><img src=\"cid:a%40b\"><img src=\"cid:gone\"><div style=\"background:url('cid:img1')\">x</div>\r\n\
            --B\r\nContent-Type: image/png\r\nContent-ID: <img1>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAA\r\n\
            --B\r\nContent-Type: image/png\r\nContent-ID: <img10>\r\nContent-Transfer-Encoding: base64\r\n\r\nBBBB\r\n\
            --B\r\nContent-Type: image/jpeg\r\nContent-ID: <a@b>\r\nContent-Transfer-Encoding: base64\r\n\r\nCCCC\r\n--B--\r\n";
        let html = parse_message("INBOX", 1, raw.as_bytes()).unwrap().html.unwrap();
        assert!(html.contains("see cid:img1 here"), "{html}");
        assert!(html.contains("src=\"data:image/png;base64,AAAA\""), "{html}");
        assert!(html.contains("src=\"data:image/png;base64,BBBB\""), "{html}");
        assert!(html.contains("src=\"data:image/jpeg;base64,CCCC\""), "{html}");
        assert!(html.contains("url('data:image/png;base64,AAAA')"), "{html}");
        assert!(html.contains(BLANK_IMAGE), "{html}");
    }
}
