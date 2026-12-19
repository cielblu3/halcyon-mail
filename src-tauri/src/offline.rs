//! Offline cache: the folder list, the newest page of each mailbox and the messages
//! you've read are kept on this PC, so the app starts instantly and works offline.
//! Contacts for autocomplete are kept here too.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use mail_core::carddav::{self, Contact};
use mail_core::{Folder, MessageDetail, MessagePage};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{AppState, CmdResult, client_for};

/// Bodies kept per mailbox; older ones are pruned.
const BODIES_PER_FOLDER: usize = 400;
/// Contacts are refreshed in the background when older than this.
const CONTACTS_MAX_AGE: Duration = Duration::from_secs(6 * 3600);

static ONLINE: AtomicBool = AtomicBool::new(true);
static WRITES: AtomicU32 = AtomicU32::new(0);
static CONTACTS_BUSY: AtomicBool = AtomicBool::new(false);

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn root(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_local_data_dir().ok().map(|d| d.join("mail-cache"))
}

/// This account's cache folder.
pub fn account_dir(app: &AppHandle, email: &str) -> Option<PathBuf> {
    root(app).map(|r| r.join(hex(&email.to_lowercase())))
}

fn enabled(app: &AppHandle) -> bool {
    app.state::<AppState>().prefs.lock().unwrap().offline_cache
}

pub(crate) fn read<T: DeserializeOwned>(path: PathBuf) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn write<T: Serialize>(path: PathBuf, value: &T) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(value) {
        // Write then rename, so a crash never leaves half a file.
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

async fn dir_for(app: &AppHandle, email: &str) -> Option<PathBuf> {
    account_dir(app, email)
}

/// Tells the window whether we're online, when it changes.
pub fn set_online(app: &AppHandle, online: bool) {
    if ONLINE.swap(online, Ordering::SeqCst) != online {
        let _ = app.emit("net-status", online);
    }
}

pub async fn save_folders(app: &AppHandle, email: &str, folders: &[Folder]) {
    set_online(app, true);
    if !enabled(app) { return; }
    if let Some(d) = dir_for(app, email).await {
        write(d.join("folders.json"), &folders);
    }
}

pub async fn load_folders(app: &AppHandle, email: &str) -> Option<Vec<Folder>> {
    if !enabled(app) { return None; }
    read(dir_for(app, email).await?.join("folders.json"))
}

pub async fn save_list(app: &AppHandle, email: &str, page: &MessagePage) {
    set_online(app, true);
    if !enabled(app) || page.page != 0 { return; }
    if let Some(d) = dir_for(app, email).await {
        write(d.join("lists").join(format!("{}.json", hex(&page.folder))), page);
    }
}

pub async fn load_list(app: &AppHandle, email: &str, folder: &str) -> Option<MessagePage> {
    if !enabled(app) { return None; }
    read(dir_for(app, email).await?.join("lists").join(format!("{}.json", hex(folder))))
}

fn body_path(d: &std::path::Path, folder: &str, uid: u32) -> PathBuf {
    d.join("bodies").join(hex(folder)).join(format!("{uid}.json"))
}

pub async fn save_bodies(app: &AppHandle, email: &str, bodies: Vec<MessageDetail>) {
    if bodies.is_empty() || !enabled(app) { return; }
    let Some(d) = dir_for(app, email).await else { return };
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let mut folders = std::collections::HashSet::new();
        for b in &bodies {
            let path = body_path(&d, &b.folder, b.uid);
            if !path.exists() {
                write(path, b);
            }
            folders.insert(b.folder.clone());
        }
        if WRITES.fetch_add(bodies.len() as u32, Ordering::Relaxed) % 50 < bodies.len() as u32 {
            for f in folders {
                prune(&d.join("bodies").join(hex(&f)));
            }
        }
    })
    .await;
}

fn prune(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= BODIES_PER_FOLDER { return; }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(BODIES_PER_FOLDER) {
        let _ = std::fs::remove_file(p);
    }
}

pub async fn load_body(app: &AppHandle, email: &str, folder: &str, uid: u32) -> Option<MessageDetail> {
    if !enabled(app) { return None; }
    read(body_path(&dir_for(app, email).await?, folder, uid))
}

/// Removes this account's saved mail and contacts (on sign-out, or from Settings).
pub fn clear(app: &AppHandle, email: &str) {
    if let Some(d) = account_dir(app, email) {
        let _ = std::fs::remove_dir_all(d);
    }
}

// ---------- commands ----------

