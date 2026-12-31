//! Calendar: calendars of every account that has them, over CalDAV or Microsoft Graph (view, create, change, delete events) and answers
//! to meeting invitations that arrive by mail. The last events seen are kept on this PC so the
//! calendar opens instantly and works offline.

use std::collections::HashMap;

use mail_core::caldav::{self, Calendar};
use mail_core::ics::{self, Attendee, Event, EventInput};
use mail_core::{OutgoingMessage, smtp};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::offline::{account_dir, read, write};
use crate::{AppState, CmdResult, client_for, err};

/// Events kept per account for offline use.
const CACHED_EVENTS: usize = 4000;

#[derive(Serialize)]
pub struct CalendarsView {
    calendars: Vec<Calendar>,
    /// Why some calendars couldn't be loaded (the saved list is shown instead).
    error: Option<String>,
}

async fn calendar_accounts(state: &State<'_, AppState>) -> Vec<mail_core::Account> {
    state.clients.read().await.iter().map(|c| c.account().clone()).filter(|a| a.has_calendars()).collect()
}

#[tauri::command]
pub async fn calendar_list(app: AppHandle, state: State<'_, AppState>) -> CmdResult<CalendarsView> {
    let mut calendars = Vec::new();
    let mut error = None;
    for a in calendar_accounts(&state).await {
        let file = account_dir(&app, &a.email).map(|d| d.join("calendars.json"));
        match caldav::calendars(&a).await {
            Ok(list) => {
                if let Some(f) = file {
                    write(f, &list);
                }
                calendars.extend(list);
            }
            Err(e) => {
                error = Some(e.to_string());
                calendars.extend(file.and_then(read::<Vec<Calendar>>).unwrap_or_default());
            }
        }
    }
    Ok(CalendarsView { calendars, error })
}

#[derive(Serialize)]
pub struct EventsView {
    events: Vec<Event>,
    error: Option<String>,
}

/// Does the event touch [from, to)? All values are ISO strings; dates sort before times.
fn overlaps(e: &Event, from: &str, to: &str) -> bool {
    // Compare as plain date-times: "2026-12-21" is the start of that day.
    let n = |s: &str| {
        let s = s.trim_end_matches('Z');
        if s.len() == 10 { format!("{s}T00:00:00") } else { s.to_string() }
    };
    let (s, en, from, to) = (n(&e.start), n(&e.end), n(from), n(to));
    s < to && (en > from || s >= from)
}

fn events_file(app: &AppHandle, email: &str) -> Option<std::path::PathBuf> {
    account_dir(app, email).map(|d| d.join("events.json"))
}

/// Events of these calendars between two UTC times ("20261201T000000Z").
#[tauri::command]
pub async fn calendar_events(app: AppHandle, state: State<'_, AppState>, calendars: Vec<Calendar>, start: String, end: String) -> CmdResult<EventsView> {
    let accounts: HashMap<String, mail_core::Account> = calendar_accounts(&state).await.into_iter().map(|a| (a.email.to_lowercase(), a)).collect();
    let mut tasks = Vec::new();
    for cal in calendars {
        let Some(a) = accounts.get(&cal.account.to_lowercase()).cloned() else { continue };
        let (s, e) = (start.clone(), end.clone());
        tasks.push(tauri::async_runtime::spawn(async move {
            let r = caldav::events(&a, &cal.href, &s, &e).await;
            (a.email.clone(), cal, r)
        }));
    }
    let from = ics::ical_to_iso(&start).unwrap_or_default();
    let to = ics::ical_to_iso(&end).unwrap_or_default();
    let mut fresh: HashMap<String, Vec<Event>> = HashMap::new();
    let mut failed: HashMap<String, Vec<String>> = HashMap::new();
    let mut error = None;
    for t in tasks {
        let Ok((email, cal, r)) = t.await else { continue };
        match r {
            Ok(list) => fresh.entry(email).or_default().extend(list),
            Err(e) => {
                error = Some(e.to_string());
                failed.entry(email).or_default().push(cal.href);
            }
        }
    }
    let mut out = Vec::new();
    for email in accounts.keys() {
        let Some(file) = events_file(&app, email) else { continue };
        let mut cached: Vec<Event> = read(file.clone()).unwrap_or_default();
        let got = fresh.remove(email);
        let bad = failed.remove(email).unwrap_or_default();
        if let Some(list) = &got {
            // Replace what we had for this range with what the server says now.
            cached.retain(|e| !(overlaps(e, &from, &to) && !bad.contains(&e.calendar)));
            cached.extend(list.iter().cloned());
            if cached.len() > CACHED_EVENTS {
                cached.sort_by(|a, b| b.start.cmp(&a.start));
                cached.truncate(CACHED_EVENTS);
            }
            write(file, &cached);
        }
        out.extend(cached.into_iter().filter(|e| overlaps(e, &from, &to)));
    }
    out.sort_by(|a, b| a.start.cmp(&b.start));
    out.dedup_by(|a, b| a.href == b.href && a.start == b.start && a.recurrence_id == b.recurrence_id);
    Ok(EventsView { events: out, error })
}

