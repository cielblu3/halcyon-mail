use std::collections::HashMap;
mod automation;
mod browser;
mod offline;
mod calendar;
mod desktop;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use mail_core::watch::{WatchEvent, poll_inbox, watch_inbox};
use mail_core::{Account, Folder, ImapClient, MessageDetail, MessagePage, OutgoingMessage, secrets, smtp};
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as _};
#[cfg(not(windows))]
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::RwLock;
use tauri::async_runtime::JoinHandle;

const PAGE_SIZE: u32 = 50;
/// Passed by Windows at login (see autostart) so the app starts quietly in the tray.
const HIDDEN_ARG: &str = "--hidden";

/// Errors cross the IPC boundary as plain strings.
type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// App-level preferences that Rust needs even when no window is open.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct Prefs {
    /// Closing the window keeps the app running (tray + notifications).
    run_in_background: bool,
    show_tray_icon: bool,
    notifications: bool,
    /// Play the Windows mail sound with new-mail notifications.
    notification_sound: bool,
    start_with_windows: bool,
    /// How new mail is found: "push" (IMAP IDLE), "manual", or the minutes between checks.
    mail_check: String,
    /// Senders you marked as VIP (lowercase addresses).
    vips: Vec<String>,
    /// Only notify for mail from VIPs.
    vip_only: bool,
    /// Rules applied to new Inbox mail.
    rules: Vec<automation::Rule>,
    /// Keep the folder list, newest messages and read mail on this PC for offline use.
    offline_cache: bool,
    /// Most disk space (MB) saved mail may use; the oldest saved messages are removed past it. 0 = no limit.
    offline_cache_mb: u32,
    /// Accounts (lowercase addresses) whose new mail doesn't notify.
    quiet_accounts: Vec<String>,
    /// Do not disturb: no notifications between these local times ("22:00" to "07:00").
    dnd_enabled: bool,
    dnd_start: String,
    dnd_end: String,
    /// The newest app version whose What's New was shown. Kept here, on disk, rather than
    /// only in WebView2's storage, which can lose a write if the app closes right away.
    last_version: String,
    /// The welcome dialog was shown (kept on disk for the same reason as last_version).
    welcomed: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { run_in_background: true, show_tray_icon: true, notifications: true, notification_sound: true, start_with_windows: false, mail_check: "push".into(), vips: vec![], vip_only: false, rules: vec![], offline_cache: true, offline_cache_mb: 500, quiet_accounts: vec![], dnd_enabled: false, dnd_start: "22:00".into(), dnd_end: "07:00".into(), last_version: String::new(), welcomed: false }
    }
}

#[derive(Default)]
struct AppState {
    /// Signed-in accounts; the first is the primary one.
    clients: RwLock<Vec<Arc<ImapClient>>>,
    /// IMAP IDLE watchers, by account address.
    watchers: StdMutex<HashMap<String, JoinHandle<()>>>,
    /// Asks the watchers that aren't on push to check now.
    check_now: StdMutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    prefs: StdMutex<Prefs>,
    tray: StdMutex<Option<TrayIcon>>,
    /// Last known push status, so a window opened later can show it.
    push_status: StdMutex<String>,
    /// Serializes changes to schedule.json.
    schedule_lock: StdMutex<()>,
    /// Messages waiting out the undo-send delay, by send id.
    pending_sends: StdMutex<HashMap<String, JoinHandle<()>>>,
    /// Accounts are loaded once, by whichever comes first: start-up or the window.
    restored: tokio::sync::Mutex<bool>,
    /// Bumped whenever the window is shown, so a pending "free memory" step knows to stop.
    show_gen: AtomicU64,
    /// The window has unsaved work (a message being written), so it must not be closed.
    ui_busy: AtomicBool,
    /// Mica is on (Windows 11 and the setting allows it).
    mica: AtomicBool,
    /// A message a notification asked to open, waiting for the window to pick it up.
    pending_open: StdMutex<Option<OpenTarget>>,
    /// A jump-list task (New Message, Calendar, Contacts) waiting for the window.
    pending_action: StdMutex<Option<String>>,
}

/// What we keep on disk. The password lives in Windows Credential Manager, never here.
#[derive(Serialize, Deserialize, Clone)]
struct SavedAccount {
    email: String,
    display_name: String,
}

fn config_file(app: &AppHandle, name: &str) -> CmdResult<PathBuf> {
    let dir = app.path().app_config_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir.join(name))
}

/// The window's own settings (look, panel sizes, signatures...). WebView2's storage keeps
/// a copy too, but it can lose recent changes when the app closes, so this file is the
/// one that counts.
#[tauri::command]
fn get_ui_settings(app: AppHandle) -> Option<serde_json::Value> {
    let path = config_file(&app, "ui-settings.json").ok()?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[tauri::command]
fn set_ui_settings(app: AppHandle, settings: serde_json::Value) -> CmdResult<()> {
    let path = config_file(&app, "ui-settings.json")?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&settings).map_err(err)?).map_err(err)?;
    std::fs::rename(&tmp, &path).map_err(err)
}

fn load_prefs(app: &AppHandle) -> Prefs {
    config_file(app, "prefs.json")
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The account with this address, or the primary one when none is given.
async fn client_for(state: &State<'_, AppState>, account: Option<&str>) -> CmdResult<Arc<ImapClient>> {
    let clients = state.clients.read().await;
    match account.filter(|a| !a.is_empty()) {
        Some(a) => clients
            .iter()
            .find(|c| c.account().email.eq_ignore_ascii_case(a))
            .cloned()
            .ok_or_else(|| format!("{a} isn't signed in")),
        None => clients.first().cloned().ok_or_else(|| "Not signed in".to_string()),
    }
}

/// Saved accounts (passwords stay in Windows Credential Manager). Migrates the single-account file.
fn load_accounts(app: &AppHandle) -> Vec<Account> {
    let read = |name: &str| config_file(app, name).ok().and_then(|p| std::fs::read(p).ok());
    if let Some(list) = read("accounts.json").and_then(|b| serde_json::from_slice::<Vec<Account>>(&b).ok()) {
        return list;
    }
    read("account.json")
        .and_then(|b| serde_json::from_slice::<SavedAccount>(&b).ok())
        .map(|s| vec![Account { email: s.email, display_name: s.display_name, ..Default::default() }])
        .unwrap_or_default()
}

fn save_accounts(app: &AppHandle, list: &[Account]) -> CmdResult<()> {
    std::fs::write(config_file(app, "accounts.json")?, serde_json::to_vec_pretty(list).map_err(err)?).map_err(err)
}

#[derive(Serialize)]
struct AccountInfo {
    email: String,
    display_name: String,
    provider: String,
    provider_name: String,
    calendars: bool,
    contacts: bool,
}

fn info(a: &Account) -> AccountInfo {
    AccountInfo { email: a.email.clone(), display_name: a.display_name.clone(), provider: a.provider.clone(), provider_name: a.provider_name().to_string(), calendars: a.has_calendars(), contacts: a.has_contacts() }
}

#[tauri::command]
async fn list_accounts(state: State<'_, AppState>) -> CmdResult<Vec<AccountInfo>> {
    Ok(state.clients.read().await.iter().map(|c| info(c.account())).collect())
}

/// The main window, created again if it was closed to save memory.
fn ensure_main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(w) = app.get_webview_window("main") {
        return Some(w);
    }
    let config = app.config().app.windows.iter().find(|w| w.label == "main").cloned()?;
    let w = tauri::WebviewWindowBuilder::from_config(app, &config).ok()?.build().ok()?;
    let dark = w.theme().map(|t| t == tauri::Theme::Dark).unwrap_or(false);
    apply_backdrop(&w, dark, app.state::<AppState>().mica.load(Ordering::SeqCst));
    Some(w)
}

