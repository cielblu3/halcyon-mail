//! Reads contacts from iCloud Contacts over CardDAV, for address autocomplete.
//!
//! Uses a tiny HTTP/1.1 client on top of the same rustls (ring) stack as IMAP,
//! so no extra TLS backend is pulled into the Windows build.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, pki_types::ServerName};

use crate::Account;
use crate::vcard::{self, Card};

pub const ICLOUD_CARDDAV: &str = "https://contacts.icloud.com/";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Contact {
    pub name: String,
    pub email: String,
}

pub(crate) struct Url {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) path: String,
}

pub(crate) fn parse_url(url: &str) -> Result<Url> {
    let rest = url.strip_prefix("https://").ok_or_else(|| anyhow!("only https is supported: {url}"))?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().context("bad port")?),
        None => (hostport.to_string(), 443),
    };
    Ok(Url { host, port, path })
}

/// Resolves a possibly relative href against the URL it came from.
pub fn join_url(base: &str, href: &str) -> String {
    if href.starts_with("https://") || href.starts_with("http://") {
        return href.to_string();
    }
    let origin_end = base.find("://").map(|i| i + 3).and_then(|s| base[s..].find('/').map(|j| s + j)).unwrap_or(base.len());
    let origin = &base[..origin_end];
    if href.starts_with('/') {
        format!("{origin}{href}")
    } else {
        let dir = base.rfind('/').map(|i| &base[..=i]).unwrap_or(base);
        format!("{dir}{href}")
    }
}

#[allow(deprecated)] // ring provider, same as IMAP (keeps the Windows build free of aws-lc)
fn tls() -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) location: Option<String>,
    pub(crate) etag: Option<String>,
    pub(crate) body: String,
}

/// Decodes a `Transfer-Encoding: chunked` body.
pub fn dechunk(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n").ok_or_else(|| anyhow!("bad chunk"))?;
        let size_str = std::str::from_utf8(&data[..line_end])?.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).context("bad chunk size")?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size {
            bail!("truncated chunk");
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or(&[]);
    }
}

/// One HTTPS request. `headers` are extra "Name: value\r\n" lines.
pub(crate) async fn http(method: &str, url: &str, headers: &str, body: &str) -> Result<Response> {
    let u = parse_url(url)?;
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(20), TcpStream::connect((u.host.as_str(), u.port)))
        .await
        .context("connection timed out")??;
    let name = ServerName::try_from(u.host.clone())?;
    let mut s = tls().connect(name, tcp).await?;
    let head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: HalcyonMail\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        u.path,
        u.host,
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    s.write_all(body.as_bytes()).await?;
    s.flush().await?;
    let mut raw = Vec::new();
    // Servers may close without close_notify; keep what we got.
    let read = tokio::time::timeout(std::time::Duration::from_secs(60), s.read_to_end(&mut raw)).await.context("read timed out")?;
    if let Err(e) = read {
        if raw.is_empty() {
            return Err(e.into());
        }
    }
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("bad HTTP response"))?;
    let headers = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut body_bytes = raw[split + 4..].to_vec();
    let status: u16 = headers.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("bad status"))?;
    let mut location = None;
    let mut etag = None;
    let mut chunked = false;
    for line in headers.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            if k == "location" {
                location = Some(v.trim().to_string());
            } else if k == "etag" {
                etag = Some(v.trim().to_string());
            } else if k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }
    if chunked {
        body_bytes = dechunk(&body_bytes)?;
    }
    Ok(Response { status, location, etag, body: String::from_utf8_lossy(&body_bytes).to_string() })
}

/// One-click unsubscribe (RFC 8058): POST "List-Unsubscribe=One-Click" to the list's https link.
pub async fn one_click_unsubscribe(url: &str) -> Result<()> {
    let r = http("POST", url, "Content-Type: application/x-www-form-urlencoded\r\n", "List-Unsubscribe=One-Click").await?;
    match r.status {
        200..=399 => Ok(()),
        s => bail!("The sender's unsubscribe page answered HTTP {s}. Try opening the link instead."),
    }
}

pub(crate) fn service_name(url: &str) -> &'static str {
    let host = parse_url(url).map(|u| u.host).unwrap_or_default();
    let calendar = url.contains("caldav");
    match (host.as_str(), calendar) {
        (h, true) if h.ends_with("icloud.com") => "iCloud Calendar",
        (h, false) if h.ends_with("icloud.com") => "iCloud Contacts",
        (h, true) if h.ends_with("yahoo.com") => "Yahoo Calendar",
        (h, false) if h.ends_with("yahoo.com") => "Yahoo Contacts",
        (h, true) if h.ends_with("fastmail.com") => "Fastmail Calendar",
        (h, false) if h.ends_with("fastmail.com") => "Fastmail Contacts",
        _ => "The calendar and contacts server",
    }
}

