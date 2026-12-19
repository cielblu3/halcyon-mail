//! Things that happen on their own: rules for new mail, VIP-only notifications,
//! snoozed mail coming back, and messages scheduled to send later.
//! They live in Rust so they work while the window is closed (the app keeps running in the tray).

use mail_core::{ImapClient, MessageSummary, OutgoingMessage, smtp};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use super::{AppState, CmdResult, client_for, config_file, deliver, err, notify, window_is_active};

pub const SNOOZE_FOLDER: &str = "Snoozed";

/// A rule for incoming mail: if <field> contains <text>, do <action>.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Rule {
    /// "from", "to" or "subject"
    pub field: String,
    pub contains: String,
    /// "move", "read" or "flag"
    pub action: String,
    /// Destination mailbox for "move".
    pub folder: String,
    pub enabled: bool,
}

impl Rule {
    fn matches(&self, m: &MessageSummary) -> bool {
        let needle = self.contains.trim().to_lowercase();
        if !self.enabled || needle.is_empty() {
            return false;
        }
        let hay = match self.field.as_str() {
            "from" => &m.from,
            "to" => &m.to,
            "subject" => &m.subject,
            _ => return false,
        };
        hay.to_lowercase().contains(&needle)
    }
}

pub fn sender_email(from: &str) -> String {
    let s = from.rsplit('<').next().unwrap_or(from);
    s.trim().trim_end_matches('>').trim().to_lowercase()
}

pub fn is_vip(vips: &[String], m: &MessageSummary) -> bool {
    let e = sender_email(&m.from);
    vips.iter().any(|v| v.trim().eq_ignore_ascii_case(&e))
}

/// Applies the rules to these Inbox messages. Returns the UIDs that were moved out of the Inbox
/// or marked read, so they don't trigger a notification.
pub async fn apply_rules(c: &ImapClient, rules: &[Rule], folder: &str, msgs: &[MessageSummary]) -> Vec<u32> {
    let mut quiet = Vec::new();
    let mut moves: Vec<(String, Vec<u32>)> = Vec::new();
    for r in rules.iter().filter(|r| r.enabled) {
        let uids: Vec<u32> = msgs.iter().filter(|m| r.matches(m)).map(|m| m.uid).collect();
        if uids.is_empty() {
            continue;
        }
        match r.action.as_str() {
            "read" => {
                if c.set_flag(folder, &uids, "\\Seen", true).await.is_ok() {
                    quiet.extend(&uids);
                }
            }
            "flag" => {
                let _ = c.set_flag(folder, &uids, "\\Flagged", true).await;
            }
            "move" if !r.folder.trim().is_empty() && r.folder != folder => {
                // A message moves once, to the first matching rule's mailbox.
                let fresh: Vec<u32> = uids.into_iter().filter(|u| !moves.iter().any(|(_, l)| l.contains(u))).collect();
                if !fresh.is_empty() {
                    moves.push((r.folder.clone(), fresh));
                }
            }
            _ => {}
        }
    }
    for (dest, uids) in moves {
        if c.move_many(folder, &uids, &dest).await.is_ok() {
            quiet.extend(&uids);
        }
    }
    quiet
}

/// Runs the rules over the newest 500 Inbox messages.
#[tauri::command]
pub async fn run_rules(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<usize> {
    let c = client_for(&state, account.as_deref()).await?;
    let rules = state.prefs.lock().unwrap().rules.clone();
    let msgs = c.recent("INBOX", 500).await.map_err(err)?;
    let n = apply_rules(&c, &rules, "INBOX", &msgs).await.len();
    let _ = app.emit("inbox-changed", c.account().email.clone());
    Ok(n)
}

/// Inbox messages from your VIPs.
#[tauri::command]
pub async fn vip_messages(state: State<'_, AppState>, account: Option<String>) -> CmdResult<Vec<MessageSummary>> {
    let c = client_for(&state, account.as_deref()).await?;
    let vips = state.prefs.lock().unwrap().vips.clone();
    c.from_any("INBOX", &vips, 300).await.map_err(err)
}

// ---------- schedule: send later + snooze ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ScheduledSend {
    pub id: String,
    /// Unix time (seconds) to send at.
    pub at: i64,
    pub message: OutgoingMessage,
    /// Account to send from (the primary one when empty).
    #[serde(default)]
    pub account: Option<String>,
    /// Written while offline (or the server couldn't be reached): sent as soon as we're back.
    #[serde(default)]
    pub outbox: bool,
}

