//! Offline cache: the folder list, the newest page of each mailbox and the messages
//! you've read are kept on this PC, so the app starts instantly and works offline.
//! Contacts for autocomplete are kept here too.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use mail_core::carddav::{self, Contact};
use mail_core::vcard::Card;
use mail_core::{Folder, MessageDetail, MessagePage};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{AppState, CmdResult, client_for};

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
    let Some(app_root) = root(app) else { return };
    let limit = limit_bytes(app);
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let mut folders = std::collections::HashSet::new();
        for b in &bodies {
            let path = body_path(&d, &b.folder, b.uid);
            if !path.exists() {
                write(path, b);
            }
            folders.insert(b.folder.clone());
        }
        let _ = folders;
        if WRITES.fetch_add(bodies.len() as u32, Ordering::Relaxed) % 25 < bodies.len() as u32 {
            enforce_limit(&app_root, limit);
        }
    })
    .await;
}

/// Every file under `dir` (recursively) with its size and modified time.
fn walk(dir: &Path, out: &mut Vec<(SystemTime, u64, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_dir() {
            walk(&e.path(), out);
        } else {
            out.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), e.path()));
        }
    }
}

/// Total size of the files under `dir`.
pub fn dir_size(dir: &Path) -> u64 {
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.iter().map(|f| f.1).sum()
}

/// Keeps the whole mail cache (all accounts) under `limit` bytes by removing the oldest
/// saved messages first, down to 90% of the limit. Folder lists and contacts are kept.
fn enforce_limit(root: &Path, limit: u64) {
    if limit == 0 { return; }
    let mut files = Vec::new();
    walk(root, &mut files);
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= limit { return; }
    let target = limit / 10 * 9;
    let sep = std::path::MAIN_SEPARATOR;
    let mut bodies: Vec<_> = files.into_iter().filter(|f| f.2.to_string_lossy().contains(&format!("{sep}bodies{sep}"))).collect();
    bodies.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, len, p) in bodies {
        if total <= target { break; }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn limit_bytes(app: &AppHandle) -> u64 {
    app.state::<AppState>().prefs.lock().unwrap().offline_cache_mb as u64 * 1024 * 1024
}

/// Applies a new size limit in the background (after the setting changes).
pub fn enforce_limit_soon(app: &AppHandle) {
    let (Some(r), limit) = (root(app), limit_bytes(app)) else { return };
    tauri::async_runtime::spawn_blocking(move || enforce_limit(&r, limit));
}

/// The UIDs in `uids` whose bodies are not saved on this PC yet.
pub async fn without_saved(app: &AppHandle, email: &str, folder: &str, uids: Vec<u32>) -> Vec<u32> {
    if !enabled(app) { return uids; }
    let Some(d) = dir_for(app, email).await else { return uids };
    uids.into_iter().filter(|u| !body_path(&d, folder, *u).exists()).collect()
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

/// Removes saved mail and contacts for every account.
#[tauri::command]
pub async fn clear_all_offline_cache(app: AppHandle) -> CmdResult<()> {
    if let Some(r) = root(&app) {
        let _ = tauri::async_runtime::spawn_blocking(move || std::fs::remove_dir_all(r)).await;
    }
    Ok(())
}

#[derive(Serialize)]
pub struct CacheUsage {
    /// Saved mail and contacts, all accounts.
    mail: u64,
    /// Remote images and other web content WebView2 keeps, plus attachments opened from mail.
    web: u64,
    /// The saved-mail limit in bytes (0 = none).
    limit: u64,
}

fn web_cache_dirs(app: &AppHandle) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(d) = app.path().app_local_data_dir() {
        let p = d.join("EBWebView").join("Default");
        for sub in ["Cache", "Code Cache", "GPUCache", "Service Worker"] {
            v.push(p.join(sub));
        }
    }
    if let Ok(d) = app.path().app_cache_dir() {
        v.push(d.join("attachments"));
    }
    v
}

/// How much disk the caches use.
#[tauri::command]
pub async fn cache_usage(app: AppHandle) -> CmdResult<CacheUsage> {
    let mail_root = root(&app);
    let web = web_cache_dirs(&app);
    let limit = limit_bytes(&app);
    let (mail, web) = tauri::async_runtime::spawn_blocking(move || {
        (mail_root.map(|r| dir_size(&r)).unwrap_or(0), web.iter().map(|d| dir_size(d)).sum::<u64>())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(CacheUsage { mail, web, limit })
}

/// Clears WebView2's image/web cache and the copies of attachments opened from mail.
/// Settings, sign-ins and saved mail are kept.
#[tauri::command]
pub async fn clear_web_cache(app: AppHandle, window: tauri::WebviewWindow) -> CmdResult<()> {
    if let Ok(d) = app.path().app_cache_dir() {
        let d = d.join("attachments");
        // A file still open in another app stays; the rest goes.
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let mut files = Vec::new();
            walk(&d, &mut files);
            for (_, _, p) in files {
                let _ = std::fs::remove_file(p);
            }
        })
        .await;
    }
    clear_webview_cache(&window).await
}

#[cfg(windows)]
async fn clear_webview_cache(window: &tauri::WebviewWindow) -> CmdResult<()> {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_BROWSING_DATA_KINDS, COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE, COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE,
        ICoreWebView2_13, ICoreWebView2Profile2,
    };
    use windows_core::Interface;
    type Tx = std::sync::Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>>;
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let tx: Tx = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let done = |tx: &Tx, r: Result<(), String>| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    };
    let tx2 = tx.clone();
    window
        .with_webview(move |wv| {
            let started = (|| -> windows_core::Result<()> {
                unsafe {
                    let core: ICoreWebView2_13 = wv.controller().CoreWebView2()?.cast()?;
                    let profile: ICoreWebView2Profile2 = core.Profile()?.cast()?;
                    let tx3 = tx2.clone();
                    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr: windows_core::Result<()>| {
                        done(&tx3, hr.map_err(|e| format!("The cache could not be cleared ({e})")));
                        Ok(())
                    }));
                    let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE.0);
                    profile.ClearBrowsingData(kinds, &handler)
                }
            })();
            if let Err(e) = started {
                done(&tx2, Err(format!("Clearing the cache isn't available ({e})")));
            }
        })
        .map_err(|e| e.to_string())?;
    tokio::time::timeout(Duration::from_secs(30), rx).await.map_err(|_| "Clearing the cache timed out".to_string())?.map_err(|e| e.to_string())?
}