/// Sends a request, following up to 3 redirects.
pub(crate) async fn dav(method: &str, url: &str, depth: &str, body: &str, auth: &str) -> Result<(String, String)> {
    let headers = format!("Depth: {depth}\r\nContent-Type: application/xml; charset=utf-8\r\n");
    let (url, r) = dav_any(method, url, &headers, body, auth).await?;
    match r.status {
        200..=299 => Ok((url, r.body)),
        401 | 403 => bail!("{} refused the sign-in (HTTP {}). {}", service_name(&url), r.status,
            if service_name(&url).starts_with("iCloud") { "It uses your Apple ID and app-specific password." } else { "Check that your app password also allows calendars and contacts." }),
        s => bail!("{} answered HTTP {s}", service_name(&url)),
    }
}

/// Any DAV request with Basic auth, following redirects. Returns the final URL and the answer,
/// whatever its status (the caller decides what a 404 or 412 means).
pub(crate) async fn dav_any(method: &str, url: &str, headers: &str, body: &str, auth: &str) -> Result<(String, Response)> {
    let mut url = url.to_string();
    for _ in 0..4 {
        let r = http(method, &url, &format!("Authorization: Basic {auth}\r\n{headers}"), body).await?;
        match r.status {
            301 | 302 | 307 | 308 => {
                let to = r.location.clone().ok_or_else(|| anyhow!("redirect without location"))?;
                url = join_url(&url, &to);
            }
            _ => return Ok((url, r)),
        }
    }
    bail!("too many redirects")
}

/// Contents of every element with this local name (any namespace prefix).
pub fn elements<'a>(xml: &'a str, local: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = xml[i..].find('<') {
        let start = i + off;
        let Some(gt) = xml[start..].find('>') else { break };
        let tag = &xml[start + 1..start + gt];
        i = start + gt + 1;
        if tag.starts_with('/') || tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let lname = name.rsplit(':').next().unwrap_or(name);
        if !lname.eq_ignore_ascii_case(local) {
            continue;
        }
        if tag.ends_with('/') {
            out.push("");
            continue;
        }
        let close = format!("</{name}>");
        if let Some(end) = xml[i..].find(&close) {
            out.push(&xml[i..i + end]);
            i += end + close.len();
        }
    }
    out
}

pub fn unescape(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("<![CDATA[").and_then(|x| x.strip_suffix("]]>")).unwrap_or(s);
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#13;", "\r").replace("&#xD;", "\r").replace("&amp;", "&")
}

/// Reads display name and email addresses from one vCard.
pub fn parse_vcard(card: &str) -> Vec<Contact> {
    let unfolded = card.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "").replace("\n\t", "");
    let mut name = String::new();
    let mut n_field = String::new();
    let mut org = String::new();
    let mut emails = Vec::new();
    for line in unfolded.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let prop = key.split(';').next().unwrap_or("").rsplit('.').next().unwrap_or("").to_ascii_uppercase();
        let value = value.trim().replace("\\,", ",").replace("\\;", ";");
        match prop.as_str() {
            "FN" => name = value,
            "N" => {
                let parts: Vec<&str> = value.split(';').collect();
                n_field = format!("{} {}", parts.get(1).unwrap_or(&""), parts.first().unwrap_or(&"")).trim().to_string();
            }
            "ORG" => org = value.split(';').next().unwrap_or("").to_string(),
            "EMAIL" if value.contains('@') => emails.push(value.to_lowercase()),
            _ => {}
        }
    }
    if name.is_empty() {
        name = if !n_field.is_empty() { n_field } else { org };
    }
    emails.into_iter().map(|email| Contact { name: name.clone(), email }).collect()
}

pub(crate) fn basic_auth(account: &Account) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", if account.provider == "icloud" { &account.email } else { account.login_name() }, account.password))
}

/// Finds the account's address books.
pub async fn address_books(account: &Account) -> Result<Vec<String>> {
    if account.uses_oauth() {
        return Ok(vec![crate::graph::address_book()]);
    }
    let root = account.carddav_root().ok_or_else(|| anyhow!("No contacts server is set for {}", account.email))?;
    let auth = basic_auth(account);
    let (url, body) = dav(
        "PROPFIND",
        root,
        "0",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#,
        &auth,
    )
    .await?;
    let principal = elements(&body, "current-user-principal")
        .first()
        .and_then(|p| elements(p, "href").first().map(|h| unescape(h)))
        .ok_or_else(|| anyhow!("{} gave no account address", service_name(root)))?;
    let principal = join_url(&url, &principal);

    let (url, body) = dav(
        "PROPFIND",
        &principal,
        "0",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><c:addressbook-home-set/></d:prop></d:propfind>"#,
        &auth,
    )
    .await?;
    let home = elements(&body, "addressbook-home-set")
        .first()
        .and_then(|p| elements(p, "href").first().map(|h| unescape(h)))
        .ok_or_else(|| anyhow!("{} gave no address book", service_name(root)))?;
    let home = join_url(&url, &home);

    let (url, body) = dav(
        "PROPFIND",
        &home,
        "1",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#,
        &auth,
    )
    .await?;
    Ok(elements(&body, "response")
        .into_iter()
        .filter(|r| elements(r, "resourcetype").first().is_some_and(|t| !elements(t, "addressbook").is_empty()))
        .filter_map(|r| elements(r, "href").first().map(|h| join_url(&url, &unescape(h))))
        .collect())
}

