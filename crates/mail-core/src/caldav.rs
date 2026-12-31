//! iCloud Calendar over CalDAV: list calendars, read events in a date range, and create,
//! change or delete events. Same Apple ID and app-specific password as mail.

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::Account;
use crate::carddav::{basic_auth, dav, dav_any, elements, join_url, service_name, unescape};
use crate::ics::{self, Event, EventInput};

pub const ICLOUD_CALDAV: &str = "https://caldav.icloud.com/";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Calendar {
    /// Full URL of the collection.
    pub href: String,
    pub name: String,
    /// "#RRGGBB" (iCloud sends "#RRGGBBAA"; the alpha is dropped).
    pub color: String,
    /// The account it belongs to.
    #[serde(default)]
    pub account: String,
    /// Can be looked at but not changed (birthdays, holidays, someone else's calendar).
    #[serde(default)]
    pub read_only: bool,
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn first_href(xml: &str, prop: &str) -> Option<String> {
    elements(xml, prop).first().and_then(|p| elements(p, "href").first().map(|h| unescape(h)))
}

/// Finds the account's calendar home (two PROPFINDs: principal, then calendar-home-set).
async fn home(root: &str, auth: &str) -> Result<String> {
    let (url, body) = dav(
        "PROPFIND",
        root,
        "0",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#,
        auth,
    )
    .await?;
    let principal = join_url(&url, &first_href(&body, "current-user-principal").ok_or_else(|| anyhow!("{} gave no account address", service_name(root)))?);
    let (url, body) = dav(
        "PROPFIND",
        &principal,
        "0",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#,
        auth,
    )
    .await?;
    Ok(join_url(&url, &first_href(&body, "calendar-home-set").ok_or_else(|| anyhow!("{} gave no calendars", service_name(root)))?))
}

/// Calendars that hold events (not reminders, not the inbox/outbox), from a PROPFIND answer.
pub fn parse_calendars(base: &str, xml: &str) -> Vec<Calendar> {
    elements(xml, "response")
        .into_iter()
        .filter(|r| elements(r, "resourcetype").first().is_some_and(|t| !elements(t, "calendar").is_empty()))
        .filter(|r| {
            // No component list means anything goes; otherwise it must allow VEVENT.
            let comps = elements(r, "supported-calendar-component-set");
            comps.is_empty() || comps.iter().any(|c| c.to_ascii_uppercase().contains("VEVENT"))
        })
        .filter_map(|r| {
            let href = join_url(base, &unescape(elements(r, "href").first()?));
            let name = elements(r, "displayname").first().map(|n| unescape(n)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Calendar".into());
            let mut color = elements(r, "calendar-color").first().map(|c| unescape(c)).unwrap_or_default();
            if color.len() == 9 && color.starts_with('#') {
                color.truncate(7);
            }
            if !(color.len() == 7 && color.starts_with('#')) {
                color = "#1badf8".into();
            }
            Some(Calendar { href, name, color, account: String::new(), read_only: false })
        })
        .collect()
}

pub async fn calendars(account: &Account) -> Result<Vec<Calendar>> {
    if account.uses_oauth() {
        return crate::graph::calendars(account).await;
    }
    let root = account.caldav_root().ok_or_else(|| anyhow!("No calendar server is set for {}", account.email))?;
    let auth = basic_auth(account);
    let home = home(root, &auth).await?;
    let (url, body) = dav(
        "PROPFIND",
        &home,
        "1",
        r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop><d:resourcetype/><d:displayname/><a:calendar-color/><c:supported-calendar-component-set/></d:prop></d:propfind>"#,
        &auth,
    )
    .await?;
    let mut list = parse_calendars(&url, &body);
    for c in &mut list {
        c.account = account.email.clone();
    }
    Ok(list)
}

/// Events from a calendar-query answer, each tagged with its href and etag.
pub fn parse_event_report(base: &str, calendar: &str, xml: &str) -> Vec<Event> {
    let mut out = Vec::new();
    for r in elements(xml, "response") {
        let Some(href) = elements(r, "href").first().map(|h| join_url(base, &unescape(h))) else { continue };
        let etag = elements(r, "getetag").first().map(|e| unescape(e)).unwrap_or_default();
        let Some(data) = elements(r, "calendar-data").first().map(|d| unescape(d)) else { continue };
        for mut e in ics::parse_events(&data) {
            e.href = href.clone();
            e.etag = etag.clone();
            e.calendar = calendar.to_string();
            out.push(e);
        }
    }
    out
}

/// Events between two UTC times ("20261201T000000Z"). Repeating events come back as their
/// single occurrences in that range, already in UTC (the server expands them).
pub async fn events(account: &Account, calendar: &str, start: &str, end: &str) -> Result<Vec<Event>> {
    if account.uses_oauth() {
        return crate::graph::events(account, calendar, start, end).await;
    }
    let auth = basic_auth(account);
    let q = format!(
        r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data><c:expand start="{start}" end="{end}"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{start}" end="{end}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
    );
    let (url, body) = dav("REPORT", calendar, "1", &q, &auth).await?;
    Ok(parse_event_report(&url, calendar, &body))
}

/// The stored calendar object at `href` and its etag.
async fn get_raw(auth: &str, href: &str) -> Result<(String, String)> {
    let (_, r) = dav_any("GET", href, "", "", auth).await?;
    match r.status {
        200..=299 => Ok((r.body, r.etag.unwrap_or_default())),
        404 => bail!("This event was deleted meanwhile"),
        s => bail!("{} answered HTTP {s}", service_name(href)),
    }
}

fn new_uid() -> String {
    let mut b = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

async fn put(auth: &str, href: &str, ics_text: &str, condition: &str) -> Result<()> {
    let headers = format!("Content-Type: text/calendar; charset=utf-8\r\n{condition}");
    let (_, r) = dav_any("PUT", href, &headers, ics_text, auth).await?;
    match r.status {
        200..=299 => Ok(()),
        412 => bail!("This event was changed somewhere else meanwhile. Reopen it and try again."),
        403 | 409 if r.body.contains("uid-conflict") || r.body.contains("no-uid-conflict") => bail!("This event is already in your calendar"),
        401 | 403 => bail!("{} refused the change (HTTP {}).", service_name(href), r.status),
        s => bail!("{} answered HTTP {s}", service_name(href)),
    }
}

/// Creates an event in `calendar` and returns its href.
pub async fn create_event(account: &Account, calendar: &str, input: &EventInput) -> Result<String> {
    if account.uses_oauth() {
        return crate::graph::create_event(account, calendar, input).await;
    }
    let auth = basic_auth(account);
    let uid = new_uid();
    let href = format!("{}/{uid}.ics", calendar.trim_end_matches('/'));
    put(&auth, &href, &ics::new_event(&uid, input, now_secs()), "If-None-Match: *\r\n").await?;
    Ok(href)
}

/// Changes an event, keeping what the form doesn't show (alarms, guests, repeat rules).
pub async fn update_event(account: &Account, href: &str, input: &EventInput) -> Result<()> {
    if account.uses_oauth() {
        return crate::graph::update_event(account, href, input).await;
    }
    let auth = basic_auth(account);
    let (raw, etag) = get_raw(&auth, href).await?;
    let cond = if etag.is_empty() { String::new() } else { format!("If-Match: {etag}\r\n") };
    put(&auth, href, &ics::patch_event(&raw, input, now_secs()), &cond).await
}

/// Moves an event to another calendar (copy, then delete the original).
pub async fn move_event(account: &Account, href: &str, to_calendar: &str) -> Result<String> {
    if account.uses_oauth() {
        bail!("Outlook events can't be moved to another calendar from here");
    }
    let auth = basic_auth(account);
    let (raw, etag) = get_raw(&auth, href).await?;
    let name = href.rsplit('/').next().unwrap_or("event.ics");
    let dest = format!("{}/{name}", to_calendar.trim_end_matches('/'));
    if dest == href {
        return Ok(dest);
    }
    let cond = if etag.is_empty() { String::new() } else { format!("If-Match: {etag}\r\n") };
    // Delete first: servers refuse two copies of the same event (same UID).
    delete_raw(&auth, href, &cond).await?;
    if let Err(e) = put(&auth, &dest, &raw, "If-None-Match: *\r\n").await {
        // Put it back where it was.
        let _ = put(&auth, href, &raw, "").await;
        return Err(e);
    }
    Ok(dest)
}

async fn delete_raw(auth: &str, href: &str, cond: &str) -> Result<()> {
    let (_, r) = dav_any("DELETE", href, cond, "", auth).await?;
    match r.status {
        200..=299 | 404 => Ok(()),
        412 => bail!("This event was changed somewhere else meanwhile. Reopen it and try again."),
        s => bail!("{} answered HTTP {s}", service_name(href)),
    }
}

/// Deletes an event (the whole series, for a repeating one).
pub async fn delete_event(account: &Account, href: &str, etag: &str) -> Result<()> {
    if account.uses_oauth() {
        return crate::graph::delete_event(account, href).await;
    }
    let auth = basic_auth(account);
    let cond = if etag.is_empty() { String::new() } else { format!("If-Match: {etag}\r\n") };
    delete_raw(&auth, href, &cond).await
}

/// Stores an invitation we answered in `calendar` (replacing an older copy of the same event).
pub async fn store_invitation(account: &Account, calendar: &str, uid: &str, partstat: &str, ics_text: &str) -> Result<()> {
    if account.uses_oauth() {
        return crate::graph::store_invitation(account, calendar, partstat, ics_text).await;
    }
    let auth = basic_auth(account);
    // Look for the event first: iCloud may have filed it already.
    let q = format!(
        r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:prop-filter name="UID"><c:text-match collation="i;octet">{}</c:text-match></c:prop-filter></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        escape_xml(uid)
    );
    if let Ok((url, body)) = dav("REPORT", calendar, "1", &q, &auth).await {
        if let Some(href) = elements(&body, "response").first().and_then(|r| elements(r, "href").first().map(|h| join_url(&url, &unescape(h)))) {
            return put(&auth, &href, ics_text, "").await;
        }
    }
    let safe: String = uid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(80).collect();
    let href = format!("{}/{safe}.ics", calendar.trim_end_matches('/'));
    put(&auth, &href, ics_text, "").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_calendar_list_and_events() {
        let xml = r##"<multistatus xmlns="DAV:"><response><href>/123/calendars/</href><propstat><prop><resourcetype><collection/></resourcetype></prop></propstat></response><response><href>/123/calendars/home/</href><propstat><prop><resourcetype><collection/><calendar xmlns="urn:ietf:params:xml:ns:caldav"/></resourcetype><displayname>Home</displayname><calendar-color xmlns="http://apple.com/ns/ical/">#FF2968FF</calendar-color><supported-calendar-component-set xmlns="urn:ietf:params:xml:ns:caldav"><comp name="VEVENT"/></supported-calendar-component-set></prop></propstat></response><response><href>/123/calendars/tasks/</href><propstat><prop><resourcetype><collection/><calendar xmlns="urn:ietf:params:xml:ns:caldav"/></resourcetype><displayname>Reminders</displayname><supported-calendar-component-set xmlns="urn:ietf:params:xml:ns:caldav"><comp name="VTODO"/></supported-calendar-component-set></prop></propstat></response></multistatus>"##;
        let cals = parse_calendars("https://p01-caldav.icloud.com/123/calendars/", xml);
        assert_eq!(cals.len(), 1);
        assert_eq!((cals[0].name.as_str(), cals[0].color.as_str()), ("Home", "#FF2968"));
        assert_eq!(cals[0].href, "https://p01-caldav.icloud.com/123/calendars/home/");
        let rep = "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:response><d:href>/123/calendars/home/a.ics</d:href><d:propstat><d:prop><d:getetag>\"e1\"</d:getetag><c:calendar-data>BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261222T120000Z\r\nDTEND:20261222T130000Z\r\nSUMMARY:Lunch &amp; chat\r\nEND:VEVENT\r\nEND:VCALENDAR</c:calendar-data></d:prop></d:propstat></d:response></d:multistatus>";
        let ev = parse_event_report("https://p01-caldav.icloud.com/x/", "cal", rep);
        assert_eq!(ev.len(), 1);
        assert_eq!((ev[0].title.as_str(), ev[0].etag.as_str()), ("Lunch & chat", "\"e1\""));
        assert_eq!(ev[0].href, "https://p01-caldav.icloud.com/123/calendars/home/a.ics");
        assert_eq!(new_uid().len(), 36);
    }
}