fn show_main_window(app: &AppHandle) {
    app.state::<AppState>().show_gen.fetch_add(1, Ordering::SeqCst);
    if let Some(w) = ensure_main_window(app) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Hides the window to the tray. Mail checks, notifications and scheduled sends keep running.
fn hide_to_tray(window: &tauri::Window) {
    let _ = window.hide();
}

// ---------- muted conversations ----------

/// Message-IDs of muted conversations, kept in muted.json (owned by Rust, so the window's
/// copy of the preferences can't overwrite it).
fn load_muted(app: &AppHandle) -> Vec<String> {
    config_file(app, "muted.json").ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_muted(app: &AppHandle, ids: &[String]) -> CmdResult<()> {
    // Keep the newest 3000 ids.
    let start = ids.len().saturating_sub(3000);
    std::fs::write(config_file(app, "muted.json")?, serde_json::to_vec(&ids[start..]).map_err(err)?).map_err(err)
}

fn norm_id(id: &str) -> String {
    id.trim().trim_start_matches('<').trim_end_matches('>').to_ascii_lowercase()
}

/// New messages that belong to a muted conversation. Their own ids are added, so later replies match too.
fn muted_matches(app: &AppHandle, msgs: &[mail_core::MessageSummary]) -> Vec<u32> {
    let mut ids = load_muted(app);
    if ids.is_empty() {
        return vec![];
    }
    let set: std::collections::HashSet<String> = ids.iter().cloned().collect();
    let mut hits = vec![];
    for m in msgs {
        let linked = m.in_reply_to.iter().chain(m.references.iter()).map(|r| norm_id(r)).any(|r| set.contains(&r));
        if linked || set.contains(&norm_id(&m.message_id)) {
            hits.push(m.uid);
            if !m.message_id.is_empty() {
                ids.push(norm_id(&m.message_id));
            }
        }
    }
    if !hits.is_empty() {
        let _ = save_muted(app, &ids);
    }
    hits
}

#[tauri::command]
fn muted_ids(app: AppHandle) -> Vec<String> {
    load_muted(&app)
}

/// Mutes (or unmutes) a conversation, given all the Message-IDs it contains.
#[tauri::command]
fn set_muted(app: AppHandle, ids: Vec<String>, muted: bool) -> CmdResult<Vec<String>> {
    let mut list = load_muted(&app);
    let these: Vec<String> = ids.iter().map(|i| norm_id(i)).filter(|i| !i.is_empty()).collect();
    if muted {
        for i in these {
            if !list.contains(&i) {
                list.push(i);
            }
        }
    } else {
        list.retain(|i| !these.contains(i));
    }
    save_muted(&app, &list)?;
    Ok(list)
}

// ---------- do not disturb ----------

/// Minutes since local midnight.
#[cfg(windows)]
fn local_minutes() -> u32 {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    t.wHour as u32 * 60 + t.wMinute as u32
}

#[cfg(not(windows))]
fn local_minutes() -> u32 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    ((secs / 60) % 1440) as u32
}

fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Whether `now` falls in the quiet hours; the range may wrap past midnight (22:00 to 07:00).
fn in_quiet_hours(start: &str, end: &str, now: u32) -> bool {
    let (Some(a), Some(b)) = (parse_hhmm(start), parse_hhmm(end)) else { return false };
    if a == b {
        return false;
    }
    if a < b { now >= a && now < b } else { now >= a || now < b }
}

// ---------- unsubscribe, about ----------

/// One-click unsubscribe (RFC 8058): an https POST, sent from the app with no cookies.
#[tauri::command]
async fn unsubscribe_one_click(url: String) -> CmdResult<()> {
    if !url.to_ascii_lowercase().starts_with("https://") {
        return Err("Only secure (https) unsubscribe links are used".into());
    }
    mail_core::carddav::one_click_unsubscribe(&url).await.map_err(err)
}

#[derive(Serialize)]
struct AppInfo {
    name: String,
    version: String,
    webview: String,
}

#[tauri::command]
fn app_info(app: AppHandle) -> AppInfo {
    AppInfo {
        name: app.package_info().name.clone(),
        version: app.package_info().version.to_string(),
        webview: tauri::webview_version().unwrap_or_default(),
    }
}

/// The window tells us when it holds unsaved work (an open message being written).
#[tauri::command]
fn set_ui_busy(state: State<'_, AppState>, busy: bool) {
    state.ui_busy.store(busy, Ordering::SeqCst);
}

/// The message a clicked notification wants opened, if the window hasn't opened it yet.
#[tauri::command]
fn take_pending_open(state: State<'_, AppState>) -> Option<OpenTarget> {
    state.pending_open.lock().unwrap().take()
}

fn window_is_active(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
        .unwrap_or(false)
}

fn set_push_status(app: &AppHandle, status: &str) {
    *app.state::<AppState>().push_status.lock().unwrap() = status.to_string();
    let _ = app.emit("push-status", status);
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Looks for new mail right away in the accounts that aren't on push, so rules run on it too.
#[tauri::command]
fn check_mail_now(state: State<'_, AppState>) {
    state.check_now.lock().unwrap().values().for_each(|n| n.notify_one());
}

/// Starts (or restarts) the new-mail watcher for one account: IMAP IDLE, or timed or manual checks.
fn start_watcher(app: &AppHandle, account: Account) {
    let state = app.state::<AppState>();
    let handle = app.clone();
    let email = account.email.clone();
    let key = email.to_lowercase();
    let mode = state.prefs.lock().unwrap().mail_check.clone();
    let push = mode != "manual" && mode.parse::<u64>().is_err();
    let every = mode.parse::<u64>().ok().map(|m| std::time::Duration::from_secs(m.clamp(1, 1440) * 60));
    let wake = Arc::new(tokio::sync::Notify::new());
    {
        let mut wakes = state.check_now.lock().unwrap();
        if push { wakes.remove(&key) } else { wakes.insert(key.clone(), wake.clone()) };
    }
    let task = tauri::async_runtime::spawn(async move {
        let on_event = move |event| match event {
            WatchEvent::Connected if push => set_push_status(&handle, "connected"),
            WatchEvent::Connected => set_push_status(&handle, &format!("checked:{}", now_ms())),
            WatchEvent::Disconnected(e) => {
                eprintln!("new-mail check failed: {e}");
                set_push_status(&handle, if push { "reconnecting" } else { "failed" });
            }
            WatchEvent::Changed => {
                let _ = handle.emit("inbox-changed", email.clone());
            }
            WatchEvent::NewMail(msgs) => {
                let handle2 = handle.clone();
                let email2 = email.clone();
                tauri::async_runtime::spawn(async move { on_new_mail(handle2, email2, msgs).await });
            }
        };
        if push { watch_inbox(account, on_event).await } else { poll_inbox(account, every, wake, on_event).await }
    });
    if let Some(old) = state.watchers.lock().unwrap().insert(key, task) {
        old.abort();
    }
}

/// New Inbox mail: run the rules, then notify (only for VIPs if that's set).
async fn on_new_mail(handle: AppHandle, account: String, msgs: Vec<mail_core::MessageSummary>) {
    let (rules, vips, vip_only) = {
        let state = handle.state::<AppState>();
        let p = state.prefs.lock().unwrap();
        (p.rules.clone(), p.vips.clone(), p.vip_only)
    };
    let client = client_for(&handle.state::<AppState>(), Some(&account)).await.ok();
    let mut msgs = msgs;
    if let Some(c) = client {
        if rules.iter().any(|r| r.enabled) {
            let quiet = automation::apply_rules(&c, &rules, "INBOX", &msgs).await;
            msgs.retain(|m| !quiet.contains(&m.uid));
        }
    }
    if vip_only {
        msgs.retain(|m| automation::is_vip(&vips, m));
    }
    // Muted conversations stay quiet (and replies to them are muted too).
    let muted = muted_matches(&handle, &msgs);
    msgs.retain(|m| !muted.contains(&m.uid));
    let (quiet_account, dnd) = {
        let state = handle.state::<AppState>();
        let p = state.prefs.lock().unwrap();
        (p.quiet_accounts.iter().any(|a| a.eq_ignore_ascii_case(&account)), p.dnd_enabled && in_quiet_hours(&p.dnd_start, &p.dnd_end, local_minutes()))
    };
    if quiet_account || dnd {
        msgs.clear();
    }
    let _ = handle.emit("inbox-changed", account.clone());
    if msgs.is_empty() {
        return;
    }
    {
        {
                let wants = handle.state::<AppState>().prefs.lock().unwrap().notifications;
                let notify_now = wants && !window_is_active(&handle);
                if notify_now {
                    let sender = |m: &mail_core::MessageSummary| {
                        m.from.split('<').next().unwrap_or(&m.from).trim().trim_matches('"').to_string()
                    };
                    let (title, body) = if msgs.len() == 1 {
                        (sender(&msgs[0]), msgs[0].subject.clone())
                    } else {
                        (
                            format!("{} new messages", msgs.len()),
                            msgs.iter().take(3).map(sender).collect::<Vec<_>>().join(", "),
                        )
                    };
                    let target = msgs.first().map(|m| OpenTarget { account: account.clone(), folder: "INBOX".into(), uid: m.uid });
                    // A sign-in code gets a Copy button right on the notification.
                    let code = if msgs.len() == 1 { find_code(&handle, &account, &msgs[0]).await } else { None };
                    match code {
                        Some(code) => {
                            let body = format!("Code {code} · {body}");
                            if let Err(e) = show_toast_with(&handle, &title, &body, target, Some(code)) {
                                eprintln!("notification failed: {e}");
                            }
                        }
                        None => notify(&handle, &title, &body, target),
                    }
                }
        }
    }
}

/// Stops one account's watcher, or all of them.
fn stop_watcher(app: &AppHandle, email: Option<&str>) {
    let state = app.state::<AppState>();
    let mut wakes = state.check_now.lock().unwrap();
    match email {
        Some(e) => drop(wakes.remove(&e.to_lowercase())),
        None => wakes.clear(),
    }
    drop(wakes);
    let mut w = state.watchers.lock().unwrap();
    match email {
        Some(e) => {
            if let Some(t) = w.remove(&e.to_lowercase()) {
                t.abort();
            }
        }
        None => w.drain().for_each(|(_, t)| t.abort()),
    }
    if w.is_empty() {
        set_push_status(app, "off");
    }
}

/// Restores the saved accounts on start-up. Returns None when the user must sign in.
#[tauri::command]
async fn restore_session(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<SavedAccount>> {
    if let Some(c) = state.clients.read().await.first() {
        // Already running (window reopened from the tray).
        let a = c.account();
        return Ok(Some(SavedAccount { email: a.email.clone(), display_name: a.display_name.clone() }));
    }
    restore_accounts(&app).await?;
    let clients = state.clients.read().await;
    Ok(clients.first().map(|c| SavedAccount { email: c.account().email.clone(), display_name: c.account().display_name.clone() }))
}

/// Loads the saved accounts and starts watching their inboxes, once per run. Runs at start-up
/// too, so new-mail notifications work even before (or without) the window being opened.
async fn restore_accounts(app: &AppHandle) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let mut done = state.restored.lock().await;
    if *done {
        return Ok(());
    }
    let mut clients = Vec::new();
    for mut account in load_accounts(app) {
        let Some(password) = secrets::load_password(&account.email).map_err(err)? else { continue };
        account.password = password;
        start_watcher(app, account.clone());
        clients.push(Arc::new(ImapClient::new(account)));
    }
    *state.clients.write().await = clients;
    *done = true;
    Ok(())
}

/// Signs in to an account: the first one, or another one added from Settings.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn sign_in(
    app: AppHandle,
    state: State<'_, AppState>,
    email: String,
    display_name: String,
    password: String,
    provider: Option<String>,
    imap_host: Option<String>,
    imap_port: Option<u16>,
    smtp_host: Option<String>,
    smtp_port: Option<u16>,
    login: Option<String>,
    caldav_url: Option<String>,
    carddav_url: Option<String>,
) -> CmdResult<SavedAccount> {
    let email = email.trim().to_string();
    let password: String = password.chars().filter(|c| !c.is_whitespace()).collect();
    let display_name = if display_name.trim().is_empty() {
        email.split('@').next().unwrap_or_default().to_string()
    } else {
        display_name.trim().to_string()
    };
    if state.clients.read().await.iter().any(|c| c.account().email.eq_ignore_ascii_case(&email)) {
        return Err(format!("{email} is already added"));
    }
    let provider = provider.filter(|p| !p.is_empty()).unwrap_or_else(|| mail_core::account::guess_provider(&email).to_string());
    let mut account = Account::with_preset(&email, &display_name, &password, &provider);
    if provider == "imap" {
        account.provider = "imap".into();
        account.imap_host = imap_host.filter(|h| !h.trim().is_empty()).ok_or("Enter the IMAP server")?.trim().to_string();
        account.imap_port = imap_port.unwrap_or(993);
        account.smtp_host = smtp_host.filter(|h| !h.trim().is_empty()).ok_or("Enter the SMTP server")?.trim().to_string();
        account.smtp_port = smtp_port.unwrap_or(587);
        account.save_sent = true;
        account.caldav_url = dav_address(caldav_url)?;
        account.carddav_url = dav_address(carddav_url)?;
    }
    account.login = login.filter(|l| !l.trim().is_empty());
    add_account(&app, &state, account).await
}

/// A calendar or contacts server as typed: https only, because the password is sent to it.
fn dav_address(typed: Option<String>) -> CmdResult<Option<String>> {
    let Some(t) = typed.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else { return Ok(None) };
    if t.starts_with("http://") {
        return Err("The calendar and contacts servers must start with https://".into());
    }
    Ok(Some(if t.starts_with("https://") { t } else { format!("https://{t}") }))
}

/// Checks the sign-in, stores the secret and adds the account to the list.
async fn add_account(app: &AppHandle, state: &State<'_, AppState>, account: Account) -> CmdResult<SavedAccount> {
    let (email, display_name) = (account.email.clone(), account.display_name.clone());
    let client = ImapClient::new(account.clone());
    client.check_login().await.map_err(err)?;
    secrets::save_password(&email, &account.password).map_err(err)?;
    let mut list = load_accounts(app);
    let saved = Account { password: String::new(), ..account.clone() };
    // Signing in again keeps the account's place in the list.
    match list.iter().position(|a| a.email.eq_ignore_ascii_case(&email)) {
        Some(i) => list[i] = saved,
        None => list.push(saved),
    }
    save_accounts(app, &list)?;
    {
        let client = Arc::new(client);
        let mut clients = state.clients.write().await;
        match clients.iter().position(|c| c.account().email.eq_ignore_ascii_case(&email)) {
            Some(i) => clients[i] = client,
            None => clients.push(client),
        }
    }
    start_watcher(app, account);
    let _ = app.emit("accounts-changed", ());
    Ok(SavedAccount { email, display_name })
}

static MS_CANCEL: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Reads one browser request from the loopback listener; returns its query string.
async fn read_redirect(mut sock: tokio::net::TcpStream) -> Option<(tokio::net::TcpStream, String)> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16384 {
        let n = tokio::time::timeout(std::time::Duration::from_secs(10), sock.read(&mut chunk)).await.ok()?.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let target = head.lines().next()?.split_whitespace().nth(1)?.to_string();
    let query = target.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
    Some((sock, query))
}

async fn reply_page(mut sock: tokio::net::TcpStream, ok: bool, text: &str) {
    use tokio::io::AsyncWriteExt;
    let title = if ok { "You're signed in" } else { "Sign-in didn't finish" };
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Halcyon Mail</title><body style=\"font:16px 'Segoe UI',sans-serif;\
         display:grid;place-items:center;height:90vh;color:#1d1d1f\"><div style=\"text-align:center\"><h2>{title}</h2><p>{}</p></div>",
        text.replace('<', "&lt;")
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.shutdown().await;
}

/// Adds an Outlook.com / Hotmail / Live account: opens the Microsoft sign-in page in the
/// browser and waits (up to 5 minutes) for it to come back to http://localhost:<port>.
#[tauri::command]
async fn microsoft_sign_in(app: AppHandle, state: State<'_, AppState>, email: String, display_name: String, client_id: String, again: Option<bool>) -> CmdResult<SavedAccount> {
    use mail_core::oauth;
    let email = email.trim().to_string();
    let client_id = client_id.trim().to_string();
    if client_id.is_empty() {
        return Err("Enter the Microsoft app (client) ID".into());
    }
    // "Sign In Again" renews an account that is already here.
    if again != Some(true) && state.clients.read().await.iter().any(|c| c.account().email.eq_ignore_ascii_case(&email)) {
        return Err(format!("{email} is already added"));
    }
    let v4 = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(err)?;
    let port = v4.local_addr().map_err(err)?.port();
    let v6 = tokio::net::TcpListener::bind(("::1", port)).await.ok();
    let redirect = format!("http://localhost:{port}");
    let verifier = oauth::random_token(48);
    let csrf = oauth::random_token(16);
    let url = oauth::authorize_url(&client_id, &redirect, &oauth::challenge(&verifier), &csrf, &email);
    app.opener().open_url(url, None::<&str>).map_err(err)?;

    let wait = async {
        loop {
            let accepted = match &v6 {
                Some(v6) => tokio::select! { a = v4.accept() => a, a = v6.accept() => a },
                None => v4.accept().await,
            };
            let Ok((sock, _)) = accepted else { continue };
            let Some((sock, query)) = read_redirect(sock).await else { continue };
            if let Some(code) = oauth::query_param(&query, "code") {
                if oauth::query_param(&query, "state").as_deref() != Some(csrf.as_str()) {
                    reply_page(sock, false, "This sign-in link is out of date. Please try again from Halcyon Mail.").await;
                    continue;
                }
                return Ok((sock, code));
            }
            if let Some(e) = oauth::query_param(&query, "error") {
                let desc = oauth::query_param(&query, "error_description").unwrap_or_default();
                let msg = if e == "access_denied" { "Sign-in was cancelled.".to_string() } else { format!("Microsoft said: {e}. {desc}") };
                reply_page(sock, false, &msg).await;
                return Err(msg);
            }
            reply_page(sock, false, "Waiting for Microsoft sign-in…").await;
        }
    };
    let (sock, code) = tokio::select! {
        r = wait => r?,
        _ = tokio::time::sleep(std::time::Duration::from_secs(300)) => return Err("Microsoft sign-in timed out. Please try again.".into()),
        _ = MS_CANCEL.notified() => return Err("Sign-in was cancelled.".into()),
    };
    let tokens = match oauth::exchange_code(&client_id, &code, &verifier, &redirect).await {
        Ok(t) => t,
        Err(e) => {
            reply_page(sock, false, &e.to_string()).await;
            return Err(err(e));
        }
    };
    reply_page(sock, true, "You can close this tab and go back to Halcyon Mail.").await;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    let refresh = tokens.refresh.clone().ok_or("Microsoft sent no refresh token")?;
    oauth::forget(&email);
    oauth::remember(&email, &tokens);
    let display_name = if display_name.trim().is_empty() { email.split('@').next().unwrap_or_default().to_string() } else { display_name.trim().to_string() };
    let mut account = Account::with_preset(&email, &display_name, &refresh, "outlook");
    account.oauth_client = Some(client_id);
    add_account(&app, &state, account).await.inspect_err(|_| oauth::forget(&email))
}

#[tauri::command]
fn cancel_microsoft_sign_in() {
    MS_CANCEL.notify_waiters();
}

/// Removes an account (the primary one when none is given). Its password and saved mail go too.
#[tauri::command]
async fn sign_out(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<()> {
    let c = client_for(&state, account.as_deref()).await?;
    let email = c.account().email.clone();
    stop_watcher(&app, Some(&email));
    state.clients.write().await.retain(|x| !x.account().email.eq_ignore_ascii_case(&email));
    offline::clear(&app, &email);
    c.logout().await;
    secrets::delete_password(&email).map_err(err)?;
    let mut list = load_accounts(&app);
    list.retain(|a| !a.email.eq_ignore_ascii_case(&email));
    save_accounts(&app, &list)?;
    let _ = std::fs::remove_file(config_file(&app, "account.json")?);
    let _ = app.emit("accounts-changed", ());
    Ok(())
}

#[tauri::command]
async fn list_folders(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<Vec<Folder>> {
    let c = client_for(&state, account.as_deref()).await?;
    let email = c.account().email.clone();
    match c.folders().await {
        Ok(f) => {
            offline::save_folders(&app, &email, &f).await;
            Ok(f)
        }
        Err(e) => match offline::load_folders(&app, &email).await {
            Some(f) => {
                offline::set_online(&app, false);
                Ok(f)
            }
            None => Err(err(e)),
        },
    }
}

#[tauri::command]
async fn list_messages(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, page: u32) -> CmdResult<MessagePage> {
    let c = client_for(&state, account.as_deref()).await?;
    let email = c.account().email.clone();
    match c.list_messages(&folder, page, PAGE_SIZE).await {
        Ok(p) => {
            offline::save_list(&app, &email, &p).await;
            Ok(p)
        }
        Err(e) => match (page, offline::load_list(&app, &email, &folder).await) {
            (0, Some(p)) => {
                offline::set_online(&app, false);
                Ok(p)
            }
            _ => Err(err(e)),
        },
    }
}

#[tauri::command]
async fn get_message(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, message_id: Option<String>) -> CmdResult<MessageDetail> {
    let c = client_for(&state, account.as_deref()).await?;
    let email = c.account().email.clone();
    // A copy saved on this PC opens without waiting for the server. The Message-ID must match,
    // in case the server ever renumbered the mailbox.
    if let Some(id) = message_id.as_deref().map(norm_id).filter(|i| !i.is_empty()) {
        if c.cached_detail(&folder, uid).is_none() {
            if let Some(d) = offline::load_body(&app, &email, &folder, uid).await {
                if norm_id(&d.message_id) == id {
                    return Ok(d);
                }
            }
        }
    }
    match c.get_message(&folder, uid).await {
        Ok(d) => {
            offline::set_online(&app, true);
            // Saving to disk must not hold up showing the message.
            let (handle, copy) = (app.clone(), d.clone());
            tauri::async_runtime::spawn(async move { offline::save_bodies(&handle, &email, vec![copy]).await });
            Ok(d)
        }
        Err(e) => match offline::load_body(&app, &email, &folder, uid).await {
            Some(d) => {
                offline::set_online(&app, false);
                Ok(d)
            }
            None => Err(err(e)),
        },
    }
}

#[tauri::command]
async fn set_seen(state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, seen: bool) -> CmdResult<()> {
    client_for(&state, account.as_deref()).await?.set_seen(&folder, uid, seen).await.map_err(err)
}

#[tauri::command]
async fn delete_message(state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32) -> CmdResult<()> {
    client_for(&state, account.as_deref()).await?.delete(&folder, uid).await.map_err(err)
}

#[tauri::command]
async fn set_flags(state: State<'_, AppState>, account: Option<String>, folder: String, uids: Vec<u32>, flag: String, on: bool) -> CmdResult<()> {
    let flag = match flag.as_str() {
        "seen" => "\\Seen",
        "flagged" => "\\Flagged",
        _ => return Err("unknown flag".into()),
    };
    client_for(&state, account.as_deref()).await?.set_flag(&folder, &uids, flag, on).await.map_err(err)
}

#[tauri::command]
async fn search_messages(state: State<'_, AppState>, account: Option<String>, folder: String, query: String) -> CmdResult<Vec<mail_core::MessageSummary>> {
    client_for(&state, account.as_deref()).await?.search(&folder, &query, 200).await.map_err(err)
}

#[tauri::command]
async fn related_messages(state: State<'_, AppState>, account: Option<String>, folder: String, message_ids: Vec<String>) -> CmdResult<Vec<mail_core::MessageSummary>> {
    client_for(&state, account.as_deref()).await?.related(&folder, &message_ids).await.map_err(err)
}

#[derive(Serialize)]
struct AttachmentPayload {
    filename: String,
    content_type: String,
    /// base64
    data: String,
}

const MAX_INLINE_ATTACHMENT: usize = 30 * 1024 * 1024;

/// Attachment bytes for previews and for forwarding / editing drafts.
#[tauri::command]
async fn attachment_data(state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, index: usize) -> CmdResult<AttachmentPayload> {
    use base64::Engine;
    let a = client_for(&state, account.as_deref()).await?.attachment(&folder, uid, index).await.map_err(err)?;
    if a.data.len() > MAX_INLINE_ATTACHMENT {
        return Err(format!("{} is too large to open here; use Save instead", a.filename));
    }
    Ok(AttachmentPayload {
        filename: a.filename,
        content_type: a.content_type,
        data: base64::engine::general_purpose::STANDARD.encode(&a.data),
    })
}

/// A path in `dir` for `name` that doesn't overwrite anything ("file (2).pdf").
fn unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// Saves attachments to the Downloads folder. `index` None saves all of them.
#[tauri::command]
async fn save_attachments(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, index: Option<usize>) -> CmdResult<Vec<String>> {
    let c = client_for(&state, account.as_deref()).await?;
    let list = match index {
        Some(i) => vec![c.attachment(&folder, uid, i).await.map_err(err)?],
        None => c.attachments(&folder, uid).await.map_err(err)?,
    };
    let dir = app.path().download_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    let mut saved = Vec::new();
    for a in list {
        let path = unique_path(&dir, &a.filename);
        std::fs::write(&path, &a.data).map_err(err)?;
        saved.push(path.display().to_string());
    }
    Ok(saved)
}

/// A file name for a message: its subject, made safe for Windows.
fn message_file_name(subject: &str, ext: &str) -> String {
    let base = mail_core::imap::safe_filename(subject.trim());
    let base: String = base.chars().take(80).collect();
    let base = base.trim_matches(|c: char| c == '.' || c.is_whitespace());
    format!("{}.{ext}", if base.is_empty() { "Message" } else { base })
}

/// Saves the original message (all headers and parts) as an .eml file in Downloads.
#[tauri::command]
async fn save_eml(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, subject: String) -> CmdResult<String> {
    let raw = client_for(&state, account.as_deref()).await?.raw(&folder, uid).await.map_err(err)?;
    let dir = app.path().download_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    let path = unique_path(&dir, &message_file_name(&subject, "eml"));
    std::fs::write(&path, raw).map_err(err)?;
    Ok(path.display().to_string())
}

/// Saves the window's print layout (the message the page has prepared) as a PDF in Downloads,
/// using WebView2's own PDF printer: no print dialog.
#[cfg(windows)]
#[tauri::command]
async fn save_pdf(app: AppHandle, window: tauri::WebviewWindow, subject: String) -> CmdResult<String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_7, ICoreWebView2Environment6};
    use webview2_com::PrintToPdfCompletedHandler;
    use windows_core::{HSTRING, Interface};

    let dir = app.path().download_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    let path = unique_path(&dir, &message_file_name(&subject, "pdf"));
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let tx = Arc::new(StdMutex::new(Some(tx)));
    let done = move |tx: &Arc<StdMutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>>, r: Result<(), String>| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    };
    let target = HSTRING::from(path.as_os_str());
    let tx2 = tx.clone();
    window
        .with_webview(move |wv| {
            let started = (|| -> windows_core::Result<()> {
                unsafe {
                    let core: ICoreWebView2_7 = wv.controller().CoreWebView2()?.cast()?;
                    let env: ICoreWebView2Environment6 = wv.environment().cast()?;
                    let settings = env.CreatePrintSettings()?;
                    settings.SetShouldPrintBackgrounds(true)?;
                    settings.SetShouldPrintHeaderAndFooter(false)?;
                    let tx3 = tx2.clone();
                    let handler = PrintToPdfCompletedHandler::create(Box::new(move |hr: windows_core::Result<()>, ok: bool| {
                        let r = match hr {
                            Ok(()) if ok => Ok(()),
                            Ok(()) => Err("The PDF could not be written".to_string()),
                            Err(e) => Err(format!("The PDF could not be written ({e})")),
                        };
                        done(&tx3, r);
                        Ok(())
                    }));
                    core.PrintToPdf(&target, &settings, &handler)
                }
            })();
            if let Err(e) = started {
                done(&tx2, Err(format!("Saving as PDF isn't available ({e}). Use Print and choose Microsoft Print to PDF.")));
            }
        })
        .map_err(err)?;
    tokio::time::timeout(std::time::Duration::from_secs(60), rx).await.map_err(|_| "Saving the PDF timed out".to_string())?.map_err(err)??;
    Ok(path.display().to_string())
}