/// Downloads every contact card (people only, not groups) with its location and version.
pub async fn fetch_cards(account: &Account) -> Result<Vec<Card>> {
    if account.uses_oauth() {
        return crate::graph::fetch_cards(account).await;
    }
    let auth = basic_auth(account);
    let mut out: Vec<Card> = Vec::new();
    for book in address_books(account).await? {
        // List the cards, then fetch them in batches.
        let (burl, body) = dav(
            "PROPFIND",
            &book,
            "1",
            r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:getetag/></d:prop></d:propfind>"#,
            &auth,
        )
        .await?;
        let base_path = parse_url(&burl).map(|u| u.path).unwrap_or_default();
        let cards: Vec<String> = elements(&body, "response")
            .into_iter()
            .filter_map(|r| elements(r, "href").first().map(|h| unescape(h)))
            .filter(|h| h.trim_end_matches('/') != base_path.trim_end_matches('/') && !h.ends_with('/'))
            .collect();
        for batch in cards.chunks(200) {
            let hrefs: String = batch.iter().map(|h| format!("<d:href>{}</d:href>", h.replace('&', "&amp;"))).collect();
            let q = format!(
                r#"<?xml version="1.0"?><c:addressbook-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop>{hrefs}</c:addressbook-multiget>"#
            );
            let (url, body) = dav("REPORT", &burl, "1", &q, &auth).await?;
            out.extend(parse_multiget(&url, &book, &account.email, &body));
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

/// Cards from an addressbook-multiget answer.
pub fn parse_multiget(base: &str, book: &str, account: &str, xml: &str) -> Vec<Card> {
    let mut out = Vec::new();
    for r in elements(xml, "response") {
        let Some(data) = elements(r, "address-data").first().map(|d| unescape(d)) else { continue };
        if vcard::is_group(&data) {
            continue;
        }
        let mut c = vcard::parse(&data);
        c.href = elements(r, "href").first().map(|h| join_url(base, &unescape(h))).unwrap_or_default();
        c.etag = elements(r, "getetag").first().map(|e| unescape(e)).unwrap_or_default();
        c.book = book.to_string();
        c.account = account.to_string();
        out.push(c);
    }
    out
}

/// Name and address pairs for autocomplete.
pub fn contacts_from_cards(cards: &[Card]) -> Vec<Contact> {
    let mut out: Vec<Contact> = Vec::new();
    for c in cards {
        for e in &c.emails {
            let email = e.value.trim().to_lowercase();
            if email.contains('@') && !out.iter().any(|o| o.email == email) {
                out.push(Contact { name: c.name.clone(), email });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.email.cmp(&b.email)));
    out
}

/// Downloads every contact that has an email address.
pub async fn fetch_contacts(account: &Account) -> Result<Vec<Contact>> {
    Ok(contacts_from_cards(&fetch_cards(account).await?))
}

fn rev_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    crate::ics::utc_stamp(secs)
}

async fn put_card(auth: &str, href: &str, text: &str, cond: &str) -> Result<()> {
    let (_, r) = dav_any("PUT", href, &format!("Content-Type: text/vcard; charset=utf-8\r\n{cond}"), text, auth).await?;
    match r.status {
        200..=299 => Ok(()),
        412 => bail!("This contact was changed somewhere else meanwhile. Reopen it and try again."),
        s => bail!("{} answered HTTP {s}", service_name(href)),
    }
}

/// Creates a contact (no `href`) or changes one, keeping the fields the form doesn't show.
/// Returns the contact's location.
pub async fn save_card(account: &Account, book: &str, href: Option<&str>, card: &Card) -> Result<String> {
    if account.uses_oauth() {
        return crate::graph::save_card(account, href, card).await;
    }
    let auth = basic_auth(account);
    match href {
        None => {
            let mut b = [0u8; 16];
            let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
            let uid: String = b.iter().map(|x| format!("{x:02X}")).collect();
            let href = format!("{}/{uid}.vcf", book.trim_end_matches('/'));
            put_card(&auth, &href, &vcard::new_card(&uid, card, &rev_now()), "If-None-Match: *\r\n").await?;
            Ok(href)
        }
        Some(h) => {
            let (_, r) = dav_any("GET", h, "", "", &auth).await?;
            match r.status {
                200..=299 => {}
                404 => bail!("This contact was deleted meanwhile"),
                s => bail!("{} answered HTTP {s}", service_name(h)),
            }
            let cond = r.etag.as_deref().map(|e| format!("If-Match: {e}\r\n")).unwrap_or_default();
            put_card(&auth, h, &vcard::patch(&r.body, card, &rev_now()), &cond).await?;
            Ok(h.to_string())
        }
    }
}

pub async fn delete_card(account: &Account, href: &str, etag: &str) -> Result<()> {
    if account.uses_oauth() {
        return crate::graph::delete_card(account, href).await;
    }
    let auth = basic_auth(account);
    let cond = if etag.is_empty() { String::new() } else { format!("If-Match: {etag}\r\n") };
    let (_, r) = dav_any("DELETE", href, &cond, "", &auth).await?;
    match r.status {
        200..=299 | 404 => Ok(()),
        412 => bail!("This contact was changed somewhere else meanwhile. Reopen it and try again."),
        s => bail!("{} answered HTTP {s}", service_name(href)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_vcards() {
        let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Martinez;Ava;;;\r\nFN:Ava Martinez\r\nitem1.EMAIL;type=INTERNET;type=pref:ava@Example.com\r\nEMAIL;type=WORK:ava.m@work.example\r\nEND:VCARD\r\n";
        let c = parse_vcard(card);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0], Contact { name: "Ava Martinez".into(), email: "ava@example.com".into() });
        let org = parse_vcard("BEGIN:VCARD\nORG:Acme Inc;\nEMAIL:hi@acme.example\nEND:VCARD");
        assert_eq!(org[0].name, "Acme Inc");
    }

    #[test]
    fn reads_multistatus() {
        let xml = r#"<?xml version="1.0"?><multistatus xmlns="DAV:"><response><href>/123/carddav/card/</href><propstat><prop><resourcetype><collection/><addressbook xmlns="urn:ietf:params:xml:ns:carddav"/></resourcetype></prop></propstat></response><response><href>/123/carddav/</href><propstat><prop><resourcetype><collection/></resourcetype></prop></propstat></response></multistatus>"#;
        let books: Vec<&str> = elements(xml, "response")
            .into_iter()
            .filter(|r| elements(r, "resourcetype").first().is_some_and(|t| !elements(t, "addressbook").is_empty()))
            .filter_map(|r| elements(r, "href").first().copied())
            .collect();
        assert_eq!(books, vec!["/123/carddav/card/"]);
        assert_eq!(elements("<d:a>1</d:a><D:A>2</D:A>", "a"), vec!["1", "2"]);
        assert_eq!(unescape("<![CDATA[x&y]]>"), "x&y");
        assert_eq!(unescape("a &amp;lt; b"), "a &lt; b");
    }

    #[test]
    fn reads_multiget_without_groups() {
        let xml = "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:carddav\"><d:response><d:href>/1/carddav/card/a.vcf</d:href><d:propstat><d:prop><d:getetag>\"7\"</d:getetag><c:address-data>BEGIN:VCARD\r\nFN:Ava\r\nEMAIL:Ava@Example.com\r\nEND:VCARD</c:address-data></d:prop></d:propstat></d:response><d:response><d:href>/1/carddav/card/g.vcf</d:href><d:propstat><d:prop><c:address-data>BEGIN:VCARD\r\nFN:Family\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nEND:VCARD</c:address-data></d:prop></d:propstat></d:response></d:multistatus>";
        let cards = parse_multiget("https://p1-contacts.icloud.com/x/", "book", "me@icloud.com", xml);
        assert_eq!(cards.len(), 1);
        assert_eq!((cards[0].href.as_str(), cards[0].etag.as_str()), ("https://p1-contacts.icloud.com/1/carddav/card/a.vcf", "\"7\""));
        assert_eq!(contacts_from_cards(&cards), vec![Contact { name: "Ava".into(), email: "ava@example.com".into() }]);
    }

    #[test]
    fn joins_and_dechunks() {
        assert_eq!(join_url("https://contacts.icloud.com/", "/123/principal/"), "https://contacts.icloud.com/123/principal/");
        assert_eq!(join_url("https://a.example/x/", "https://p1-contacts.icloud.com:443/1/"), "https://p1-contacts.icloud.com:443/1/");
        assert_eq!(dechunk(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n").unwrap(), b"Wikipedia");
        let u = parse_url("https://p1-contacts.icloud.com:443/1/carddav/").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str()), ("p1-contacts.icloud.com", 443, "/1/carddav/"));
    }
}