/// Creates (no `href`) or changes an event; `move_to` puts it in another calendar.
#[tauri::command]
pub async fn calendar_save(state: State<'_, AppState>, account: String, calendar: String, href: Option<String>, input: EventInput, move_to: Option<String>) -> CmdResult<String> {
    let c = client_for(&state, Some(&account)).await?;
    let a = c.account().clone();
    if input.title.trim().is_empty() {
        return Err("Give the event a title".into());
    }
    if !input.keep_times && input.end < input.start {
        return Err("The event ends before it starts".into());
    }
    match href {
        None => caldav::create_event(&a, move_to.as_deref().unwrap_or(&calendar), &input).await.map_err(err),
        Some(h) => {
            let moving = move_to.as_ref().is_some_and(|m| m.trim_end_matches('/') != calendar.trim_end_matches('/'));
            if moving && a.uses_oauth() {
                return Err("Outlook events can't be moved to another calendar from here".into());
            }
            caldav::update_event(&a, &h, &input).await.map_err(err)?;
            match move_to.filter(|m| m.trim_end_matches('/') != calendar.trim_end_matches('/')) {
                Some(dest) => caldav::move_event(&a, &h, &dest).await.map_err(err),
                None => Ok(h),
            }
        }
    }
}

#[tauri::command]
pub async fn calendar_delete(state: State<'_, AppState>, account: String, href: String, etag: String) -> CmdResult<()> {
    let c = client_for(&state, Some(&account)).await?;
    caldav::delete_event(c.account(), &href, &etag).await.map_err(err)
}

#[derive(Deserialize)]
pub struct InviteAnswer {
    /// The invitation's iCalendar text, from the message.
    ics: String,
    /// ACCEPTED, TENTATIVE or DECLINED.
    partstat: String,
    /// Which of my addresses the invitation went to.
    me: String,
    #[serde(default)]
    my_name: String,
    /// Where to put it (accepted or maybe); none to leave the calendar alone.
    calendar: Option<Calendar>,
    /// Tell the organizer by mail.
    send_reply: bool,
}

#[derive(Serialize)]
pub struct InviteResult {
    stored: bool,
    replied: bool,
    /// Something worth saying (already in the calendar, no organizer to answer…).
    note: Option<String>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Answers a meeting invitation: files it in the calendar and tells the organizer.
#[tauri::command]
pub async fn invite_respond(state: State<'_, AppState>, account: Option<String>, answer: InviteAnswer) -> CmdResult<InviteResult> {
    let partstat = answer.partstat.to_ascii_uppercase();
    if !["ACCEPTED", "TENTATIVE", "DECLINED"].contains(&partstat.as_str()) {
        return Err("Unknown answer".into());
    }
    let ev = ics::parse_events(&answer.ics).into_iter().next().ok_or("This invitation has no event in it")?;
    let mut result = InviteResult { stored: false, replied: false, note: None };
    if partstat != "DECLINED" {
        if let Some(cal) = &answer.calendar {
            let owner = client_for(&state, Some(&cal.account)).await?;
            let text = ics::with_my_answer(&answer.ics, std::slice::from_ref(&answer.me), &partstat);
            match caldav::store_invitation(owner.account(), &cal.href, &ev.uid, &partstat, &text).await {
                Ok(()) => result.stored = true,
                Err(e) => result.note = Some(e.to_string()),
            }
        }
    }
    if answer.send_reply {
        match &ev.organizer {
            Some(org) if !org.email.eq_ignore_ascii_case(&answer.me) => {
                let c = client_for(&state, account.as_deref()).await?;
                let me = Attendee { email: answer.me.clone(), name: answer.my_name.clone(), status: partstat.clone() };
                let (verb, word) = match partstat.as_str() {
                    "ACCEPTED" => ("Accepted", "accepted"),
                    "TENTATIVE" => ("Maybe", "tentatively accepted"),
                    _ => ("Declined", "declined"),
                };
                let who = if answer.my_name.trim().is_empty() { answer.me.clone() } else { answer.my_name.clone() };
                let msg = OutgoingMessage {
                    to: vec![org.email.clone()],
                    subject: format!("{verb}: {}", ev.title),
                    body: format!("{who} has {word} this invitation: {}", ev.title),
                    from_email: Some(answer.me.clone()),
                    calendar: Some(ics::reply(&ev, &me, &partstat, now())),
                    ..Default::default()
                };
                smtp::send(c.account(), &msg).await.map_err(err)?;
                result.replied = true;
            }
            _ => {
                if result.note.is_none() {
                    result.note = Some("There's no organizer to answer".into());
                }
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap_rules() {
        let e = |s: &str, en: &str| Event { start: s.into(), end: en.into(), ..Default::default() };
        assert!(overlaps(&e("2026-12-20T10:00:00Z", "2026-12-20T11:00:00Z"), "2026-12-20T00:00:00Z", "2026-12-21T00:00:00Z"));
        assert!(!overlaps(&e("2026-12-19T10:00:00Z", "2026-12-19T11:00:00Z"), "2026-12-20T00:00:00Z", "2026-12-21T00:00:00Z"));
        assert!(overlaps(&e("2026-12-20", "2026-12-21"), "2026-12-20T00:00:00Z", "2026-12-21T00:00:00Z"));
        assert!(!overlaps(&e("2026-12-21", "2026-12-22"), "2026-12-20T00:00:00Z", "2026-12-21T00:00:00Z"));
    }
}