#[cfg(not(windows))]
#[tauri::command]
async fn save_pdf(_subject: String) -> CmdResult<String> {
    Err("Saving as PDF needs Windows. Use Print instead.".into())
}

/// Shows a saved attachment in File Explorer (only files in Downloads).
#[tauri::command]
fn reveal_saved(app: AppHandle, path: String) -> CmdResult<()> {
    let dir = app.path().download_dir().map_err(err)?;
    let p = std::path::PathBuf::from(&path);
    if p.parent() != Some(dir.as_path()) {
        return Err("Not a saved attachment".into());
    }
    app.opener().reveal_item_in_dir(p).map_err(err)
}

/// File types that can run code; these are never opened directly from a mail.
const RISKY_EXT: &[&str] = &[
    "exe", "com", "bat", "cmd", "msi", "msix", "appx", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta",
    "scr", "pif", "cpl", "jar", "lnk", "reg", "dll", "sys", "iso", "img", "vhd", "vhdx", "url", "scf", "inf", "chm",
    "html", "htm", "svg", "xml", "docm", "xlsm", "pptm", "one",
];

/// Opens an attachment with its default app (from a private temp folder).
#[tauri::command]
async fn open_attachment(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, uid: u32, index: usize) -> CmdResult<()> {
    let a = client_for(&state, account.as_deref()).await?.attachment(&folder, uid, index).await.map_err(err)?;
    let ext = a.filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if !a.filename.contains('.') || RISKY_EXT.contains(&ext.as_str()) {
        return Err(format!("For your safety, {} can't be opened from here. Save it and scan it first.", a.filename));
    }
    let dir = app.path().app_cache_dir().map_err(err)?.join("attachments").join(format!("{uid}-{index}"));
    std::fs::create_dir_all(&dir).map_err(err)?;
    let path = dir.join(&a.filename);
    std::fs::write(&path, &a.data).map_err(err)?;
    app.opener().open_path(path.display().to_string(), None::<&str>).map_err(err)
}

