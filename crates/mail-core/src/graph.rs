//! Calendars and contacts of Microsoft accounts (Outlook.com and Microsoft 365), through
//! Microsoft Graph. Speaks the same types as `caldav` and `carddav`, which hand over to this
//! module for accounts that sign in with Microsoft.

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::Account;
use crate::caldav::Calendar;
use crate::carddav::{Response, http};
use crate::ics::{Attendee, Event, EventInput, ical_to_iso, parse_events};
use crate::oauth;
use crate::vcard::{self, Card, Labeled};

const ROOT: &str = "https://graph.microsoft.com/v1.0/me";
const EVENT_FIELDS: &str = "id,iCalUId,subject,start,end,isAllDay,location,body,type,seriesMasterId,organizer,attendees";
const NO_ACCESS: &str = "Halcyon Mail needs your permission to use this account's calendars and contacts. Open Settings › Accounts and choose Sign In Again.";

/// One request to Graph. The access token only ever goes to Graph's own address.
async fn call(account: &Account, method: &str, url: &str, body: Option<&Value>) -> Result<Response> {
    if !url.starts_with("https://graph.microsoft.com/") {
        bail!("This item doesn't belong to a Microsoft account");
    }
    let token = oauth::graph_token(account).await.map_err(|e| if e.to_string().contains("sign-in failed") { anyhow!(NO_ACCESS) } else { e })?;
    let headers = format!(
        "Authorization: Bearer {token}\r\nAccept: application/json\r\nContent-Type: application/json\r\n\
         Prefer: outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"\r\n"
    );
    http(method, url, &headers, &body.map(Value::to_string).unwrap_or_default()).await
}

fn failure(r: &Response) -> anyhow::Error {
    let detail = serde_json::from_str::<Value>(&r.body).ok().and_then(|v| v["error"]["message"].as_str().map(str::to_string)).unwrap_or_default();
    match r.status {
        401 | 403 => anyhow!(NO_ACCESS),
        404 => anyhow!("This item was deleted in Outlook meanwhile"),
        429 => anyhow!("Microsoft is busy right now. Try again in a minute."),
        s => anyhow!("Outlook answered HTTP {s}. {detail}"),
    }
}

async fn send(account: &Account, method: &str, url: &str, body: Option<&Value>) -> Result<Value> {
    let r = call(account, method, url, body).await?;
    if !(200..300).contains(&r.status) {
        return Err(failure(&r));
    }
    Ok(serde_json::from_str(&r.body).unwrap_or(Value::Null))
}