#[cfg(not(windows))]
async fn clear_webview_cache(_window: &tauri::WebviewWindow) -> CmdResult<()> {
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
    match carddav::fetch_cards(&account).await {
        Ok(cards) => {
            let list = carddav::contacts_from_cards(&cards);
            let n = list.len();
            if let Some(p) = contacts_file(app, &account.email) {
                write(p, &list);
            }
            if let Some(d) = account_dir(app, &account.email) {
                write(d.join("cards.json"), &cards);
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
mod limit_tests {
    use super::*;
    #[test]
    fn oldest_bodies_go_first() {
        let root = std::env::temp_dir().join(format!("halcyon-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let b = root.join("acct").join("bodies").join("f");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(root.join("acct").join("folders.json"), vec![b'x'; 1000]).unwrap();
        for i in 0..10 {
            std::fs::write(b.join(format!("{i}.json")), vec![b'x'; 1000]).unwrap();
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + i * 10);
            std::fs::File::options().write(true).open(b.join(format!("{i}.json"))).unwrap().set_modified(t).unwrap();
        }
        enforce_limit(&root, 6000);
        assert!(root.join("acct").join("folders.json").exists());
        assert!(!b.join("0.json").exists() && !b.join("5.json").exists());
        assert!(b.join("6.json").exists() && b.join("9.json").exists());
        assert!(dir_size(&root) <= 5400);
        enforce_limit(&root, 0);
        assert!(b.join("9.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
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


// ---------- Contacts view (full cards, editable) ----------

#[derive(Serialize)]
pub struct CardsView {
    cards: Vec<Card>,
    error: Option<String>,
    /// No iCloud account is signed in.
    unavailable: bool,
}

fn cards_file(app: &AppHandle, email: &str) -> Option<PathBuf> {
    account_dir(app, email).map(|d| d.join("cards.json"))
}

/// Every contact of every iCloud account: the saved copy at once, or fresh from iCloud with `refresh`.
#[tauri::command]
pub async fn contact_cards(app: AppHandle, state: State<'_, AppState>, refresh: bool) -> CmdResult<CardsView> {
    let accounts: Vec<String> = state.clients.read().await.iter().filter(|c| c.account().provider == "icloud").map(|c| c.account().email.clone()).collect();
    let mut error = None;
    let mut cards = Vec::new();
    for email in &accounts {
        let saved = cards_file(&app, email).and_then(read::<Vec<Card>>);
        if refresh || saved.is_none() {
            if let Err(e) = download_contacts(&app, email).await {
                error = Some(e);
            }
        }
        cards.extend(cards_file(&app, email).and_then(read::<Vec<Card>>).unwrap_or_default());
    }
    cards.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(CardsView { cards, error, unavailable: accounts.is_empty() })
}

/// Creates or changes a contact in iCloud, then updates the saved copy.
#[tauri::command]
pub async fn contact_save(app: AppHandle, state: State<'_, AppState>, account: String, book: Option<String>, href: Option<String>, card: Card) -> CmdResult<Card> {
    let c = client_for(&state, Some(&account)).await?;
    let a = c.account().clone();
    let has_something = !(card.first.trim().is_empty() && card.last.trim().is_empty() && card.company.trim().is_empty() && card.emails.iter().all(|e| e.value.trim().is_empty()) && card.phones.iter().all(|p| p.value.trim().is_empty()));
    if !has_something {
        return Err("Add a name, company, email or phone number".into());
    }
    let book = match book.filter(|b| !b.is_empty()) {
        Some(b) => b,
        None => carddav::address_books(&a).await.map_err(|e| e.to_string())?.into_iter().next().ok_or("iCloud Contacts has no address book")?,
    };
    let saved_href = carddav::save_card(&a, &book, href.as_deref(), &card).await.map_err(|e| e.to_string())?;
    let mut out = card.clone();
    out.name = mail_core::vcard::display_name(&card);
    out.href = saved_href.clone();
    out.book = book;
    out.account = a.email.clone();
    out.etag = String::new(); // unknown until the next download; changes then skip the version check
    if let Some(f) = cards_file(&app, &a.email) {
        let mut list: Vec<Card> = read(f.clone()).unwrap_or_default();
        list.retain(|x| x.href != saved_href);
        list.push(out.clone());
        list.sort_by(|x, y| x.name.to_lowercase().cmp(&y.name.to_lowercase()));
        if let Some(p) = contacts_file(&app, &a.email) {
            write(p, &carddav::contacts_from_cards(&list));
        }
        write(f, &list);
    }
    let _ = app.emit("contacts-changed", ());
    Ok(out)
}

#[tauri::command]
pub async fn contact_delete(app: AppHandle, state: State<'_, AppState>, account: String, href: String, etag: String) -> CmdResult<()> {
    let c = client_for(&state, Some(&account)).await?;
    carddav::delete_card(c.account(), &href, &etag).await.map_err(|e| e.to_string())?;
    if let Some(f) = cards_file(&app, &c.account().email) {
        let mut list: Vec<Card> = read(f.clone()).unwrap_or_default();
        list.retain(|x| x.href != href);
        if let Some(p) = contacts_file(&app, &c.account().email) {
            write(p, &carddav::contacts_from_cards(&list));
        }
        write(f, &list);
    }
    let _ = app.emit("contacts-changed", ());
    Ok(())
}