#[tauri::command]
async fn recent_headers(state: State<'_, AppState>, account: Option<String>, folder: String, count: u32) -> CmdResult<Vec<mail_core::MessageSummary>> {
    client_for(&state, account.as_deref()).await?.recent(&folder, count.min(1000) as usize).await.map_err(err)
}

#[tauri::command]
async fn delete_messages(state: State<'_, AppState>, account: Option<String>, folder: String, uids: Vec<u32>) -> CmdResult<()> {
    client_for(&state, account.as_deref()).await?.delete_many(&folder, &uids).await.map_err(err)
}

#[tauri::command]
async fn move_messages(state: State<'_, AppState>, account: Option<String>, folder: String, uids: Vec<u32>, dest: String) -> CmdResult<()> {
    client_for(&state, account.as_deref()).await?.move_many(&folder, &uids, &dest).await.map_err(err)
}

#[tauri::command]
async fn empty_trash(state: State<'_, AppState>, account: Option<String>) -> CmdResult<u32> {
    client_for(&state, account.as_deref()).await?.empty_trash().await.map_err(err)
}

#[tauri::command]
async fn create_folder(state: State<'_, AppState>, account: Option<String>, name: String) -> CmdResult<Vec<Folder>> {
    let c = client_for(&state, account.as_deref()).await?;
    c.create_folder(&name).await.map_err(err)?;
    c.folders().await.map_err(err)
}