/// A sent message to check for replies.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FollowUp {
    pub message_id: String,
    pub subject: String,
    pub to: String,
    /// Unix time (seconds) to check by.
    pub at: i64,
    #[serde(default)]
    pub account: Option<String>,
    /// No reply came in time; shown until dismissed or answered.
    #[serde(default)]
    pub due: bool,
    /// Last time a due follow-up was checked again for a late reply.
    #[serde(default)]
    pub checked: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Snooze {
    pub message_id: String,
    pub subject: String,
    pub from: String,
    /// Unix time (seconds) when it comes back.
    pub until: i64,
    /// Where it goes back to.
    pub folder: String,
    /// Account the message belongs to (the primary one when empty).
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Schedule {
    pub sends: Vec<ScheduledSend>,
    pub snoozes: Vec<Snooze>,
    pub followups: Vec<FollowUp>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

pub fn load_schedule(app: &AppHandle) -> Schedule {
    config_file(app, "schedule.json")
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_schedule(app: &AppHandle, s: &Schedule) -> CmdResult<()> {
    std::fs::write(config_file(app, "schedule.json")?, serde_json::to_vec_pretty(s).map_err(err)?).map_err(err)
}

/// Changes the schedule on disk (one writer at a time) and tells the window.
pub fn update_schedule<T>(app: &AppHandle, f: impl FnOnce(&mut Schedule) -> T) -> CmdResult<T> {
    let state = app.state::<AppState>();
    let _guard = state.schedule_lock.lock().unwrap();
    let mut s = load_schedule(app);
    let out = f(&mut s);
    save_schedule(app, &s)?;
    let _ = app.emit("schedule-changed", ());
    Ok(out)
}

#[derive(Serialize)]
pub struct ScheduleView {
    sends: Vec<ScheduledSendView>,
    snoozes: Vec<Snooze>,
    followups: Vec<FollowUp>,
}

#[derive(Serialize)]
pub struct ScheduledSendView {
    id: String,
    at: i64,
    to: String,
    subject: String,
    outbox: bool,
}

#[tauri::command]
pub fn get_schedule(app: AppHandle) -> ScheduleView {
    let s = load_schedule(&app);
    ScheduleView {
        sends: s
            .sends
            .iter()
            .map(|x| ScheduledSendView {
                id: x.id.clone(),
                at: x.at,
                to: [x.message.to.clone(), x.message.cc.clone()].concat().join(", "),
                subject: x.message.subject.clone(),
                outbox: x.outbox,
            })
            .collect(),
        snoozes: s.snoozes,
        followups: s.followups,
    }
}

#[tauri::command]
pub async fn schedule_send(app: AppHandle, state: State<'_, AppState>, account: Option<String>, mut message: OutgoingMessage, at: i64) -> CmdResult<String> {
    let c = client_for(&state, account.as_deref()).await?;
    smtp::build(c.account(), &message).map_err(err)?;
    if at <= now() {
        return Err("Pick a time in the future".into());
    }
    // The schedule holds the message now; the draft would otherwise linger and could be sent twice.
    if let Some(d) = message.draft_id.take() {
        let _ = c.delete_draft(&d).await;
    }
    let id = format!("later-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let item = ScheduledSend { id: id.clone(), at, message, account: Some(c.account().email.clone()), outbox: false };
    update_schedule(&app, |s| s.sends.push(item))?;
    Ok(id)
}

/// Takes a scheduled message back (to edit it); it won't be sent.
#[tauri::command]
pub fn cancel_scheduled(app: AppHandle, id: String) -> CmdResult<Option<OutgoingMessage>> {
    update_schedule(&app, |s| {
        let i = s.sends.iter().position(|x| x.id == id)?;
        Some(s.sends.remove(i).message)
    })
}

#[tauri::command]
pub fn send_scheduled_now(app: AppHandle, id: String) -> CmdResult<()> {
    update_schedule(&app, |s| {
        if let Some(x) = s.sends.iter_mut().find(|x| x.id == id) {
            x.at = 0;
        }
    })?;
    tick_soon(&app);
    Ok(())
}

/// Keeps a message that couldn't go out (offline) and sends it once we're back online.
pub fn put_in_outbox(app: &AppHandle, account: &str, message: OutgoingMessage) -> CmdResult<String> {
    let id = format!("outbox-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let item = ScheduledSend { id: id.clone(), at: now() + 30, message, account: Some(account.to_string()), outbox: true };
    update_schedule(app, |s| s.sends.push(item))?;
    Ok(id)
}

/// Remembers a sent message, to say so if nobody has answered by then.
pub fn add_follow_up(app: &AppHandle, account: &str, message_id: &str, message: &OutgoingMessage, days: u32) {
    let f = FollowUp {
        message_id: message_id.to_string(),
        subject: message.subject.clone(),
        to: message.to.join(", "),
        at: now() + days.clamp(1, 60) as i64 * 86400,
        account: Some(account.to_string()),
        due: false,
        checked: 0,
    };
    let _ = update_schedule(app, |s| {
        s.followups.retain(|x| x.message_id != f.message_id);
        s.followups.push(f);
    });
}

#[tauri::command]
pub fn dismiss_follow_up(app: AppHandle, message_id: String) -> CmdResult<()> {
    update_schedule(&app, |s| s.followups.retain(|x| x.message_id != message_id))
}

/// Errors that mean "no connection" rather than "the server said no".
pub fn is_network_error(e: &str) -> bool {
    if !crate::offline::is_online() { return true; }
    let e = e.to_lowercase();
    ["connect", "dns", "resolve", "lookup", "timed out", "timeout", "didn't answer", "network", "unreachable", "no route", "broken pipe", "connection reset", "os error 10051", "os error 10060", "os error 11001"]
        .iter()
        .any(|k| e.contains(k))
}

#[derive(Deserialize)]
pub struct SnoozeItem {
    uid: u32,
    message_id: String,
    subject: String,
    from: String,
}

/// Moves messages to the Snoozed mailbox until `until`; then they come back, unread.
#[tauri::command]
pub async fn snooze(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, items: Vec<SnoozeItem>, until: i64) -> CmdResult<usize> {
    let c = client_for(&state, account.as_deref()).await?;
    let items: Vec<SnoozeItem> = items.into_iter().filter(|i| !i.message_id.trim().is_empty()).collect();
    if items.is_empty() {
        return Err("These messages can't be snoozed (they have no Message-ID).".into());
    }
    if until <= now() {
        return Err("Pick a time in the future".into());
    }
    let dest = c.ensure_folder(SNOOZE_FOLDER).await.map_err(err)?;
    let uids: Vec<u32> = items.iter().map(|i| i.uid).collect();
    c.move_many(&folder, &uids, &dest).await.map_err(err)?;
    let back = if folder == dest { "INBOX".to_string() } else { folder.clone() };
    let n = items.len();
    update_schedule(&app, |s| {
        for i in items {
            s.snoozes.retain(|x| x.message_id != i.message_id);
            s.snoozes.push(Snooze { message_id: i.message_id, subject: i.subject, from: i.from, until, folder: back.clone(), account: Some(c.account().email.clone()) });
        }
    })?;
    Ok(n)
}

/// Brings a snoozed message back now.
#[tauri::command]
pub async fn unsnooze(app: AppHandle, state: State<'_, AppState>, account: Option<String>, message_id: String) -> CmdResult<()> {
    let c = client_for(&state, account.as_deref()).await?;
    let entry = load_schedule(&app).snoozes.into_iter().find(|s| s.message_id == message_id);
    let c = match entry.as_ref().and_then(|e| e.account.clone()) {
        Some(a) => client_for(&state, Some(&a)).await.unwrap_or(c),
        None => c,
    };
    let back = entry.map(|e| e.folder).unwrap_or_else(|| "INBOX".into());
    bring_back(&c, &message_id, &back).await.map_err(err)?;
    update_schedule(&app, |s| s.snoozes.retain(|x| x.message_id != message_id))?;
    let _ = app.emit("inbox-changed", c.account().email.clone());
    Ok(())
}

async fn bring_back(c: &ImapClient, message_id: &str, back: &str) -> anyhow::Result<()> {
    let uids = c.find_by_message_id(SNOOZE_FOLDER, message_id).await?;
    if uids.is_empty() {
        return Ok(()); // moved or deleted by hand meanwhile
    }
    c.set_flag(SNOOZE_FOLDER, &uids, "\\Seen", false).await?;
    c.move_many(SNOOZE_FOLDER, &uids, back).await
}

fn tick_soon(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { tick(&app).await });
}

/// Sends what's due and returns snoozed mail whose time has come.
async fn tick(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.clients.read().await.is_empty() {
        return;
    }
    let t = now();
    let due = match update_schedule(app, |s| {
        let (due, keep): (Vec<_>, Vec<_>) = s.sends.drain(..).partition(|x| x.at <= t);
        s.sends = keep;
        due
    }) {
        Ok(d) => d,
        Err(_) => return,
    };
    for item in due {
        let result = match client_for(&state, item.account.as_deref()).await {
            Ok(c) => deliver(app, c, item.id.clone(), item.message.clone()).await,
            Err(e) => crate::SendResult { id: item.id.clone(), error: Some(e), ..Default::default() },
        };
        if let Some(e) = &result.error {
            // Put it back so it isn't lost.
            let mut again = item.clone();
            if is_network_error(e) {
                // Still offline: try again soon, quietly.
                again.outbox = true;
                again.at = t + 60;
                let _ = update_schedule(app, |s| s.sends.push(again));
                continue;
            }
            again.at = t + 300;
            let _ = update_schedule(app, |s| s.sends.push(again));
            notify(app, "Scheduled message not sent", &format!("{}: {e}. Trying again in 5 minutes.", item.message.subject), None);
        } else if item.outbox && !window_is_active(app) {
            notify(app, "Sent from Outbox", &item.message.subject, None);
        }
        let _ = app.emit("send-finished", result);
    }
    check_follow_ups(app, t).await;
    let back: Vec<Snooze> = load_schedule(app).snoozes.into_iter().filter(|s| s.until <= t).collect();
    for s in back {
        let Ok(c) = client_for(&state, s.account.as_deref()).await else { continue };
        if bring_back(&c, &s.message_id, &s.folder).await.is_ok() {
            let _ = update_schedule(app, |sch| sch.snoozes.retain(|x| x.message_id != s.message_id));
            if !window_is_active(app) && state.prefs.lock().unwrap().notifications {
                notify(app, &format!("Back from snooze: {}", s.from.split('<').next().unwrap_or("").trim()), &s.subject, None);
            }
            let _ = app.emit("inbox-changed", c.account().email.clone());
        }
    }
}

/// Follow-ups whose time has come: drop the answered ones, tell about the rest.
/// Ones already shown are looked at again every 30 minutes, in case a reply came late.
async fn check_follow_ups(app: &AppHandle, t: i64) {
    let state = app.state::<AppState>();
    let todo: Vec<FollowUp> = load_schedule(app)
        .followups
        .into_iter()
        .filter(|f| if f.due { t - f.checked >= 1800 } else { f.at <= t })
        .collect();
    for f in todo {
        let Ok(c) = client_for(&state, f.account.as_deref()).await else { continue };
        let Ok(n) = c.replies_to("INBOX", &f.message_id).await else { continue };
        if n > 0 {
            let _ = update_schedule(app, |s| s.followups.retain(|x| x.message_id != f.message_id));
            continue;
        }
        let first = !f.due;
        let _ = update_schedule(app, |s| {
            if let Some(x) = s.followups.iter_mut().find(|x| x.message_id == f.message_id) {
                x.due = true;
                x.checked = t;
            }
        });
        if first && state.prefs.lock().unwrap().notifications {
            notify(app, "No reply yet", &format!("{} · to {}", f.subject, f.to.split('<').next().unwrap_or("").trim()), None);
        }
    }
}

/// Checks the schedule every 30 seconds for as long as the app runs.
pub fn start_scheduler(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tick(&app).await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}