#[tauri::command]
pub async fn cached_folders(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<Option<Vec<Folder>>> {
    let c = client_for(&state, account.as_deref()).await?;
    Ok(load_folders(&app, &c.account().email).await)
}

#[tauri::command]
pub async fn cached_list(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String) -> CmdResult<Option<MessagePage>> {
    let c = client_for(&state, account.as_deref()).await?;
    Ok(load_list(&app, &c.account().email, &folder).await)
}

#[tauri::command]
pub async fn clear_offline_cache(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<()> {
    let c = client_for(&state, account.as_deref()).await?;
    clear(&app, &c.account().email);
    Ok(())
}

#[tauri::command]
pub fn is_online() -> bool {
    ONLINE.load(Ordering::SeqCst)
}

// ---------- contacts ----------

#[derive(Serialize)]
pub struct ContactsView {
    contacts: Vec<Contact>,
    /// Seconds since the last successful download, if any.
    age: Option<u64>,
    error: Option<String>,
}

fn contacts_file(app: &AppHandle, email: &str) -> Option<PathBuf> {
    account_dir(app, email).map(|d| d.join("contacts.json"))
}

fn last_error() -> &'static std::sync::Mutex<Option<String>> {
    static E: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();
    E.get_or_init(|| std::sync::Mutex::new(None))
}

async fn download_contacts(app: &AppHandle, email: &str) -> CmdResult<usize> {
    let state = app.state::<AppState>();
    let c = client_for(&state, Some(email)).await?;
    let account = c.account().clone();
    if account.provider != "icloud" {
        return Ok(0); // CardDAV contacts come from iCloud only
    }
    match carddav::fetch_contacts(&account).await {
        Ok(list) => {
            let n = list.len();
            if let Some(p) = contacts_file(app, &account.email) {
                write(p, &list);
            }
            *last_error().lock().unwrap() = None;
            let _ = app.emit("contacts-changed", ());
            Ok(n)
        }
        Err(e) => {
            let msg = e.to_string();
            *last_error().lock().unwrap() = Some(msg.clone());
            Err(msg)
        }
    }
}

/// Saved contacts, refreshed in the background when they're old.
#[tauri::command]
pub async fn contacts(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<ContactsView> {
    let c = client_for(&state, account.as_deref()).await?;
    let path = contacts_file(&app, &c.account().email);
    let contacts: Vec<Contact> = path.clone().and_then(read).unwrap_or_default();
    let age = path
        .and_then(|p| std::fs::metadata(p).ok()?.modified().ok())
        .and_then(|m| SystemTime::now().duration_since(m).ok());
    let stale = age.is_none_or(|a| a > CONTACTS_MAX_AGE);
    if stale && !CONTACTS_BUSY.swap(true, Ordering::SeqCst) {
        let app2 = app.clone();
        let email = c.account().email.clone();
        tauri::async_runtime::spawn(async move {
            let _ = download_contacts(&app2, &email).await;
            CONTACTS_BUSY.store(false, Ordering::SeqCst);
        });
    }
    Ok(ContactsView { contacts, age: age.map(|a| a.as_secs()), error: last_error().lock().unwrap().clone() })
}

#[tauri::command]
pub async fn refresh_contacts(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<usize> {
    let c = client_for(&state, account.as_deref()).await?;
    download_contacts(&app, &c.account().email).await
}

// ---------- instant search in saved mail ----------

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => { in_tag = false; out.push(' '); }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Every word of the query appears in the text (case ignored).
pub fn matches_all(words: &[String], text: &str) -> bool {
    let t = text.to_lowercase();
    words.iter().all(|w| t.contains(w.as_str()))
}

/// Searches the saved copy of a mailbox: sender, recipients, subject and the text of messages
/// already downloaded. Works without a connection and answers at once.
#[tauri::command]
pub async fn offline_search(app: AppHandle, state: State<'_, AppState>, account: Option<String>, folder: String, query: String) -> CmdResult<Vec<mail_core::MessageSummary>> {
    let c = client_for(&state, account.as_deref()).await?;
    let email = c.account().email.clone();
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    if words.is_empty() { return Ok(vec![]); }
    let Some(dir) = dir_for(&app, &email).await else { return Ok(vec![]) };
    let Some(page) = load_list(&app, &email, &folder).await else { return Ok(vec![]) };
    let found = tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::new();
        for m in page.messages {
            let head = format!("{} {} {}", m.from, m.to, m.subject);
            let hit = matches_all(&words, &head) || {
                let body: Option<MessageDetail> = read(body_path(&dir, &folder, m.uid));
                body.is_some_and(|b| {
                    let text = if b.text.trim().is_empty() { b.html.as_deref().map(strip_tags).unwrap_or_default() } else { b.text };
                    matches_all(&words, &format!("{head} {} {text}", b.cc.join(" ")))
                })
            };
            if hit { out.push(m); }
            if out.len() >= 500 { break; }
        }
        out
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words_match_anywhere() {
        let w = vec!["trail".to_string(), "ava".to_string()];
        assert!(matches_all(&w, "Ava Martinez: Weekend TRAIL plan"));
        assert!(!matches_all(&w, "Weekend plan"));
        assert_eq!(strip_tags("<p>Hi <b>there</b></p>").split_whitespace().collect::<Vec<_>>(), ["Hi", "there"]);
    }
}