#[tauri::command]
async fn rename_folder(state: State<'_, AppState>, account: Option<String>, from: String, to: String) -> CmdResult<Vec<Folder>> {
    let c = client_for(&state, account.as_deref()).await?;
    c.rename_folder(&from, &to).await.map_err(err)?;
    c.folders().await.map_err(err)
}

#[tauri::command]
async fn delete_folder(state: State<'_, AppState>, account: Option<String>, name: String) -> CmdResult<u32> {
    client_for(&state, account.as_deref()).await?.delete_folder(&name).await.map_err(err)
}

#[derive(Serialize, Clone, Default)]
struct SendResult {
    id: String,
    /// Set when sending failed; the message was not sent.
    error: Option<String>,
    /// Mailbox the copy was saved to, if saving worked.
    sent_folder: Option<String>,
    /// Why the copy could not be saved (the message itself was sent).
    save_error: Option<String>,
    /// Not sent because we're offline: it waits in the Outbox and goes out once we're back.
    outbox: bool,
}

/// A message that just went out, for the "message-sent" event.
#[derive(Serialize, Clone)]
struct SentMessage {
    account: String,
    message: MessageDetail,
}

/// The Message-ID header of a raw message, without the angle brackets.
fn raw_message_id(raw: &[u8]) -> Option<String> {
    let head = &raw[..raw.len().min(16 * 1024)];
    let text = String::from_utf8_lossy(head);
    for line in text.split("\r\n") {
        if line.is_empty() { break; }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("message-id") {
                let v = v.trim().trim_matches(|c| c == '<' || c == '>');
                if !v.is_empty() { return Some(v.to_string()); }
            }
        }
    }
    None
}