/// Every item of a list, following its pages.
async fn list(account: &Account, url: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next = Some(url.to_string());
    let mut pages = 0;
    while let Some(u) = next {
        let mut v = send(account, "GET", &u, None).await?;
        if let Value::Array(items) = v["value"].take() {
            out.extend(items);
        }
        pages += 1;
        next = v["@odata.nextLink"].as_str().filter(|_| pages < 100).map(str::to_string);
    }
    Ok(out)
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

async fn delete(account: &Account, href: &str) -> Result<()> {
    let r = call(account, "DELETE", href, None).await?;
    if (200..300).contains(&r.status) || r.status == 404 { Ok(()) } else { Err(failure(&r)) }
}

// ---------- calendars ----------

fn color_of(v: &Value) -> String {
    let hex = text(&v["hexColor"]);
    if hex.len() == 7 && hex.starts_with('#') {
        return hex;
    }
    match v["color"].as_str().unwrap_or_default() {
        "lightGreen" => "#5fbe7d",
        "lightOrange" => "#ff8c00",
        "lightGray" => "#8a8f98",
        "lightYellow" => "#d9b100",
        "lightTeal" => "#33a7a0",
        "lightPink" => "#e667a8",
        "lightBrown" => "#a5784f",
        "lightRed" => "#e0554f",
        _ => "#0f78d4",
    }
    .into()
}

fn calendar_from(v: &Value, account: &str) -> Option<Calendar> {
    Some(Calendar {
        href: format!("{ROOT}/calendars/{}", v["id"].as_str()?),
        name: text(&v["name"]),
        color: color_of(v),
        account: account.to_string(),
        read_only: v["canEdit"].as_bool() == Some(false),
    })
}

pub async fn calendars(account: &Account) -> Result<Vec<Calendar>> {
    let items = list(account, &format!("{ROOT}/calendars?$top=100")).await?;
    Ok(items.iter().filter_map(|v| calendar_from(v, &account.email)).collect())
}

/// "2026-12-20T10:00:00.0000000" (UTC, as asked for) -> "2026-12-20T10:00:00Z", or just the day.
fn when(v: &Value, all_day: bool) -> Option<String> {
    let s = v["dateTime"].as_str()?;
    if all_day { s.get(..10).map(str::to_string) } else { s.get(..19).map(|t| format!("{t}Z")) }
}

fn person(v: &Value, status: &str) -> Option<Attendee> {
    let a = &v["emailAddress"];
    Some(Attendee { email: a["address"].as_str()?.to_string(), name: text(&a["name"]), status: status.into() })
}

fn event_from(v: &Value, calendar: &str) -> Option<Event> {
    let all_day = v["isAllDay"].as_bool().unwrap_or(false);
    let start = when(&v["start"], all_day)?;
    // Changes to a repeating event go to the whole series, as with CalDAV.
    let master = v["seriesMasterId"].as_str().filter(|m| !m.is_empty());
    let attendees: Vec<Attendee> = v["attendees"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|a| {
                    let status = match a["status"]["response"].as_str().unwrap_or_default() {
                        "accepted" | "organizer" => "ACCEPTED",
                        "declined" => "DECLINED",
                        "tentativelyAccepted" => "TENTATIVE",
                        _ => "NEEDS-ACTION",
                    };
                    person(a, status)
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Event {
        uid: text(&v["iCalUId"]),
        title: text(&v["subject"]),
        end: when(&v["end"], all_day).unwrap_or_else(|| start.clone()),
        all_day,
        location: text(&v["location"]["displayName"]),
        notes: text(&v["body"]["content"]).replace("\r\n", "\n").trim().to_string(),
        recurring: master.is_some() || v["type"].as_str() == Some("seriesMaster"),
        recurrence_id: master.map(|_| start.clone()),
        // Outlook names an organizer on every event; it only matters with guests.
        organizer: if attendees.is_empty() { None } else { person(&v["organizer"], "") },
        attendees,
        href: format!("{ROOT}/events/{}", master.or(v["id"].as_str())?),
        calendar: calendar.to_string(),
        start,
        ..Default::default()
    })
}

async fn view(account: &Account, calendar: &str, start: &str, end: &str) -> Result<Vec<Event>> {
    let url = format!("{calendar}/calendarView?startDateTime={start}&endDateTime={end}&$top=250&$select={EVENT_FIELDS}");
    Ok(list(account, &url).await?.iter().filter_map(|v| event_from(v, calendar)).collect())
}

/// Events between two UTC times ("20261201T000000Z"); Outlook expands repeating ones.
pub async fn events(account: &Account, calendar: &str, start: &str, end: &str) -> Result<Vec<Event>> {
    let iso = |s: &str| ical_to_iso(s).ok_or_else(|| anyhow!("bad date {s}"));
    view(account, calendar, &iso(start)?, &iso(end)?).await
}

fn time_json(iso: &str, all_day: bool) -> Value {
    let t = if all_day { format!("{}T00:00:00", iso.get(..10).unwrap_or(iso)) } else { iso.trim_end_matches('Z').to_string() };
    json!({ "dateTime": t, "timeZone": "UTC" })
}

/// What to send for an event: everything for a new one, else only what differs from `old`.
/// The notes in particular are left alone unless edited, because rewriting them would strip
/// the formatting and the Teams link from a meeting.
fn event_json(input: &EventInput, old: Option<&Event>) -> Value {
    let mut out = json!({});
    let notes = input.notes.replace("\r\n", "\n");
    if old.is_none_or(|o| o.title != input.title) {
        out["subject"] = json!(input.title);
    }
    if old.is_none_or(|o| o.location != input.location) {
        out["location"] = json!({ "displayName": input.location });
    }
    if old.is_none_or(|o| o.notes.trim() != notes.trim()) {
        out["body"] = json!({ "contentType": "text", "content": notes });
    }
    let same_time = old.is_some_and(|o| input.keep_times || (o.start == input.start && o.end == input.end && o.all_day == input.all_day));
    if !same_time {
        out["isAllDay"] = json!(input.all_day);
        out["start"] = time_json(&input.start, input.all_day);
        out["end"] = time_json(&input.end, input.all_day);
    }
    out
}

fn new_href(kind: &str, v: &Value) -> Result<String> {
    Ok(format!("{ROOT}/{kind}/{}", v["id"].as_str().ok_or_else(|| anyhow!("Outlook sent no answer for the new item"))?))
}

pub async fn create_event(account: &Account, calendar: &str, input: &EventInput) -> Result<String> {
    new_href("events", &send(account, "POST", &format!("{calendar}/events"), Some(&event_json(input, None))).await?)
}

pub async fn update_event(account: &Account, href: &str, input: &EventInput) -> Result<()> {
    let now = send(account, "GET", &format!("{href}?$select={EVENT_FIELDS}"), None).await?;
    let old = event_from(&now, "").ok_or_else(|| anyhow!("Outlook sent an event without a date"))?;
    let change = event_json(input, Some(&old));
    if change.as_object().is_some_and(|o| !o.is_empty()) {
        send(account, "PATCH", href, Some(&change)).await?;
    }
    Ok(())
}

pub async fn delete_event(account: &Account, href: &str) -> Result<()> {
    delete(account, href).await
}

/// Records the answer to an invitation. Exchange usually files invitations itself, so look for
/// that copy first. The organizer is told by mail separately, hence `sendResponse: false`.
pub async fn store_invitation(account: &Account, calendar: &str, partstat: &str, ics_text: &str) -> Result<()> {
    let ev = parse_events(ics_text).into_iter().next().ok_or_else(|| anyhow!("This invitation has no event in it"))?;
    let day = |s: &str| if s.len() == 10 { format!("{s}T00:00:00Z") } else { s.to_string() };
    // A time without a zone (not UTC) can't be looked up reliably, so search the whole days around it.
    let (from, to) = (format!("{}T00:00:00Z", ev.start.get(..10).unwrap_or_default()), day(&ev.end));
    let to = if to.ends_with('Z') && to > from { to } else { format!("{}T23:59:59Z", ev.end.get(..10).unwrap_or_default()) };
    let found = view(account, calendar, &from, &to).await?.into_iter().find(|e| e.uid.eq_ignore_ascii_case(&ev.uid) || (e.title == ev.title && e.start == ev.start));
    let action = if partstat == "TENTATIVE" { "tentativelyAccept" } else { "accept" };
    if let Some(e) = found {
        send(account, "POST", &format!("{}/{action}", e.href), Some(&json!({ "sendResponse": false }))).await?;
        return Ok(());
    }
    if ev.recurring || (!ev.all_day && !ev.start.ends_with('Z')) {
        bail!("Outlook hasn't added this invitation to your calendar yet. Try again in a minute.");
    }
    let input = EventInput { title: ev.title, start: ev.start, end: ev.end, all_day: ev.all_day, location: ev.location, notes: ev.notes, keep_times: false };
    create_event(account, calendar, &input).await.map(|_| ())
}

// ---------- contacts ----------

fn card_from(v: &Value, account: &str) -> Option<Card> {
    let strings = |k: &str| -> Vec<String> { v[k].as_array().map(|l| l.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default() };
    let mut phones: Vec<Labeled> = Vec::new();
    let mut phone = |label: &str, value: String| phones.push(Labeled { label: label.into(), value });
    if let Some(m) = v["mobilePhone"].as_str().filter(|m| !m.is_empty()) {
        phone("mobile", m.into());
    }
    strings("homePhones").into_iter().for_each(|p| phone("home", p));
    strings("businessPhones").into_iter().for_each(|p| phone("work", p));
    let addresses = [("homeAddress", "home"), ("businessAddress", "work"), ("otherAddress", "other")]
        .iter()
        .filter_map(|(key, label)| {
            let a = &v[*key];
            let line = |keys: &[&str]| keys.iter().map(|k| text(&a[*k])).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
            let lines: Vec<String> = [text(&a["street"]).replace("\r\n", "\n"), line(&["city", "state", "postalCode"]), text(&a["countryOrRegion"])].into_iter().filter(|s| !s.is_empty()).collect();
            (!lines.is_empty()).then(|| Labeled { label: label.to_string(), value: lines.join("\n") })
        })
        .collect();
    let mut c = Card {
        uid: text(&v["id"]),
        name: text(&v["displayName"]),
        first: text(&v["givenName"]),
        last: text(&v["surname"]),
        company: text(&v["companyName"]),
        job_title: text(&v["jobTitle"]),
        emails: v["emailAddresses"].as_array().map(|l| l.iter().map(|e| Labeled { label: String::new(), value: text(&e["address"]) }).filter(|e| !e.value.is_empty()).collect()).unwrap_or_default(),
        phones,
        addresses,
        birthday: v["birthday"].as_str().and_then(|b| b.get(..10)).unwrap_or_default().to_string(),
        notes: text(&v["personalNotes"]).replace("\r\n", "\n"),
        href: format!("{ROOT}/contacts/{}", v["id"].as_str()?),
        book: address_book(),
        account: account.to_string(),
        ..Default::default()
    };
    if c.name.is_empty() {
        c.name = vcard::display_name(&c);
    }
    Some(c)
}

pub fn address_book() -> String {
    format!("{ROOT}/contacts")
}

pub async fn fetch_cards(account: &Account) -> Result<Vec<Card>> {
    let mut items = list(account, &format!("{ROOT}/contacts?$top=500")).await?;
    // Contacts the person keeps in other folders.
    for f in list(account, &format!("{ROOT}/contactFolders?$top=100")).await? {
        if let Some(id) = f["id"].as_str() {
            items.extend(list(account, &format!("{ROOT}/contactFolders/{id}/contacts?$top=500")).await?);
        }
    }
    let mut out: Vec<Card> = items.iter().filter_map(|v| card_from(v, &account.email)).collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.href.cmp(&b.href)));
    out.dedup_by(|a, b| a.href == b.href);
    Ok(out)
}

fn values(l: &[Labeled]) -> Vec<(String, String)> {
    l.iter().map(|x| (x.label.trim().to_lowercase(), x.value.trim().to_string())).filter(|x| !x.1.is_empty()).collect()
}

/// What to send for a contact: everything for a new one, else only what differs from `old`.
fn card_json(c: &Card, old: Option<&Card>) -> Result<Value> {
    let mut out = json!({});
    let blank = Card::default();
    let o = old.unwrap_or(&blank);
    for (key, new, was) in [("givenName", &c.first, &o.first), ("surname", &c.last, &o.last), ("companyName", &c.company, &o.company), ("jobTitle", &c.job_title, &o.job_title), ("personalNotes", &c.notes, &o.notes)] {
        if new.trim() != was.trim() {
            out[key] = json!(new.trim());
        }
    }
    let names_changed = ["givenName", "surname", "companyName"].iter().any(|k| !out[*k].is_null());
    if old.is_none() || names_changed {
        out["displayName"] = json!(vcard::display_name(c));
    }
    let addrs = |l: &[Labeled]| values(l).into_iter().map(|x| x.1).collect::<Vec<_>>();
    let emails = addrs(&c.emails);
    if emails != addrs(&o.emails) {
        if emails.len() > 3 {
            bail!("Outlook keeps up to three email addresses for a contact");
        }
        out["emailAddresses"] = emails.iter().map(|e| json!({ "address": e, "name": vcard::display_name(c) })).collect();
    }
    if values(&c.phones) != values(&o.phones) {
        let (mut mobile, mut home, mut work) = (None, Vec::new(), Vec::new());
        for (label, value) in values(&c.phones) {
            match label.as_str() {
                "home" if home.len() < 2 => home.push(value),
                "mobile" if mobile.is_none() => mobile = Some(value),
                "home" | "mobile" => bail!("Outlook keeps one mobile, two home and two work numbers for a contact"),
                _ if work.len() < 2 => work.push(value),
                _ => bail!("Outlook keeps one mobile, two home and two work numbers for a contact"),
            }
        }
        out["mobilePhone"] = json!(mobile);
        out["homePhones"] = json!(home);
        out["businessPhones"] = json!(work);
    }
    if values(&c.addresses) != values(&o.addresses) {
        let (new, was) = (values(&c.addresses), values(&o.addresses));
        let kind = |label: &str| match label {
            "home" => "homeAddress",
            "work" => "businessAddress",
            _ => "otherAddress",
        };
        for key in ["homeAddress", "businessAddress", "otherAddress"] {
            let of = |l: &[(String, String)]| l.iter().filter(|x| kind(&x.0) == key).map(|x| x.1.clone()).collect::<Vec<_>>();
            let (n, w) = (of(&new), of(&was));
            if n.len() > 1 {
                bail!("Outlook keeps one home, one work and one other address for a contact");
            }
            if n != w {
                // Free text goes in the street field, as for other providers.
                let street = n.first().cloned().unwrap_or_default();
                out[key] = json!({ "street": street, "city": "", "state": "", "postalCode": "", "countryOrRegion": "" });
            }
        }
    }
    if c.birthday != o.birthday {
        out["birthday"] = if c.birthday.len() == 10 { json!(format!("{}T11:59:00Z", c.birthday)) } else { Value::Null };
    }
    Ok(out)
}

/// Creates a contact (no `href`) or changes one. Returns its location.
pub async fn save_card(account: &Account, href: Option<&str>, card: &Card) -> Result<String> {
    match href {
        None => new_href("contacts", &send(account, "POST", &address_book(), Some(&card_json(card, None)?)).await?),
        Some(h) => {
            let now = send(account, "GET", h, None).await?;
            let old = card_from(&now, "").ok_or_else(|| anyhow!("Outlook sent no contact"))?;
            let change = card_json(card, Some(&old))?;
            if change.as_object().is_some_and(|o| !o.is_empty()) {
                send(account, "PATCH", h, Some(&change)).await?;
            }
            Ok(h.to_string())
        }
    }
}

pub async fn delete_card(account: &Account, href: &str) -> Result<()> {
    delete(account, href).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({ "id": "OCC", "iCalUId": "U1", "subject": "Standup", "type": "occurrence", "seriesMasterId": "MASTER", "isAllDay": false,
            "start": { "dateTime": "2026-12-20T10:00:00.0000000", "timeZone": "UTC" }, "end": { "dateTime": "2026-12-20T10:30:00.0000000", "timeZone": "UTC" },
            "location": { "displayName": "Room 1" }, "body": { "contentType": "text", "content": "Agenda\r\nJoin Teams\r\n" },
            "organizer": { "emailAddress": { "name": "Ann", "address": "ann@x.test" } },
            "attendees": [{ "status": { "response": "tentativelyAccepted" }, "emailAddress": { "name": "Bo", "address": "bo@x.test" } }] })
    }

    #[test]
    fn reads_events_and_sends_only_changes() {
        let e = event_from(&sample(), "cal").unwrap();
        assert_eq!((e.start.as_str(), e.end.as_str(), e.recurring), ("2026-12-20T10:00:00Z", "2026-12-20T10:30:00Z", true));
        assert!(e.href.ends_with("/events/MASTER") && e.attendees[0].status == "TENTATIVE" && e.organizer.is_some());
        let mut input = EventInput { title: "Standup".into(), start: e.start.clone(), end: e.end.clone(), all_day: false, location: "Room 2".into(), notes: e.notes.clone(), keep_times: true };
        assert_eq!(event_json(&input, Some(&e)), json!({ "location": { "displayName": "Room 2" } }));
        (input.all_day, input.start, input.end) = (true, "2026-12-20".into(), "2026-12-21".into());
        let new = event_json(&input, None);
        assert_eq!((new["start"]["dateTime"].as_str(), new["end"]["dateTime"].as_str()), (Some("2026-12-20T00:00:00"), Some("2026-12-21T00:00:00")));
        let mut day = sample();
        day["isAllDay"] = json!(true);
        assert_eq!(event_from(&day, "c").unwrap().start, "2026-12-20");
    }

    #[test]
    fn reads_and_changes_contacts() {
        let v = json!({ "id": "C1", "displayName": "Ann Lee", "givenName": "Ann", "surname": "Lee", "mobilePhone": "1", "homePhones": ["2"], "businessPhones": [],
            "emailAddresses": [{ "name": "Ann", "address": "ann@x.test" }], "birthday": "1980-05-01T11:59:00Z",
            "homeAddress": { "street": "1 Main St", "city": "Reno", "state": "NV", "postalCode": "89501" }, "businessAddress": {}, "personalNotes": "" });
        let c = card_from(&v, "me@x.test").unwrap();
        assert_eq!((c.birthday.as_str(), c.addresses[0].value.as_str(), c.phones.len()), ("1980-05-01", "1 Main St\nReno NV 89501", 2));
        assert_eq!(card_json(&c, Some(&c)).unwrap(), json!({}));
        let mut d = c.clone();
        d.birthday.clear();
        d.last = "Ray".into();
        assert_eq!(card_json(&d, Some(&c)).unwrap(), json!({ "surname": "Ray", "displayName": "Ann Ray", "birthday": null }));
        d.phones = vec![Labeled { label: "mobile".into(), value: "1".into() }, Labeled { label: "mobile".into(), value: "3".into() }];
        assert!(card_json(&d, Some(&c)).is_err());
    }

    #[test]
    fn calendars_know_if_they_can_change() {
        let c = calendar_from(&json!({ "id": "A=", "name": "Birthdays", "color": "auto", "hexColor": "", "canEdit": false }), "me").unwrap();
        assert!(c.read_only && c.color == "#0f78d4" && c.href.ends_with("/me/calendars/A="));
    }
}