async fn deliver(app: &AppHandle, c: Arc<ImapClient>, id: String, message: OutgoingMessage) -> SendResult {
    let raw = match smtp::send(c.account(), &message).await {
        Ok(raw) => {
            offline::set_online(app, true);
            raw
        }
        Err(e) => return SendResult { id, error: Some(err(e)), ..Default::default() },
    };
    // Show it in the open conversation right away; filing it in Sent takes a few more round trips.
    if let Ok(message) = mail_core::imap::parse_message("", 0, &raw) {
        let _ = app.emit("message-sent", SentMessage { account: c.account().email.clone(), message });
    }
    if let Some(days) = message.follow_up_days {
        if let Some(mid) = raw_message_id(&raw) {
            automation::add_follow_up(app, &c.account().email, &mid, &message, days);
        }
    }
    let (sent_folder, save_error) = match c.save_to_sent(&raw).await {
        Ok(f) => (Some(f), None),
        Err(e) => (None, Some(err(e))),
    };
    if let Some(draft) = &message.draft_id {
        let _ = c.delete_draft(draft).await;
    }
    SendResult { id, error: None, sent_folder, save_error, outbox: false }
}

/// Sends after `delay_secs` (0 = now). Until then `cancel_send` can take it back.
/// The result arrives as a "send-finished" event, even if the window was closed meanwhile.
#[tauri::command]
async fn queue_send(
    app: AppHandle,
    state: State<'_, AppState>, account: Option<String>,
    message: OutgoingMessage,
    delay_secs: u64,
) -> CmdResult<String> {
    let c = client_for(&state, account.as_deref()).await?;
    // Validate now so mistakes show up before the undo timer, not after.
    smtp::build(c.account(), &message).map_err(err)?;
    let id = format!("send-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let task_id = id.clone();
    let handle = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
        // Past the undo window: claim the send. If it's gone, it was cancelled.
        if handle.state::<AppState>().pending_sends.lock().unwrap().remove(&task_id).is_none() {
            return;
        }
        let email = c.account().email.clone();
        let mut result = deliver(&handle, c, task_id, message.clone()).await;
        // No connection: keep it in the Outbox and send it once we're back online.
        if result.error.as_deref().is_some_and(automation::is_network_error) {
            if automation::put_in_outbox(&handle, &email, message).is_ok() {
                result.error = None;
                result.outbox = true;
                offline::set_online(&handle, false);
            }
        }
        // A failure must never go unnoticed, even with the window closed.
        if let Some(e) = &result.error {
            if !window_is_active(&handle) {
                notify(&handle, "Message not sent", &e, None);
            }
        }
        let _ = handle.emit("send-finished", result);
    });
    state.pending_sends.lock().unwrap().insert(id.clone(), task);
    Ok(id)
}

/// Returns true if the message was stopped before it went out.
#[tauri::command]
fn cancel_send(state: State<'_, AppState>, id: String) -> bool {
    match state.pending_sends.lock().unwrap().remove(&id) {
        Some(task) => {
            task.abort();
            true
        }
        None => false,
    }
}

#[tauri::command]
async fn save_draft(state: State<'_, AppState>, account: Option<String>, message: OutgoingMessage) -> CmdResult<()> {
    let c = client_for(&state, account.as_deref()).await?;
    let id = message.draft_id.clone().ok_or("Missing draft id")?;
    let email = smtp::build_draft(c.account(), &message).map_err(err)?;
    c.save_draft(&email.formatted(), &id).await.map_err(err)
}

#[tauri::command]
async fn delete_draft(state: State<'_, AppState>, account: Option<String>, draft_id: String) -> CmdResult<()> {
    client_for(&state, account.as_deref()).await?.delete_draft(&draft_id).await.map_err(err)
}

#[tauri::command]
fn get_prefs(state: State<'_, AppState>) -> Prefs {
    state.prefs.lock().unwrap().clone()
}

#[tauri::command]
fn get_push_status(state: State<'_, AppState>) -> String {
    state.push_status.lock().unwrap().clone()
}

#[tauri::command]
fn set_prefs(app: AppHandle, state: State<'_, AppState>, prefs: Prefs) -> CmdResult<Prefs> {
    let autostart = app.autolaunch();
    if prefs.start_with_windows != autostart.is_enabled().unwrap_or(false) {
        if prefs.start_with_windows { autostart.enable() } else { autostart.disable() }.map_err(err)?;
    }
    if let Some(tray) = state.tray.lock().unwrap().as_ref() {
        tray.set_visible(prefs.show_tray_icon).map_err(err)?;
    }
    std::fs::write(config_file(&app, "prefs.json")?, serde_json::to_vec_pretty(&prefs).map_err(err)?).map_err(err)?;
    let limit_changed = state.prefs.lock().unwrap().offline_cache_mb != prefs.offline_cache_mb;
    let check_changed = state.prefs.lock().unwrap().mail_check != prefs.mail_check;
    *state.prefs.lock().unwrap() = prefs.clone();
    if check_changed {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let clients = app.state::<AppState>().clients.read().await.clone();
            for c in clients {
                start_watcher(&app, c.account().clone());
            }
        });
    }
    if limit_changed {
        offline::enforce_limit_soon(&app);
    }
    Ok(prefs)
}

/// Opens a link from an email in the default browser (or mail handler).
/// Only web and mail links are allowed; anything else (file:, javascript:, ...) is refused.
#[tauri::command]
fn open_link(app: AppHandle, url: String) -> CmdResult<()> {
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:") || lower.starts_with("tel:")) {
        return Err("Only web and email links can be opened".into());
    }
    app.opener().open_url(url.trim(), None::<&str>).map_err(err)
}

#[tauri::command]
fn test_notification(app: AppHandle) -> CmdResult<()> {
    show_toast(&app, "Halcyon Mail", "Notifications are working. New mail will appear like this.", None)
}

/// Which message a notification opens when clicked.
#[derive(Serialize, Clone, Debug)]
struct OpenTarget {
    account: String,
    folder: String,
    uid: u32,
}

/// The one-time code in a new message: the subject first, then the body (fetched without
/// marking it read, and kept in the cache so opening it is instant).
async fn find_code(app: &AppHandle, account: &str, m: &mail_core::MessageSummary) -> Option<String> {
    use mail_core::otp::{find_otp, html_to_text};
    if let Some(c) = find_otp(&m.subject, "") {
        return Some(c);
    }
    let lower = m.subject.to_lowercase();
    if !["code", "verif", "sign", "log", "otp", "passcode", "pin", "confirm", "security", "auth"].iter().any(|k| lower.contains(k)) {
        return None;
    }
    let client = client_for(&app.state::<AppState>(), Some(account)).await.ok()?;
    let detail = tokio::time::timeout(std::time::Duration::from_secs(6), client.get_message("INBOX", m.uid)).await.ok()?.ok()?;
    let text = if detail.text.trim().is_empty() { detail.html.as_deref().map(html_to_text).unwrap_or_default() } else { detail.text.clone() };
    find_otp(&m.subject, &text)
}

fn notify(app: &AppHandle, title: &str, body: &str, target: Option<OpenTarget>) {
    if let Err(e) = show_toast(app, title, body, target) {
        eprintln!("notification failed: {e}");
    }
}

/// Windows toast with the mail sound; clicking it brings the window up and opens the message.
fn show_toast(app: &AppHandle, title: &str, body: &str, target: Option<OpenTarget>) -> CmdResult<()> {
    show_toast_with(app, title, body, target, None)
}

/// With `code`, the toast has a "Copy code" button that puts the code on the clipboard.
#[cfg(windows)]
fn show_toast_with(app: &AppHandle, title: &str, body: &str, target: Option<OpenTarget>, code: Option<String>) -> CmdResult<()> {
    use tauri_winrt_notification::{Sound, Toast};
    let sound = app.state::<AppState>().prefs.lock().unwrap().notification_sound;
    let handle = app.clone();
    let mut toast = Toast::new(&app.config().identifier)
        .title(title)
        .text1(body)
        .sound(if sound { Some(Sound::Mail) } else { None });
    // Windows 11 (22H2 and later) spots codes in a notification by itself and adds its own
    // "Copy" chip, so our button would make two. Add ours only where Windows doesn't.
    if let Some(c) = code.as_ref().filter(|_| windows_build() < 22621) {
        toast = toast.add_button("Copy code", &format!("copy:{c}"));
    }
    toast
        .on_activated(move |action| {
            if let Some(c) = action.as_deref().and_then(|a| a.strip_prefix("copy:")) {
                desktop::copy_text(c);
                return Ok(());
            }
            if let Some(t) = &target {
                // A freshly built window picks this up once it has loaded.
                *handle.state::<AppState>().pending_open.lock().unwrap() = Some(t.clone());
            }
            show_main_window(&handle);
            if target.is_some() {
                let _ = handle.emit("open-message", ());
            }
            Ok(())
        })
        .show()
        .map_err(|e| format!("{e:?}"))
}

#[cfg(not(windows))]
fn show_toast_with(app: &AppHandle, title: &str, body: &str, _target: Option<OpenTarget>, _code: Option<String>) -> CmdResult<()> {
    app.notification().builder().title(title).body(body).show().map_err(err)
}

/// Windows only shows toasts from apps it knows. The installer registers the app,
/// but the standalone .exe isn't, so register our AppUserModelID for this user
/// (HKCU, no admin needed). Safe to repeat on every start.
#[cfg(windows)]
fn register_for_notifications(app: &AppHandle) {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let id = &app.config().identifier;
    let icon = app.path().app_data_dir().ok().map(|d| d.join("notification-icon.png"));
    if let Some(icon) = &icon {
        let _ = std::fs::create_dir_all(icon.parent().unwrap());
        let _ = std::fs::write(icon, include_bytes!("../icons/128x128.png"));
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok((key, _)) = hkcu.create_subkey(format!(r"Software\Classes\AppUserModelId\{id}")) {
        let _ = key.set_value("DisplayName", &"Halcyon Mail".to_string());
        if let Some(icon) = icon {
            let _ = key.set_value("IconUri", &icon.display().to_string());
        }
        let _ = key.set_value("IconBackgroundColor", &"FF0071E3".to_string());
    }
}

#[cfg(not(windows))]
fn register_for_notifications(_app: &AppHandle) {}

/// The app used to be called Cirrus Mail. On the first start under the new name, copy its
/// saved account, preferences and window storage (UI settings) so nothing has to be set up
/// again. The password stays in Windows Credential Manager under the same name, so sign-in
/// carries over by itself. Old files are copied, never moved or deleted.
const OLD_IDENTIFIER: &str = "net.cielblue.cirrusmail";

fn migrate_from_cirrus(app: &AppHandle) {
    let id = app.config().identifier.clone();
    let sibling = |dir: std::path::PathBuf| -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        if dir.file_name()?.to_str()? != id {
            return None;
        }
        Some((dir.with_file_name(OLD_IDENTIFIER), dir))
    };
    if let Some((old, new)) = app.path().app_config_dir().ok().and_then(sibling) {
        if old.is_dir() && !new.join("account.json").exists() && !new.join("prefs.json").exists() {
            let _ = std::fs::create_dir_all(&new);
            for f in ["account.json", "prefs.json"] {
                if old.join(f).exists() {
                    let _ = std::fs::copy(old.join(f), new.join(f));
                }
            }
        }
    }
    if let Some((old, new)) = app.path().app_local_data_dir().ok().and_then(sibling) {
        let (old_wv, new_wv) = (old.join("EBWebView"), new.join("EBWebView"));
        if old_wv.is_dir() && !new_wv.exists() {
            let _ = copy_dir(&old_wv, &new_wv);
        }
    }
    #[cfg(windows)]
    {
        // The old "start with Windows" entry points at Cirrus Mail.exe, which no longer exists.
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS};
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for path in [
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        ] {
            if let Ok(key) = hkcu.open_subkey_with_flags(path, KEY_ALL_ACCESS) {
                let _ = key.delete_value("Cirrus Mail");
            }
        }
    }
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            // Lock files of a still-running old app can't be copied; skip them.
            let _ = std::fs::copy(entry.path(), &target);
        }
    }
    Ok(())
}


/// Downloads likely-next messages in the background so opening them is instant.
#[tauri::command]
async fn prefetch(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, uids: Vec<u32>) -> CmdResult<usize> {
    let c = client_for(&state, account.as_deref()).await?;
    // Skip what is already saved on this PC.
    let uids = offline::without_saved(&app, &c.account().email, &folder, uids).await;
    let n = c.prefetch(&folder, &uids).await.map_err(err)?;
    // Keep what we fetched on disk too, so it can be read offline.
    let bodies: Vec<MessageDetail> = uids.iter().filter_map(|u| c.cached_detail(&folder, *u)).collect();
    offline::save_bodies(&app, &c.account().email, bodies).await;
    Ok(n)
}

/// Colours the native Windows title bar (real minimize/maximize/close buttons,
/// Snap Layouts included) to match the app's light or dark theme.
/// With `mica`, also puts the Windows 11 Mica backdrop behind the window (the page
/// keeps its own solid panes) and answers whether Mica is on. Windows 10 has no Mica,
/// so there it stays off and the title bar keeps its solid colour.
#[tauri::command]
fn set_titlebar_theme(app: AppHandle, state: State<'_, AppState>, dark: bool, mica: Option<bool>) -> bool {
    let on = mica.unwrap_or(false) && mica_supported();
    state.mica.store(on, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("main") {
        apply_backdrop(&w, dark, on);
    }
    on
}

fn apply_backdrop(w: &tauri::WebviewWindow, dark: bool, mica: bool) {
    use tauri::window::{Effect, EffectsBuilder};
    if mica {
        let _ = w.set_effects(EffectsBuilder::new().effect(if dark { Effect::MicaDark } else { Effect::MicaLight }).build());
    } else {
        let _ = w.set_effects(None);
    }
    style_titlebar(w, dark);
    if mica {
        clear_caption_colors(w);
    }
}

/// Mica needs Windows 11 (build 22000 or later).
#[cfg(windows)]
fn mica_supported() -> bool {
    windows_build() >= 22000
}

/// The Windows build number (22000+ is Windows 11), 0 if unknown.
#[cfg(windows)]
fn windows_build() -> u32 {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|b| b.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

#[cfg(not(windows))]
fn mica_supported() -> bool {
    false
}

/// Lets Mica show through the title bar: the default caption and text colours.
#[cfg(windows)]
fn clear_caption_colors(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute};
    let Ok(hwnd) = window.hwnd() else { return };
    let default: u32 = 0xFFFF_FFFF; // DWMWA_COLOR_DEFAULT
    unsafe {
        DwmSetWindowAttribute(hwnd.0 as _, DWMWA_CAPTION_COLOR as _, &default as *const u32 as _, 4);
        DwmSetWindowAttribute(hwnd.0 as _, DWMWA_TEXT_COLOR as _, &default as *const u32 as _, 4);
    }
}

#[cfg(not(windows))]
fn clear_caption_colors(_window: &tauri::WebviewWindow) {}

#[cfg(windows)]
fn style_titlebar(window: &tauri::WebviewWindow, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };
    let Ok(hwnd) = window.hwnd() else { return };
    let h = hwnd.0 as _;
    // COLORREF is 0x00BBGGRR. Caption matches the app background; text and border are subtle.
    let (caption, text, border): (u32, u32, u32) =
        if dark { (0x001E1E1E, 0x00F7F5F5, 0x003C3A3A) } else { (0x00FFFFFF, 0x001F1D1D, 0x00EAE5E5) };
    let dark_mode: i32 = dark as i32;
    unsafe {
        DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark_mode as *const i32 as _, 4);
        DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR as _, &caption as *const u32 as _, 4);
        DwmSetWindowAttribute(h, DWMWA_TEXT_COLOR as _, &text as *const u32 as _, 4);
        DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR as _, &border as *const u32 as _, 4);
    }
}

#[cfg(not(windows))]
fn style_titlebar(_window: &tauri::WebviewWindow, _dark: bool) {}

/// Shows the unread count in the tray tooltip.
#[tauri::command]
fn set_unread_count(state: State<'_, AppState>, count: u32) {
    if let Some(tray) = state.tray.lock().unwrap().as_ref() {
        let tip = if count == 0 { "Halcyon Mail".to_string() } else { format!("Halcyon Mail: {count} unread") };
        let _ = tray.set_tooltip(Some(tip));
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<TrayIcon> {
    let open = MenuItem::with_id(app, "open", "Open Halcyon Mail", true, None::<&str>)?;
    let check = MenuItem::with_id(app, "check", "Check for New Mail", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Halcyon Mail", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &check, &PredefinedMenuItem::separator(app)?, &quit])?;
    TrayIconBuilder::with_id("main-tray")
        .icon(app.default_window_icon().cloned().expect("app icon"))
        .tooltip("Halcyon Mail")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "check" => {
                let _ = app.emit("inbox-changed", ());
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)
}

pub fn run() {
    // A browser that still has the old code fill extension may start us: just exit, no window.
    if browser::started_by_browser() {
        return;
    }
    tauri::Builder::default()
        // Must be first: launching the .exe again just brings the running app forward.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            show_main_window(app);
            if let Some(a) = desktop::action_from_args(args) {
                desktop::queue_action(app, a);
            }
        }))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![HIDDEN_ARG])))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .manage(AppState::default())
        .setup(|app| {
            let handle = app.handle().clone();
            // Before anything reads settings or the window's storage: bring over Cirrus Mail's.
            migrate_from_cirrus(&handle);
            desktop::set_app_id(&handle.config().identifier);
            if let Some(a) = desktop::action_from_args(std::env::args()) {
                *app.state::<AppState>().pending_action.lock().unwrap() = Some(a.to_string());
            }
            // The window is created here (not from the config) so the migration above can copy
            // its saved settings before WebView2 opens its storage.
            let prefs = load_prefs(&handle);
            let hidden = std::env::args().any(|a| a == HIDDEN_ARG);
            ensure_main_window(&handle);
            register_for_notifications(&handle);
            let id = handle.config().identifier.clone();
            std::thread::spawn(move || {
                let _ = desktop::install_jump_list(&id);
            });
            let tray = build_tray(&handle)?;
            tray.set_visible(prefs.show_tray_icon)?;
            let state = app.state::<AppState>();
            *state.tray.lock().unwrap() = Some(tray);
            if prefs.start_with_windows {
                let autostart = handle.autolaunch();
                if !autostart.is_enabled().unwrap_or(false) {
                    let _ = autostart.enable();
                }
            }
            *state.prefs.lock().unwrap() = prefs;
            // Browser code fill was removed: take away its registry entries and files.
            std::thread::spawn(browser::remove_leftovers);
            *state.push_status.lock().unwrap() = "off".into();
            automation::start_scheduler(&handle);
            let h = handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = restore_accounts(&h).await {
                    eprintln!("could not restore accounts: {e}");
                }
            });
            if !hidden {
                show_main_window(&handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let keep = window.app_handle().state::<AppState>().prefs.lock().unwrap().run_in_background;
                if keep {
                    api.prevent_close();
                    hide_to_tray(window);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            restore_session,
            muted_ids,
            set_muted,
            unsubscribe_one_click,
            app_info,
            save_eml,
            save_pdf,
            set_ui_busy,
            take_pending_open,
            offline::contact_cards,
            offline::contact_save,
            offline::contact_delete,
            calendar::calendar_list,
            calendar::calendar_events,
            calendar::calendar_save,
            calendar::calendar_delete,
            calendar::invite_respond,
            desktop::take_pending_action,
            desktop::set_taskbar_badge,
            offline::offline_search,
            automation::dismiss_follow_up,
            microsoft_sign_in,
            cancel_microsoft_sign_in,
            list_accounts,
            offline::cached_folders,
            offline::cached_list,
            offline::clear_offline_cache,
            offline::clear_all_offline_cache,
            offline::cache_usage,
            offline::clear_web_cache,
            offline::is_online,
            offline::contacts,
            offline::refresh_contacts,
            sign_in,
            sign_out,
            list_folders,
            list_messages,
            get_message,
            set_seen,
            delete_message,
            set_flags,
            search_messages,
            related_messages,
            recent_headers,
            attachment_data,
            save_attachments,
            reveal_saved,
            open_attachment,
            automation::run_rules,
            automation::vip_messages,
            automation::get_schedule,
            automation::schedule_send,
            automation::cancel_scheduled,
            automation::send_scheduled_now,
            automation::snooze,
            automation::unsnooze,
            delete_messages,
            move_messages,
            empty_trash,
            create_folder,
            rename_folder,
            delete_folder,
            queue_send,
            cancel_send,
            save_draft,
            delete_draft,
            get_prefs,
            set_prefs,
            get_ui_settings,
            set_ui_settings,
            get_push_status,
            check_mail_now,
            set_unread_count,
            open_link,
            prefetch,
            set_titlebar_theme,
            test_notification,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Halcyon Mail")
        .run(|app, event| {
            // Keep running in the tray when the last window is hidden.
            if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
                if app.state::<AppState>().prefs.lock().unwrap().run_in_background {
                    api.prevent_exit();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_wrap_midnight() {
        assert!(in_quiet_hours("22:00", "07:00", 23 * 60));
        assert!(in_quiet_hours("22:00", "07:00", 6 * 60 + 59));
        assert!(!in_quiet_hours("22:00", "07:00", 7 * 60));
        assert!(in_quiet_hours("12:30", "13:30", 13 * 60));
        assert!(!in_quiet_hours("12:30", "13:30", 14 * 60));
        assert!(!in_quiet_hours("bad", "07:00", 0));
        assert_eq!(norm_id(" <AbC@x> "), "abc@x");
    }
}
