"use strict";

const rawInvoke = window.__TAURI__.core.invoke;

// ---------- accounts ----------
// Every mail command takes an optional `account` (the address). The wrapper below fills it in
// from the account being viewed, so the rest of the UI can stay single-account. "All Inboxes"
// uses its own folder key and encodes the account in each message's uid: (account index + 1) * 2^32 + uid.
const ALL = "\u0000all-inboxes";
const SHIFT = 2 ** 32;
const ACCOUNT_CMDS = new Set(["list_folders", "list_messages", "get_message", "set_seen", "delete_message", "set_flags",
  "search_messages", "related_messages", "attachment_data", "save_attachments", "open_attachment", "recent_headers",
  "delete_messages", "move_messages", "empty_trash", "queue_send", "save_draft", "delete_draft", "prefetch", "run_rules",
  "vip_messages", "schedule_send", "snooze", "unsnooze", "cached_folders", "cached_list", "create_folder", "rename_folder", "delete_folder", "offline_search", "clear_offline_cache", "clear_all_offline_cache", "cache_usage", "clear_web_cache",
  "contacts", "refresh_contacts", "sign_out", "save_eml"]);

const acctIndex = (email) => state.accounts.findIndex((a) => a.email.toLowerCase() === (email || "").toLowerCase());
const encodeUid = (email, uid) => (acctIndex(email) + 1) * SHIFT + uid;
const accountOfUid = (u) => (u >= SHIFT ? state.accounts[Math.floor(u / SHIFT) - 1]?.email : state.acct);
const realUid = (u) => u % SHIFT;
/** Tags summaries fetched from one account for the All Inboxes list. */
const tagAll = (email, list) => list.map((m) => ({ ...m, uid: encodeUid(email, m.uid), _acct: email }));

/** The account a message being written goes out from. */
function composeAccount(message) {
  const from = (message?.from_email || "").toLowerCase();
  const own = state.accounts.find((a) => a.email.toLowerCase() === from);
  return own?.email || composeCtx.account || state.acct;
}

async function invoke(cmd, args = {}) {
  if (!ACCOUNT_CMDS.has(cmd)) return rawInvoke(cmd, args);
  args = { ...args };
  if (args.uid < 0) throw "This message is still being saved to Sent. Try again in a moment.";
  if (args.folder === ALL) {
    args.folder = "INBOX";
    if (cmd === "list_messages" || cmd === "search_messages" || cmd === "offline_search") {
      // Ask every account and merge.
      const parts = await Promise.all(state.accounts.map((a) =>
        rawInvoke(cmd, { ...args, account: a.email }).then((r) => [a.email, r]).catch(() => [a.email, null])));
      if (cmd !== "list_messages") return parts.flatMap(([e, r]) => (r ? tagAll(e, r) : []));
      const messages = parts.flatMap(([e, r]) => (r ? tagAll(e, r.messages) : []));
      messages.sort((a, b) => (b.date || "").localeCompare(a.date || ""));
      return { folder: ALL, total: messages.length, page: 0, page_size: messages.length, messages };
    }
    const uids = args.uids ?? (args.items ? args.items.map((i) => i.uid) : null);
    if (uids) {
      // Split a batch by account.
      const by = new Map();
      for (const u of uids) { const a = accountOfUid(u); if (!by.has(a)) by.set(a, []); by.get(a).push(u); }
      const results = await Promise.all([...by].map(([a, list]) => {
        const sub = { ...args, account: a };
        if (args.uids) sub.uids = list.map(realUid);
        if (args.items) sub.items = args.items.filter((i) => list.includes(i.uid)).map((i) => ({ ...i, uid: realUid(i.uid) }));
        return rawInvoke(cmd, sub);
      }));
      return typeof results[0] === "number" ? results.reduce((x, y) => x + y, 0) : results[0];
    }
    if (args.uid != null) {
      const synthetic = args.uid;
      args.account = accountOfUid(synthetic);
      args.uid = realUid(synthetic);
      const r = await rawInvoke(cmd, args);
      if (cmd === "get_message" && r) return { ...r, uid: synthetic, folder: ALL, _acct: args.account };
      return r;
    }
  }
  if (!("account" in args)) {
    args.account = ["queue_send", "save_draft", "schedule_send"].includes(cmd) ? composeAccount(args.message)
      : cmd === "delete_draft" ? (composeCtx.account || state.acct)
      : state.acct;
  }
  return rawInvoke(cmd, args);
}
const $ = (id) => document.getElementById(id);

const state = {
  account: null,
  acct: null,         // address of the account being viewed
  accounts: [],       // [{ email, display_name, provider, provider_name }]
  folders: [],
  folder: "INBOX",
  pages: new Map(),   // folder -> { total, page, messages[] }  (kept so switching folders is instant)
  details: new Map(), // `${folder}:${uid}` -> MessageDetail
  selected: null,     // uid (the focused message; also the cursor for keyboard moves)
  multi: new Set(),   // every selected uid (contains `selected` when one message is selected)
  anchor: null,       // where a Shift+click range starts
  rows: [],           // what the list shows: [{ uid, members[] }] (one row per conversation when grouping)
  rowOf: new Map(),   // any member uid -> its row
  search: { query: "", results: null, busy: false, seq: 0, label: "" },
  view: null,         // "vip" or "scheduled" when a smart mailbox is shown
  schedule: { sends: [], snoozes: [], followups: [] },
  current: null,      // MessageDetail shown in the reader
  loadingMore: false,
};

// ---------- settings (stored on this PC in the app's WebView2 profile) ----------

const DEFAULT_SETTINGS = {
  aliases: "",
  sidebarWidth: 230,
  listWidth: 360,
  blockTrackers: true,
  imageSenders: [],
  sort: "date-desc",
  conversations: true,
  theme: "system",
  confirmDelete: false,
  fromName: "",
  fromEmail: "",
  signature: "",
  signatures: {},
  templates: [],
  unsubscribed: [],
  swipeActions: true,
  quoteReplies: true,
  undoSendDelay: "10",
  markRead: "open",
  loadRemoteImages: false,
  fontSize: "14",
  accent: "default",
  density: "regular",
  taskbarBadge: true,
  mica: true,
  pinned: [],
  collapsed: [],      // closed accounts and folders in the sidebar (see accountKey, folderKey)
  accountNames: {},   // address -> the name shown for it instead of the address
};

let settings = { ...DEFAULT_SETTINGS, ...JSON.parse(localStorage.getItem("halcyon.settings") || localStorage.getItem("cirrus.settings") || "{}") };

let settingsDiskTimer = null;
function saveSettings() {
  localStorage.setItem("halcyon.settings", JSON.stringify(settings));
  // The file copy is the one that survives: WebView2 can drop recent storage writes on exit.
  clearTimeout(settingsDiskTimer);
  settingsDiskTimer = setTimeout(saveSettingsToDisk, 250);
  applySettings();
}
function saveSettingsToDisk() {
  clearTimeout(settingsDiskTimer);
  return invoke("set_ui_settings", { settings }).catch((e) => console.warn(e));
}
window.addEventListener("beforeunload", () => { if (settingsDiskTimer) saveSettingsToDisk(); });

const darkQuery = matchMedia("(prefers-color-scheme: dark)");

function applySettings() {
  if (settings.theme === "system") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.dataset.theme = settings.theme;
  // Keep the native Windows title bar in the same light/dark theme as the app.
  const dark = settings.theme === "dark" || (settings.theme === "system" && darkQuery.matches);
  // Mica (Windows 11) shows the desktop's tint through the sidebar and title bar.
  // Rust answers whether it is really on, so Windows 10 keeps the solid look.
  invoke("set_titlebar_theme", { dark, mica: settings.mica !== false })
    .then((on) => document.documentElement.classList.toggle("mica", on === true))
    .catch(() => document.documentElement.classList.remove("mica"));
  if (typeof applyLook === "function") applyLook();
}
darkQuery.addEventListener("change", applySettings);

// Preferences the Rust side owns (tray, background, autostart, notifications).
let prefs = { notifications: true, notification_sound: true, run_in_background: true, show_tray_icon: true, start_with_windows: false, mail_check: "push" };

async function loadPrefs() {
  try { prefs = (await invoke("get_prefs")) || prefs; } catch (e) { console.warn(e); }
  try {
    const saved = await invoke("get_ui_settings");
    if (saved && typeof saved === "object") {
      settings = { ...DEFAULT_SETTINGS, ...settings, ...saved };
      localStorage.setItem("halcyon.settings", JSON.stringify(settings));
      applyPaneSizes();
      applySettings();
    } else {
      saveSettingsToDisk(); // first run of this version: keep what the window had
    }
  } catch (e) { console.warn(e); }
}

async function savePref(key, value) {
  try {
    const next = { ...prefs, [key]: value };
    prefs = (await invoke("set_prefs", { prefs: next })) || next;
  } catch (e) {
    toast(String(e));
  }
  openSettings(); // re-sync toggles with what actually got applied
}

const ICONS = {
  outbox: '<path d="M3 13l3-8h4M14 5h4l3 8v6H3v-6h5l1 3h6l1-3h5M12 3v9M8.5 6.5 12 3l3.5 3.5"/>',
  inbox: '<path d="M3 13l3-8h12l3 8v6H3zM3 13h5l1 3h6l1-3h5"/>',
  drafts: '<path d="M4 20h4l10.5-10.5-4-4L4 16v4z"/>',
  sent: '<path d="M21 3 3 11l7 3 3 7z M10 14l11-11"/>',
  archive: '<path d="M3 5h18v4H3zM5 9v10h14V9M10 13h4"/>',
  junk: '<path d="M12 3 2 20h20zM12 10v4M12 17v.5"/>',
  trash: '<path d="M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13"/>',
  other: '<path d="M3 6h7l2 2h9v11H3z"/>',
  snoozed: '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2.5M5 3 2 6M19 3l3 3"/>',
  vip: '<path d="M12 3.5l2.6 5.4 5.9.8-4.3 4.1 1 5.8L12 16.8l-5.2 2.8 1-5.8-4.3-4.1 5.9-.8z"/>',
  scheduled: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
};

const NICE_NAMES = { INBOX: "Inbox", "Sent Messages": "Sent", "Deleted Messages": "Trash", [ALL]: "All Inboxes" };

// ---------- helpers ----------

function toast(text, ms = 2600) {
  const t = $("toast");
  t.textContent = text;
  t.classList.remove("hidden");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add("hidden"), ms);
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function escapeHtml(s) {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function displayName(addr) {
  const m = /^(.*?)\s*<.*>$/.exec(addr || "");
  return (m && m[1].replace(/^"|"$/g, "")) || addr || "(unknown)";
}

function emailOf(addr) {
  const m = /<([^>]+)>/.exec(addr || "");
  return (m ? m[1] : addr || "").trim().toLowerCase();
}

function initials(addr) {
  const n = displayName(addr).replace(/[^\p{L}\p{N} ]/gu, "").trim().split(/\s+/);
  return ((n[0]?.[0] || "?") + (n.length > 1 ? n[n.length - 1][0] : "")).toUpperCase();
}

function shortDate(iso) {
  if (!iso) return "";
  const d = new Date(iso);
  const now = new Date();
  if (d.toDateString() === now.toDateString())
    return d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const yesterday = new Date(now); yesterday.setDate(now.getDate() - 1);
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  if (now - d < 6 * 864e5) return d.toLocaleDateString([], { weekday: "long" });
  return d.toLocaleDateString([], { day: "numeric", month: "numeric", year: "2-digit" });
}

function longDate(iso) {
  return iso ? new Date(iso).toLocaleString([], { dateStyle: "medium", timeStyle: "short" }) : "";
}

function openExternal(url) {
  invoke("open_link", { url }).catch((e) => toast(String(e)));
}

// ---------- sign-in ----------

async function boot() {
  try {
    const saved = await invoke("restore_session");
    if (saved) return enterApp(saved);
  } catch (e) {
    console.error(e);
  }
  showSignin();
}

function showSignin() {
  $("app").classList.add("hidden");
  $("signin").classList.remove("hidden");
  $("si-email").focus();
}

$("signin-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const btn = $("si-submit");
  btn.disabled = true; btn.textContent = "Signing in…";
  $("si-error").classList.add("hidden");
  try {
    const saved = await invoke("sign_in", {
      email: $("si-email").value,
      displayName: $("si-name").value,
      password: $("si-pass").value,
    });
    $("si-pass").value = "";
    enterApp(saved);
  } catch (e) {
    $("si-error").textContent = String(e);
    $("si-error").classList.remove("hidden");
  } finally {
    btn.disabled = false; btn.textContent = "Sign In";
  }
});

async function removeAccount(email) {
  const others = state.accounts.filter((a) => a.email !== email);
  const ok = await askConfirm(
    others.length ? `Remove ${email}?` : "Sign out?",
    "Its saved password and the mail kept on this PC for it are removed. Nothing changes in the mailbox itself.",
    others.length ? "Remove" : "Sign Out");
  if (!ok) return;
  try { await invoke("sign_out", { account: email }); } catch (e) { toast(String(e)); return; }
  acctStore.delete(email.toLowerCase());
  forgetAccountLook(email);
  if (!others.length) {
    closeSettings();
    state.pages.clear(); state.details.clear(); state.account = null; state.acct = null; state.accounts = [];
    showSignin();
    return;
  }
  state.accounts = others;
  if (email === state.acct) { state.acct = null; await switchAccount(others[0].email); }
  if (state.folder === ALL && others.length < 2) selectFolder("INBOX");
  renderFolders();
  renderAccountsSettings();
}
$("btn-signout").addEventListener("click", () => removeAccount(state.acct));

async function enterApp(saved) {
  loadMuted();
  state.account = saved;
  state.acct = saved.email;
  try { state.accounts = await rawInvoke("list_accounts"); } catch { state.accounts = null; }
  if (!Array.isArray(state.accounts) || !state.accounts.length) state.accounts = [{ provider_name: "iCloud", ...saved }];
  if (!settings.fromName) { settings.fromName = saved.display_name; saveSettings(); }
  $("account-email").textContent = saved.email;
  $("signin").classList.add("hidden");
  $("app").classList.remove("hidden");
  // Saved folders first, so the sidebar is complete at once (and offline).
  try { const f = await invoke("cached_folders"); if (Array.isArray(f) && f.length && !state.folders.length) state.folders = f; } catch {}
  renderFolders(); // placeholder Inbox so the window is never empty
  selectFolder("INBOX");
  invoke("is_online").then((on) => setOffline(on === false)).catch(() => {});
  loadContacts();
  try {
    state.folders = await invoke("list_folders");
    renderFolders();
  } catch (e) {
    toast(String(e));
  }
  loadSentIndex();
  loadSchedule();
  // Other accounts' Inboxes, for their badges and All Inboxes.
  for (const a of state.accounts) if (a.email !== state.acct) refreshOtherInbox(a.email);
  openPendingMessage(); // the window was opened by clicking a notification
  greetAfterSignIn();
  runPendingAction(); // started from the taskbar jump list (New Message…)
}

// ---------- folders ----------

function unreadIn(page) { return page ? page.messages.filter((m) => !m.seen).length : 0; }

// ---------- accounts and parent folders open and close ----------

const accountKey = (email) => (email || "").toLowerCase();
const folderKey = (name) => accountKey(state.acct) + "\u0001" + name;
const isCollapsed = (key) => (settings.collapsed || []).includes(key);

function setCollapsed(key, closed) {
  if (isCollapsed(key) === closed) return;
  settings.collapsed = closed ? [...(settings.collapsed || []), key] : settings.collapsed.filter((k) => k !== key);
  saveSettings();
}

/** Puts an arrow on a row and returns the group (placed after the row) that it opens and closes. */
function makeCollapsible(row, key) {
  const btn = el("button", "twisty");
  btn.type = "button";
  btn.tabIndex = -1; // the row itself takes the Left and Right arrow keys
  btn.innerHTML = '<svg viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg>';
  btn.addEventListener("click", (ev) => { ev.stopPropagation(); toggleGroup(row); });
  row.append(btn);
  row.dataset.group = key;
  const group = el("div", "folder-group");
  group.setAttribute("role", "group");
  group.append(el("div", "folder-group-in"));
  showCollapsed(row, group, isCollapsed(key));
  return group;
}

function showCollapsed(row, group, closed) {
  row.classList.toggle("is-collapsed", closed);
  group.classList.toggle("collapsed", closed);
  row.setAttribute("aria-expanded", String(!closed));
  const btn = row.querySelector(".twisty");
  btn.title = closed ? "Expand" : "Collapse";
  btn.setAttribute("aria-label", btn.title);
}

function toggleGroup(row) {
  const group = row.nextElementSibling;
  const closed = !row.classList.contains("is-collapsed");
  group.classList.add("moving");
  showCollapsed(row, group, closed);
  setCollapsed(row.dataset.group, closed);
  a11yFolders();
  // The highlight follows its folder while the rows below slide.
  const until = performance.now() + 320;
  const follow = () => {
    const done = performance.now() >= until;
    if (done) group.classList.remove("moving");
    placeFolderPill(true);
    if (!done) requestAnimationFrame(follow);
  };
  follow();
}

/** The name given to an account, or its address. */
function accountLabel(email) { return settings.accountNames?.[accountKey(email)] || email; }

async function renameAccount(email) {
  const name = await askText("Account Name", settings.accountNames?.[accountKey(email)] || "", "Save", email);
  if (name === null) return;
  const names = { ...settings.accountNames };
  if (name && name !== email) names[accountKey(email)] = name;
  else delete names[accountKey(email)]; // empty: back to the address
  settings.accountNames = names;
  saveSettings();
  renderFolders();
  renderAccountsSettings();
}

function forgetAccountLook(email) {
  const key = accountKey(email);
  const names = { ...settings.accountNames };
  delete names[key];
  settings.accountNames = names;
  settings.collapsed = (settings.collapsed || []).filter((k) => k !== key && !k.startsWith(key + "\u0001"));
  saveSettings();
}

/** Inbox page of an account that isn't the one being viewed (kept for badges and All Inboxes). */
function otherInbox(email) { return acctStore.get(email.toLowerCase())?.pages.get("INBOX"); }

function renderFolders() {
  const nav = $("folders");
  nav.replaceChildren();
  const multi = state.accounts.length > 1;
  document.querySelector(".section-label").classList.toggle("hidden", multi);
  if (multi) {
    const all = el("div", "folder all" + (state.folder === ALL && !state.view ? " active" : ""));
    all.innerHTML = `<svg viewBox="0 0 24 24">${ICONS.inbox}</svg>`;
    all.append(el("span", "name", "All Inboxes"));
    const total = state.accounts.reduce((n, a) => n + unreadIn(a.email === state.acct ? state.pages.get("INBOX") : otherInbox(a.email)), 0);
    if (total) all.append(el("span", "badge", String(total)));
    all.dataset.folder = ALL;
    all.addEventListener("click", () => { if (state.folder !== ALL) selectFolder(ALL); });
    nav.append(all);
  }
  for (const a of multi ? state.accounts : [{ email: state.acct }]) {
    let box = nav;
    if (multi) {
      const head = el("div", "account-head" + (a.email === state.acct ? " current" : ""));
      head.append(el("span", "acct-dot"), el("span", "name", accountLabel(a.email)));
      head.querySelector(".acct-dot").style.background = accountColor(a.email);
      head.title = `${a.email}\n${a.provider_name || ""} account`;
      // The open account's name opens and closes it; another account's name goes to it.
      head.addEventListener("click", () => {
        if (a.email === state.acct) return toggleGroup(head);
        setCollapsed(accountKey(a.email), false);
        switchAccount(a.email, "INBOX");
      });
      head.addEventListener("contextmenu", (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        showMenu([{ label: "Rename Account…", action: () => renameAccount(a.email) }], ev.clientX, ev.clientY);
      });
      // Shown while the account is closed and its Inbox is out of sight.
      const hidden = unreadIn(a.email === state.acct ? state.pages.get("INBOX") : otherInbox(a.email));
      if (hidden) head.append(el("span", "badge", String(hidden)));
      if (a.email === state.acct) {
        const add = el("button", "folder-add");
        add.type = "button";
        add.title = "New Folder";
        add.setAttribute("aria-label", "New Folder");
        add.tabIndex = -1;
        add.innerHTML = '<svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg>';
        add.addEventListener("click", (ev) => { ev.stopPropagation(); newFolder(); });
        head.append(add);
      }
      const group = makeCollapsible(head, accountKey(a.email));
      nav.append(head, group);
      box = group.firstChild;
    }
    if (a.email !== state.acct) {
      // Other accounts: just their Inbox, with its unread count.
      const item = el("div", "folder");
      item.innerHTML = `<svg viewBox="0 0 24 24">${ICONS.inbox}</svg>`;
      item.append(el("span", "name", "Inbox"));
      const n = unreadIn(otherInbox(a.email));
      if (n) item.append(el("span", "badge", String(n)));
      item.addEventListener("click", () => switchAccount(a.email, "INBOX"));
      box.append(item);
      continue;
    }
    renderAccountFolders(box);
  }
  a11yFolders();
  if (typeof placeFolderPill === "function") placeFolderPill();
}

function renderAccountFolders(nav) {
  const raw = state.folders.length ? state.folders : [{ name: "INBOX", role: "inbox", selectable: true }];
  // Built-in mailboxes keep their order; your own folders follow as a tree.
  const own = raw.filter((f) => f.role === "other")
    .sort((a, b) => {
      const pa = folderParts(a), pb = folderParts(b);
      for (let i = 0; i < Math.min(pa.length, pb.length); i++) {
        const c = pa[i].localeCompare(pb[i], undefined, { sensitivity: "base", numeric: true });
        if (c) return c;
      }
      return pa.length - pb.length;
    });
  const list = [...raw.filter((f) => f.role !== "other"), ...own];
  const parents = []; // the folders around the current one: [{ f, box }]
  for (const [i, f] of list.entries()) {
    if (!f.selectable && f.role !== "other") continue;
    const item = el("div", "folder" + (f.name === state.folder && !state.view ? " active" : "") + (f.selectable ? "" : " noselect"));
    item.innerHTML = `<svg viewBox="0 0 24 24">${ICONS[f.role] || ICONS.other}</svg>`;
    item.append(el("span", "name", folderLabel(f)));
    if (f.role === "other") item.style.paddingLeft = `${10 + 16 * (folderParts(f).length - 1)}px`;
    const p = state.pages.get(f.name);
    const unread = p ? p.messages.filter((m) => !m.seen).length : 0;
    if (unread && f.role === "inbox") item.append(el("span", "badge", String(unread)));
    if (f.selectable) item.dataset.folder = f.name;
    item.addEventListener("click", () => { if (f.selectable) selectFolder(f.name); else if (item.dataset.group) toggleGroup(item); });
    item.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      showMenu(folderMenu(f), ev.clientX, ev.clientY);
    });
    while (parents.length && !isInFolder(f.name, parents.at(-1).f)) parents.pop();
    const box = parents.at(-1)?.box || nav;
    box.append(item);
    // Sorted as a tree, so a folder with others inside is followed by one of them.
    if (f.role === "other" && list[i + 1] && isInFolder(list[i + 1].name, f)) {
      const group = makeCollapsible(item, folderKey(f.name));
      box.append(group);
      parents.push({ f, box: group.firstChild });
    }
    if (f.role === "inbox") {
      if ((prefs.vips || []).length) nav.append(smartItem("vip", "VIPs", showVips));
      const outbox = state.schedule.sends.filter((x) => x.outbox).length;
      if (outbox) nav.append(smartItem("outbox", "Outbox", showOutbox, outbox));
      const later = state.schedule.sends.length - outbox, follow = (state.schedule.followups || []).length;
      if (later || follow) nav.append(smartItem("scheduled", "Scheduled", showScheduled, later + (state.schedule.followups || []).filter((f) => f.due).length || undefined));
    }
  }
}

// ---------- your own folders: create, rename, delete ----------

function folderDelim() { return state.folders.find((f) => f.delimiter)?.delimiter || "/"; }

/** "INBOX." on servers that keep every folder inside the Inbox. */
function folderPrefix() {
  const d = folderDelim();
  const sys = state.folders.find((f) => ["sent", "trash", "drafts"].includes(f.role));
  return sys && sys.name.toUpperCase().startsWith("INBOX" + d) ? sys.name.slice(0, 5 + d.length) : "";
}

/** A folder's path as the person sees it, without "[Gmail]/" or "INBOX." in front. */
function folderParts(f) {
  const d = f.delimiter;
  if (!d) return [f.name];
  let parts = f.name.split(d);
  if (parts.length > 1 && (/^\[(Gmail|Google Mail)\]$/.test(parts[0]) || (parts[0].toUpperCase() === "INBOX" && folderPrefix()))) parts = parts.slice(1);
  return parts;
}

/** The list heading: a folder's own name, without its parents. */
function titleOf(name) { const f = state.folders.find((x) => x.name === name); return f ? folderLabel(f) : niceName(name); }

function folderLabel(f) { return f.role === "other" ? folderParts(f).at(-1) : niceName(f.name); }

/** The folder and everything inside it. */
function isInFolder(name, f) { return name === f.name || (!!f.delimiter && name.startsWith(f.name + f.delimiter)); }

function folderMenu(f) {
  const items = [{ label: "New Folder…", action: () => newFolder() }];
  if (f?.role === "other") {
    items.push({ label: "New Folder Inside…", action: () => newFolder(f) }, { sep: true },
      { label: "Rename…", action: () => renameFolder(f) },
      { label: "Delete Folder…", danger: true, action: () => deleteFolder(f) });
  }
  if (f?.role === "trash") items.push({ sep: true }, { label: "Empty Trash", danger: true, action: () => emptyTrash(f.name) });
  return items;
}

async function reloadFolders() {
  state.folders = await invoke("list_folders");
  renderFolders();
}

async function newFolder(parent) {
  const name = await askText(parent ? `New folder inside “${folderLabel(parent)}”` : "New Folder", "", "Create");
  if (!name) return;
  const full = (parent ? parent.name + (parent.delimiter || folderDelim()) : folderPrefix()) + name;
  try {
    await invoke("create_folder", { name: full });
    await reloadFolders();
    toast(`Folder “${name}” created`);
  } catch (e) { toast(String(e)); }
}

async function renameFolder(f) {
  const d = f.delimiter || folderDelim();
  const leaf = folderLabel(f);
  const name = await askText("Rename Folder", leaf, "Rename");
  if (!name || name === leaf) return;
  if (name.includes(d)) return toast(`Folder names can't contain “${d}”`);
  const to = f.name.slice(0, f.name.length - leaf.length) + name;
  try {
    await invoke("rename_folder", { from: f.name, to });
    const moved = (n) => (isInFolder(n, f) ? to + n.slice(f.name.length) : n);
    for (const k of [...state.pages.keys()]) if (isInFolder(k, f)) { state.pages.set(moved(k), state.pages.get(k)); state.pages.delete(k); }
    // Rules that file mail into this folder follow it.
    if ((prefs.rules || []).some((r) => r.folder && isInFolder(r.folder, f))) saveRules(prefs.rules.map((r) => (r.folder ? { ...r, folder: moved(r.folder) } : r)));
    const old = folderKey(f.name), inOld = (k) => k === old || k.startsWith(old + d);
    if ((settings.collapsed || []).some(inOld)) {
      settings.collapsed = settings.collapsed.map((k) => (inOld(k) ? folderKey(to) + k.slice(old.length) : k));
      saveSettings();
    }
    const wasHere = isInFolder(state.folder, f);
    if (wasHere) state.folder = moved(state.folder);
    await reloadFolders();
    if (wasHere) selectFolder(state.folder);
    toast(`Renamed to “${name}”`);
  } catch (e) { toast(String(e)); }
}

async function deleteFolder(f) {
  const label = folderLabel(f);
  const hasSub = state.folders.some((x) => x.name !== f.name && isInFolder(x.name, f));
  const body = `The folder${hasSub ? " and the folders inside it" : ""} will be removed. Any messages in ${hasSub ? "them" : "it"} will be moved to Trash.`;
  if (!(await askConfirm(`Delete “${label}”?`, body, "Delete Folder"))) return;
  try {
    const n = await invoke("delete_folder", { name: f.name });
    for (const k of [...state.pages.keys()]) if (isInFolder(k, f)) state.pages.delete(k);
    const trash = state.folders.find((x) => x.role === "trash")?.name;
    if (trash && n) state.pages.delete(trash);
    const wasHere = isInFolder(state.folder, f);
    await reloadFolders();
    if (wasHere) selectFolder("INBOX");
    toast(n ? `Folder deleted · ${countText(n)} moved to Trash` : "Folder deleted");
  } catch (e) { toast(String(e)); }
}

$("btn-new-folder").addEventListener("click", () => newFolder());

// Right-click on empty sidebar space.
$("folders").addEventListener("contextmenu", (ev) => {
  if (ev.target.closest(".folder, .account-head")) return;
  ev.preventDefault();
  showMenu(folderMenu(null), ev.clientX, ev.clientY);
});

function smartItem(view, label, onClick, count) {
  const item = el("div", "folder smart" + (state.view === view ? " active" : ""));
  item.innerHTML = `<svg viewBox="0 0 24 24">${ICONS[view]}</svg>`;
  item.append(el("span", "name", label));
  if (count) item.append(el("span", "badge", String(count)));
  item.addEventListener("click", onClick);
  return item;
}

function selectFolder(name) {
  state.folder = name;
  state.selected = null;
  state.multi.clear();
  state.anchor = null;
  state.search.results = null;
  state.search.label = "";
  state.view = null;
  $("folder-title").textContent = titleOf(name);
  renderFolders();
  showEmptyReader();
  const cached = state.pages.get(name);
  if (cached) renderList();
  else {
    renderSkeleton();
    // Show the copy saved on this PC while the live list loads.
    if (name !== ALL) invoke("cached_list", { folder: name }).then((page) => {
      if (!page || state.pages.get(name) || state.folder !== name) return;
      state.pages.set(name, { total: page.total, page: 0, messages: page.messages });
      renderList();
      renderFolders();
    }).catch(() => {});
  }
  loadFolder(name).then(() => { if (state.search.query && state.folder === name) runSearch(); });
}

async function loadFolder(name) {
  let fresh = [];
  try {
    const page = await invoke("list_messages", { folder: name, page: 0 });
    const prev = state.pages.get(name);
    // Keep already-loaded older pages when refreshing the top.
    const older = prev ? prev.messages.filter((m) => !page.messages.some((n) => n.uid === m.uid) && m.uid < (page.messages.at(-1)?.uid ?? 0)) : [];
    state.pages.set(name, { total: page.total, page: prev ? prev.page : 0, messages: page.messages.concat(older) });
    if (prev) {
      const before = prev.messages.reduce((mx, m) => Math.max(mx, m.uid), 0);
      fresh = page.messages.filter((m) => m.uid > before && !m.seen);
    }
    if (state.folder === name) { renderList(); prefetchTop(name); }
    renderFolders();
  } catch (e) {
    toast(String(e));
    if (!state.pages.get(name) && state.folder === name) $("list").replaceChildren(el("div", "more", "Could not load messages."));
  }
  if (name === "INBOX") reportUnread();
  return fresh;
}

// ---------- live updates (IMAP IDLE runs in Rust; it tells us when the Inbox changes) ----------

const onPush = () => (prefs.mail_check || "push") === "push";

async function checkMail() {
  if (!state.account) return;
  if (!onPush()) invoke("check_mail_now").catch(() => {}); // so rules run on what arrived
  await loadFolder("INBOX");
  if (state.folder !== "INBOX") loadFolder(state.folder);
  for (const a of state.accounts) if (a.email !== state.acct) refreshOtherInbox(a.email);
}

function reportUnread() {
  const p = state.pages.get("INBOX");
  const count = p ? p.messages.filter((m) => !m.seen).length : 0;
  invoke("set_unread_count", { count }).catch(() => {});
  updateTaskbarBadge();
}

function showPushStatus(status) {
  const elx = $("push-status");
  const text = { connected: "Arrives instantly (push is on)", reconnecting: "Reconnecting…", failed: "Could not check for mail", off: "Not connected" }[status]
    || (status.startsWith("checked:") ? "Last checked at " + new Date(Number(status.slice(8))).toLocaleTimeString([], { timeStyle: "short" }) : status);
  elx.textContent = text;
  elx.className = "status block " + (status === "connected" ? "ok" : status === "reconnecting" || status === "failed" ? "warn" : "");
}

let refreshTimer = null;
const otherTimers = new Map();
window.__TAURI__.event.listen("inbox-changed", (ev) => {
  const email = typeof ev.payload === "string" ? ev.payload : null;
  if (email && state.acct && email.toLowerCase() !== state.acct.toLowerCase()) {
    clearTimeout(otherTimers.get(email));
    otherTimers.set(email, setTimeout(() => {
      refreshOtherInbox(email).then(() => { if (state.folder === ALL) loadFolder(ALL); });
    }, 250));
    return;
  }
  // Coalesce bursts (new mail + flag changes) into one refresh.
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => {
    if (!state.account) return;
    loadFolder("INBOX");
    if (state.folder === ALL) loadFolder(ALL);
  }, 250);
});
window.__TAURI__.event.listen("push-status", (ev) => showPushStatus(ev.payload));

// Safety net in case the push connection silently stalls.
setInterval(() => { if (state.account && !document.hidden && onPush()) checkMail(); }, 15 * 60_000);

// ---------- message list ----------

function renderSkeleton() {
  const list = $("list");
  list.replaceChildren();
  for (let i = 0; i < 10; i++) {
    const s = el("div", "skeleton");
    s.append(el("div"), el("div"));
    list.append(s);
  }
  $("folder-count").textContent = "";
}

// ---------- what the list shows: search, sort, conversations ----------

function baseMessages() {
  if (state.search.results) return state.search.results;
  return state.pages.get(state.folder)?.messages || [];
}

const SORTS = {
  "date-desc": ["Newest First", (a, b) => cmpDate(b, a)],
  "date-asc": ["Oldest First", (a, b) => cmpDate(a, b)],
  from: ["Sender", (a, b) => displayName(a.from).localeCompare(displayName(b.from), undefined, { sensitivity: "base" }) || cmpDate(b, a)],
  subject: ["Subject", (a, b) => normSubject(a.subject).localeCompare(normSubject(b.subject)) || cmpDate(b, a)],
  unread: ["Unread First", (a, b) => (a.seen - b.seen) || cmpDate(b, a)],
  flagged: ["Flagged First", (a, b) => (b.flagged - a.flagged) || cmpDate(b, a)],
};
/** Message time in ms, parsed once and kept on the message (sorting large mailboxes parses a lot). */
function msgTime(m) {
  if (m._t === undefined || m._td !== m.date) { m._t = Date.parse(m.date) || 0; m._td = m.date; }
  return m._t;
}
function cmpDate(a, b) { return msgTime(a) - msgTime(b) || a.uid - b.uid; }

function normSubject(s) {
  return (s || "").replace(/^\s*((re|fw|fwd|aw|sv|wg|antw)\s*(\[\d+\])?\s*[:：]\s*)+/i, "").trim().toLowerCase();
}
const REPLY_RE = /^\s*(re|fw|fwd|aw|sv|wg|antw)\s*(\[\d+\])?\s*[:：]/i;
function bareId(id) { return (id || "").trim().replace(/^<|>$/g, "").toLowerCase(); }

/** Groups messages into conversations: linked by reply headers, or a reply with the same subject. */
function groupConversations(msgs) {
  const parent = new Map();
  const find = (k) => { while (parent.get(k) !== k) { parent.set(k, parent.get(parent.get(k))); k = parent.get(k); } return k; };
  const add = (k) => { if (!parent.has(k)) parent.set(k, k); };
  const union = (a, b) => { add(a); add(b); const ra = find(a), rb = find(b); if (ra !== rb) parent.set(ra, rb); };
  const bySubject = new Map();
  for (const m of msgs) {
    const key = "u" + m.uid;
    add(key);
    if (m.message_id) union(key, "id:" + bareId(m.message_id));
    for (const r of [...(m.in_reply_to || []), ...(m.references || [])]) if (r) union(key, "id:" + bareId(r));
    const ns = normSubject(m.subject);
    if (ns.length >= 4) {
      if (!bySubject.has(ns)) bySubject.set(ns, { keys: [], reply: false });
      const g = bySubject.get(ns);
      g.keys.push(key);
      if (REPLY_RE.test(m.subject) || (m.in_reply_to || []).length) g.reply = true;
    }
  }
  for (const g of bySubject.values()) if (g.reply) for (const k of g.keys.slice(1)) union(g.keys[0], k);
  const groups = new Map();
  for (const m of msgs) {
    const r = find("u" + m.uid);
    if (!groups.has(r)) groups.set(r, []);
    groups.get(r).push(m);
  }
  return (m) => groups.get(find("u" + m.uid));
}

function computeRows() {
  const msgs = baseMessages().slice().sort((SORTS[settings.sort] || SORTS["date-desc"])[1]);
  const rows = [];
  state.rowOf = new Map();
  if (settings.conversations && !isDraftsFolder(state.folder) && state.folder !== ALL) {
    const groupOf = groupConversations(msgs);
    const seen = new Set();
    for (const m of msgs) {
      const g = groupOf(m);
      if (seen.has(g)) continue;
      seen.add(g);
      const members = g.slice().sort((a, b) => cmpDate(b, a));
      const row = { uid: members[0].uid, members };
      rows.push(row);
      for (const x of members) state.rowOf.set(x.uid, row);
    }
  } else {
    for (const m of msgs) { const row = { uid: m.uid, members: [m] }; rows.push(row); state.rowOf.set(m.uid, row); }
  }
  state.rows = pinFirst(rows);
  return state.rows;
}

function rowSenders(row) {
  const names = [];
  for (const m of row.members) {
    const n = displayName(m.from);
    if (!names.includes(n)) names.push(n);
  }
  return names.slice(0, 3).join(", ");
}

// The list draws rows in chunks: the first RENDER_CHUNK, then more as you scroll or move down
// with the keyboard. A mailbox with tens of thousands of loaded messages stays responsive.
const RENDER_CHUNK = 200;
state.renderLimit = RENDER_CHUNK;
state.renderFolder = null;

function renderList() {
  const p = state.pages.get(state.folder);
  if (!p) return;
  const list = $("list");
  const scroll = list.scrollTop;
  const frag = document.createDocumentFragment();
  const key = state.folder + "\u0001" + (state.search.results ? "s" : "");
  const switched = state.renderFolder !== key;
  if (switched) { state.renderFolder = key; state.renderLimit = RENDER_CHUNK; }
  const rows = computeRows();
  // Keep the selected row drawn.
  const selIdx = state.selected != null ? rows.findIndex((r) => r.uid === state.selected) : -1;
  if (selIdx >= state.renderLimit) state.renderLimit = selIdx + RENDER_CHUNK;
  for (const r of rows.slice(0, state.renderLimit)) frag.append(buildRow(r));
  appendListFooter(frag, p);
  list.replaceChildren(frag);
  list.scrollTop = switched ? 0 : scroll;
  if (switched && typeof animateListIn === "function") animateListIn(list);
  syncActiveDescendant();
  updateFolderCount(p);
}

function appendListFooter(frag, p) {
  const searching = !!state.search.results;
  if (state.rows.length > state.renderLimit) frag.append(el("div", "more list-more-rows", "…"));
  else if (searching) {
    if (state.search.busy) frag.append(el("div", "more", "Searching iCloud…"));
    else if (!state.rows.length) frag.append(el("div", "more", "No results"));
  } else if (p.messages.length < p.total) frag.append(el("div", "more", "Loading more…"));
  else if (!p.messages.length) frag.append(el("div", "more", "No messages"));
}

/** Draws the next chunk of rows below the ones on screen (no full redraw). */
function renderMoreRows() {
  const p = state.pages.get(state.folder);
  if (!p || state.rows.length <= state.renderLimit) return false;
  const list = $("list");
  const from = state.renderLimit;
  state.renderLimit += RENDER_CHUNK;
  list.querySelectorAll(":scope > .more").forEach((m) => m.remove());
  const frag = document.createDocumentFragment();
  for (const r of state.rows.slice(from, state.renderLimit)) frag.append(buildRow(r));
  appendListFooter(frag, p);
  list.append(frag);
  return true;
}

/** Makes sure the row at this index is drawn (keyboard moves past the drawn part). */
function ensureRowRendered(index) {
  while (index >= state.renderLimit && renderMoreRows()) { /* keep drawing */ }
}

function updateFolderCount(p) {
  const searching = !!state.search.results;
  if (searching) {
    const n = state.search.results.length;
    $("folder-count").textContent = state.search.label
      ? `${n} message${n === 1 ? "" : "s"} from ${state.search.label}`
      : `${n} result${n === 1 ? "" : "s"} for “${state.search.query}”`;
  } else {
    let unread = 0;
    for (const m of p.messages) if (!m.seen) unread++;
    $("folder-count").textContent = `${p.total} messages${unread ? `, ${unread} unread` : ""}`;
  }
  $("btn-empty-trash").classList.toggle("hidden", folderRole(state.folder) !== "trash" || !p.total || searching);
}

/** Redraws just these rows in place (after a flag or read change), instead of the whole list. */
function refreshRows(uids) {
  const sort = settings.sort;
  if (sort === "unread" || sort === "flagged") return renderList(); // their order may change
  const done = new Set();
  for (const uid of uids) {
    const r = state.rowOf.get(uid);
    if (!r || done.has(r)) continue;
    done.add(r);
    const old = document.getElementById("row-" + r.uid);
    if (old) old.replaceWith(buildRow(r));
  }
  const p = state.pages.get(state.folder);
  if (p) updateFolderCount(p);
  syncActiveDescendant();
}

function buildRow(r) {
  {
    const latest = r.members[0];
    const unread = r.members.some((m) => !m.seen);
    const row = el("div", "row" + (unread ? " unread" : "") + (isSelected(r.uid) ? " selected" : ""));
    row.dataset.uid = r.uid;
    row.id = "row-" + r.uid;
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(isSelected(r.uid)));
    row.setAttribute("aria-label", [
      unread ? "Unread" : "", r.members.some((m) => m.flagged) ? "Flagged" : "",
      r.members.length > 1 ? `${r.members.length} messages from ${rowSenders(r)}` : `From ${displayName(latest.from)}`,
      latest.subject || "(no subject)", r.members.some((m) => m.has_attachments) ? "Has attachments" : "", shortDate(latest.date), latest._acct ? `to ${latest._acct}` : "",
    ].filter(Boolean).join(", "));
    row.draggable = state.folder !== ALL; // mailboxes differ per account
    const top = el("div", "top");
    const fromEl = el("span", "from", r.members.length > 1 ? rowSenders(r) : displayName(latest.from));
    if (r.members.some((m) => isVip(m.from))) fromEl.prepend(el("span", "vip-star", "★"));
    if (latest._acct) {
      const dot = el("span", "acct-dot");
      dot.style.background = accountColor(latest._acct);
      dot.title = latest._acct;
      fromEl.prepend(dot);
    }
    top.append(fromEl);
    if (r.members.length > 1) top.append(el("span", "count", String(r.members.length)));
    if (r.members.some((m) => m.has_attachments)) {
      const clip = el("span", "clip-icon");
      clip.title = "Has attachments";
      clip.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21 11.5l-8.6 8.6a5.5 5.5 0 0 1-7.8-7.8l8.9-8.9a3.7 3.7 0 0 1 5.2 5.2l-8.9 8.9a1.8 1.8 0 0 1-2.6-2.6l8.2-8.2"/></svg>';
      top.append(clip);
    }
    const snoozed = folderRole(state.folder) === "snoozed" && state.schedule.snoozes.find((z) => bareId(z.message_id) === bareId(latest.message_id));
    top.append(el("span", "date" + (snoozed ? " until" : ""), snoozed ? "Until " + fmtWhen(new Date(snoozed.until * 1000)) : shortDate(latest.date)));
    const bottom = el("div", "bottom");
    bottom.append(el("span", "subject", latest.subject));
    if (r.members.some((m) => m.flagged)) bottom.append(el("span", "flag", "⚑"));
    if (isMutedRow(r)) { const mu = el("span", "muted-icon", "🔕"); mu.title = "Muted conversation"; bottom.append(mu); }
    if (isPinnedRow(r)) { row.classList.add("pinned"); const pin = el("span", "pin-icon"); pin.title = "Pinned"; pin.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true">${ICON_PIN}</svg>`; top.prepend(pin); }
    row.append(top, bottom);
    return row;
  }
}

async function loadMore() {
  const p = state.pages.get(state.folder);
  if (!p || state.loadingMore || state.search.results || p.messages.length >= p.total) return;
  state.loadingMore = true;
  const folder = state.folder;
  try {
    const page = await invoke("list_messages", { folder, page: p.page + 1 });
    const have = new Set(p.messages.map((m) => m.uid));
    p.messages = p.messages.concat(page.messages.filter((m) => !have.has(m.uid)));
    p.page += 1;
    p.total = page.total;
    if (state.folder === folder) renderList();
  } catch (e) {
    toast(String(e));
  } finally {
    state.loadingMore = false;
  }
}

$("list").addEventListener("click", (ev) => {
  const row = ev.target.closest(".row");
  if (!row) return;
  const uid = Number(row.dataset.uid);
  if (ev.ctrlKey || ev.metaKey) toggleInSelection(uid);
  else if (ev.shiftKey && state.anchor != null) selectRange(state.anchor, uid);
  else openRow(uid);
});
// Shift+click should not select text
$("list").addEventListener("mousedown", (ev) => { if (ev.shiftKey) ev.preventDefault(); });

$("list").addEventListener("dblclick", (ev) => {
  const row = ev.target.closest(".row");
  if (row && isDraftsFolder(state.folder) && state.current && state.current.uid === Number(row.dataset.uid)) editDraft(state.current);
});

$("list").addEventListener("scroll", () => {
  const l = $("list");
  if (l.scrollTop + l.clientHeight > l.scrollHeight - 600) { if (!renderMoreRows()) loadMore(); }
}, { passive: true });

/** uid -> message, rebuilt only when the array (or its length) changes. */
const uidIndexes = new WeakMap();
function indexOf(arr) {
  if (!arr) return null;
  let ix = uidIndexes.get(arr);
  if (!ix || ix.len !== arr.length) {
    ix = { len: arr.length, map: new Map(arr.map((m) => [m.uid, m])) };
    uidIndexes.set(arr, ix);
  }
  return ix.map;
}
function summary(uid) {
  const m = indexOf(state.pages.get(state.folder)?.messages)?.get(uid);
  return m && m.uid === uid ? m : indexOf(state.search.results)?.get(uid);
}

// ---------- multiple selection ----------

function isSelected(uid) {
  return state.multi.size ? state.multi.has(uid) : uid === state.selected;
}

/** The messages an action applies to (every message of a selected conversation). */
function selectedUids() {
  const reps = state.multi.size ? state.rows.filter((r) => state.multi.has(r.uid)).map((r) => r.uid)
    : state.selected != null ? [state.selected] : [];
  const out = [];
  for (const u of reps) for (const m of (state.rowOf.get(u)?.members || [{ uid: u }])) out.push(m.uid);
  return out;
}

function toggleInSelection(uid) {
  if (!state.multi.size && state.selected != null) state.multi.add(state.selected);
  if (state.multi.has(uid)) state.multi.delete(uid); else state.multi.add(uid);
  state.anchor = uid;
  if (state.multi.has(uid)) state.selected = uid;
  else if (!state.multi.has(state.selected)) state.selected = [...state.multi].at(-1) ?? null;
  selectionChanged();
}

function selectRange(fromUid, toUid) {
  const a = state.rows.findIndex((r) => r.uid === fromUid);
  const b = state.rows.findIndex((r) => r.uid === toUid);
  if (a < 0 || b < 0) return openRow(toUid);
  const [lo, hi] = a < b ? [a, b] : [b, a];
  state.multi = new Set(state.rows.slice(lo, hi + 1).map((r) => r.uid));
  state.selected = toUid;
  selectionChanged();
}

function selectAll() {
  if (!state.rows.length) return;
  state.multi = new Set(state.rows.map((r) => r.uid));
  state.anchor = state.rows[0].uid;
  selectionChanged();
}

function selectionChanged() {
  markSelectedRow();
  if (state.multi.size > 1) renderBulkPane();
  else if (state.multi.size === 1) openRow([...state.multi][0], { keepAnchor: true });
  else { state.selected = null; showEmptyReader(); }
}

function renderBulkPane() {
  clearTimeout(openMessage.readTimer);
  state.current = null;
  const uids = selectedUids();
  const sums = uids.map(summary).filter(Boolean);
  const anyUnread = sums.some((s) => !s.seen);
  const anyUnflagged = sums.some((s) => !s.flagged);
  const box = el("div", "empty bulk");
  box.innerHTML = '<svg viewBox="0 0 24 24"><path d="M6 4h14v11M3 8l8 5.5L19 8M3 7h16v13H3z"/></svg>';
  const nRows = state.multi.size;
  box.append(el("div", "bulk-title", nRows === uids.length ? `${uids.length} messages selected` : `${nRows} conversations selected (${uids.length} messages)`));
  const actions = el("div", "bulk-actions");
  const add = (label, fn, cls = "") => {
    const b = el("button", "bulk-btn " + cls, label);
    b.type = "button";
    b.addEventListener("click", fn);
    actions.append(b);
  };
  add(anyUnread ? "Mark as Read" : "Mark as Unread", () => setFlagFor(uids, "seen", anyUnread));
  add(anyUnflagged ? "Flag" : "Unflag", () => setFlagFor(uids, "flagged", anyUnflagged));
  if (folderRole(state.folder) !== "snoozed") add("Snooze…", (ev) => { const r = ev.currentTarget.getBoundingClientRect(); showMenu(snoozeItems(uids), r.left, r.bottom + 4); });
  if (state.folder !== ALL) add("Move to…", (ev) => { const r = ev.currentTarget.getBoundingClientRect(); showMenu(moveItems(uids), r.left, r.bottom + 4); });
  add(folderRole(state.folder) === "trash" ? "Delete Permanently" : "Delete", () => deleteSelected(), "danger");
  box.append(actions, el("div", "muted small", "Tip: drag them onto a mailbox to move them. Esc clears the selection."));
  $("reader").replaceChildren(box);
}

let lastMarked = new Set();
function markSelectedRow() {
  const now = new Set(state.multi.size ? state.multi : state.selected != null ? [state.selected] : []);
  if (state.selected != null) ensureRowRendered(state.rows.findIndex((r) => r.uid === state.selected));
  const touched = new Set([...lastMarked, ...now]);
  for (const uid of touched) {
    const r = document.getElementById("row-" + uid);
    if (!r) continue;
    const row = state.rowOf.get(uid);
    r.classList.toggle("selected", isSelected(uid));
    r.classList.toggle("unread", row ? row.members.some((m) => !m.seen) : !summary(uid)?.seen);
    r.setAttribute("aria-selected", String(isSelected(uid)));
  }
  lastMarked = now;
  syncActiveDescendant();
  $("list").querySelector(".row.selected")?.scrollIntoView({ block: "nearest" });
}

// ---------- reader ----------

function showEmptyReader() {
  state.current = null;
  const box = el("div", "empty");
  box.innerHTML = '<svg viewBox="0 0 24 24"><path d="M3 7l9 6 9-6M4 5h16v14H4z"/></svg>';
  box.append(el("div", null, "No message selected"));
  $("reader").replaceChildren(box);
}

/** Initials on a soft colour picked from the sender's address, so people are easy to spot. */
function avatar(addr) {
  const a = el("div", "avatar", initials(addr));
  let h = 0;
  for (const c of emailOf(addr)) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  const hue = h % 360;
  a.style.background = `linear-gradient(180deg, hsl(${hue} 45% 62%), hsl(${hue} 45% 52%))`;
  return a;
}

/** Opens a list row: a single message, or a whole conversation. */
function openRow(uid, opts = {}) {
  const row = state.rowOf.get(uid);
  if (row && (row.members.length > 1 || hasSentReplies(row))) return openConversation(row, opts);
  return openMessage(uid, opts);
}

/** One message in the list, but you answered it: it opens as a conversation with your replies. */
function hasSentReplies(row) {
  return settings.conversations && state.folder !== ALL && !isDraftsFolder(state.folder)
    && !!sentIndex.folder && sentIndex.folder !== state.folder && sentFor(row.members).length > 0;
}

async function openConversation(row, opts = {}) {
  const uid = row.uid;
  const folder = state.folder;
  state.selected = uid;
  state.multi = new Set([uid]);
  if (!opts.keepAnchor) state.anchor = uid;
  markSelectedRow();
  clearTimeout(openMessage.readTimer);
  const token = (openConversation.token = (openConversation.token || 0) + 1);
  const items = row.members.map((m, i) => ({ folder, summary: m, latest: i === 0 }));
  const withSent = sentIndex.folder && sentIndex.folder !== folder;
  const stillOpen = () => openConversation.token === token && state.selected === uid;
  // Your replies live in Sent. Recent ones are already in memory, so they show up immediately.
  if (withSent && sentIndex.ready) {
    for (const m of sentFor(row.members)) items.push({ folder: sentIndex.folder, summary: m, sent: true });
  }
  items.sort((a, b) => cmpDate(b.summary, a.summary));
  renderConversation(row, items);
  if (withSent) {
    // Older replies than we keep in memory: ask iCloud first, before any body downloads
    // queue up on the background connection, and slot them in quietly.
    const lookup = () => lookupOlderSent(row, items).then((extra) => {
      if (!extra.length || !stillOpen()) return;
      for (const m of extra) { items.push({ folder: sentIndex.folder, summary: m, sent: true }); insertConvCard(items.at(-1)); }
      prefetchSentBodies(extra);
    });
    if (sentIndex.ready) lookup();
    else {
      // The Sent list is still loading: show the conversation now, add your replies when it arrives.
      sentIndex.loading?.then(() => {
        if (!stillOpen()) return;
        const extra = sentFor(row.members);
        for (const m of extra) { items.push({ folder: sentIndex.folder, summary: m, sent: true }); insertConvCard(items.at(-1)); }
        prefetchSentBodies(extra);
        lookup();
      });
    }
  }
  // Fetch the collapsed messages in the background so expanding one is instant
  // (the expanded ones are already loading on the main connection).
  const open = new Set([...document.querySelectorAll("#conv .conv-card.open")].map((c) => c.dataset.key));
  prefetchSentBodies(items.filter((i) => i.sent && !open.has(`${i.folder}:${i.summary.uid}`)).map((i) => i.summary));
  prefetchUids(folder, row.members.slice(1).map((m) => m.uid));
  const unread = row.members.filter((m) => !m.seen).map((m) => m.uid);
  if (unread.length && !opts.noMarkRead) {
    if (settings.markRead === "open") setFlagFor(unread, "seen", true);
    else if (settings.markRead === "delay")
      openMessage.readTimer = setTimeout(() => { if (state.selected === uid) setFlagFor(unread, "seen", true); }, 3000);
  }
  prefetchAround(uid);
}

function renderConversation(row, items) {
  state.current = null;
  const latest = row.members[0];
  const head = el("div", "conv-head");
  head.append(el("div", "subject", latest.subject), el("div", "line conv-count", `${items.length} messages`));
  const box = el("div", "conv");
  box.id = "conv";
  const expandFirst = new Set([items[0].summary.uid + ":" + items[0].folder]);
  const newest = items.find((i) => i.latest);
  if (row.members.length === 1) expandFirst.add(newest.summary.uid + ":" + newest.folder);
  for (const it of items) if (!it.summary.seen) expandFirst.add(it.summary.uid + ":" + it.folder);
  for (const it of items) box.append(convCard(it, expandFirst.has(it.summary.uid + ":" + it.folder)));
  $("reader").replaceChildren(head, box);
  // The toolbar's Reply and Forward answer the newest received message, even while it is collapsed under your own reply.
  if (!expandFirst.has(newest.summary.uid + ":" + newest.folder)) {
    loadDetail(newest).then((d) => { if (d && box.isConnected && !state.current) state.current = d; });
  }
}

function convCard(it, expanded) {
  const s = it.summary;
  const card = el("div", "conv-card" + (expanded ? " open" : ""));
  card.dataset.time = String(Date.parse(s.date) || 0);
  card.dataset.key = `${it.folder}:${s.uid}`;
  const top = el("div", "conv-top");
  const meta = el("div", "conv-meta");
  const fromLine = el("div", "from", displayName(s.from));
  if (it.sent) fromLine.append(el("span", "conv-tag", "Sent"));
  meta.append(fromLine, el("div", "line", s.to ? "To: " + s.to : ""));
  const actions = el("div", "conv-actions");
  const act = (title, path, fn) => {
    const b = el("button", "icon-btn");
    b.title = title;
    b.innerHTML = `<svg viewBox="0 0 24 24">${path}</svg>`;
    b.addEventListener("click", async (ev) => { ev.stopPropagation(); const d = await loadDetail(it); if (d) { state.current = d; fn(); } });
    actions.append(b);
  };
  act("Reply", '<path d="M10 6 4 12l6 6M4 12h10a6 6 0 0 1 6 6"/>', () => reply(false));
  act("Reply all", '<path d="M12 6 6 12l6 6M8 6 2 12l6 6M6 12h8a6 6 0 0 1 6 6"/>', () => reply(true));
  act("Forward", '<path d="M14 6l6 6-6 6M20 12H10a6 6 0 0 0-6 6"/>', forward);
  top.append(avatar(s.from), meta, el("div", "msg-date", shortDate(s.date)), actions);
  const body = el("div", "conv-body");
  card.append(top, body);
  const fill = async () => {
    if (body.dataset.loaded) return;
    body.dataset.loaded = "1";
    body.replaceChildren(skeletonLines());
    const d = await loadDetail(it);
    if (!d) { body.replaceChildren(el("div", "muted small", "Could not load this message.")); delete body.dataset.loaded; return; }
    if (it.latest) state.current = d; // the toolbar's Reply/Forward answer the newest message
    body.replaceChildren(...messageParts(d, () => { delete body.dataset.loaded; fill(); }, true));
  };
  top.addEventListener("click", () => {
    card.classList.toggle("open");
    if (card.classList.contains("open")) fill();
  });
  if (expanded) fill();
  return card;
}

/** Adds a card to the open conversation at its place by date, without redrawing the others. */
function insertConvCard(it, expanded = false) {
  const box = $("conv");
  if (!box || [...box.children].some((c) => c.dataset.key === `${it.folder}:${it.summary.uid}`)) return;
  const card = convCard(it, expanded);
  card.classList.add("arrive");
  const t = Number(card.dataset.time);
  const after = [...box.children].find((c) => Number(c.dataset.time) < t);
  box.insertBefore(card, after || null);
  const n = box.children.length;
  const count = document.querySelector(".conv-count");
  if (count) count.textContent = `${n} messages`;
}

// ---------- Sent index: recent Sent headers kept in memory for conversations ----------

const sentIndex = { folder: null, msgs: [], ready: false, loading: null, olderCache: new Map() };
const SENT_INDEX_SIZE = 300;

function resetSentIndex() {
  Object.assign(sentIndex, { folder: null, msgs: [], ready: false, loading: null, olderCache: new Map() });
}

function loadSentIndex() {
  const sent = state.folders.find((f) => f.role === "sent")?.name;
  if (!sent) return Promise.resolve();
  sentIndex.folder = sent;
  sentIndex.loading = invoke("recent_headers", { folder: sent, count: SENT_INDEX_SIZE })
    .then((msgs) => {
      if (sentIndex.folder !== sent) return;
      sentIndex.msgs = adoptJustSent(Array.isArray(msgs) ? msgs : []);
      sentIndex.ready = true; 
      prefetchSentForRows(state.rows.slice(0, 15));
    })
    .catch(() => {});
  return sentIndex.loading;
}

// A message you just sent shows up at once, from the copy we already have. Until the server's
// Sent list includes it, it has a negative uid and carries its own body (_detail).
let justSentSeq = 0;

function showJustSent(d) {
  if (!sentIndex.folder) return;
  d.uid = -(++justSentSeq);
  d.folder = sentIndex.folder;
  const s = { uid: d.uid, from: d.from, to: d.to.join(", "), subject: d.subject, date: d.date, seen: true, flagged: false, size: 0,
    message_id: d.message_id, in_reply_to: [], references: d.references, has_attachments: d.attachments.length > 0, _detail: d, _sentAt: Date.now() };
  sentIndex.msgs.unshift(s);
  const row = state.multi.size <= 1 && state.selected != null ? state.rowOf.get(state.selected) : null;
  if (!row || sentIndex.folder === state.folder || !settings.conversations || state.folder === ALL || !sentFor(row.members).includes(s)) return;
  if ($("conv")) insertConvCard({ folder: sentIndex.folder, summary: s, sent: true }, true);
  else openConversation(row, { keepAnchor: true, noMarkRead: true });
}

/** Merges messages we just sent into a fresh Sent list: once listed, they take on their real uid. */
function adoptJustSent(msgs) {
  for (const s of sentIndex.msgs.filter((m) => m.uid < 0)) {
    const sameMail = (m) => (bareId(m.message_id) && bareId(m.message_id) === bareId(s.message_id))
      // Some servers give the message a new id on the way out.
      || (m.subject === s.subject && m.to === s.to && Math.abs(Date.parse(m.date) - Date.parse(s.date)) < 5000);
    const i = msgs.findIndex(sameMail);
    if (i < 0) {
      if (Date.now() - s._sentAt < 10 * 60_000) msgs.unshift(s);
      continue;
    }
    const d = s._detail;
    const oldKey = `${sentIndex.folder}:${s.uid}`;
    delete s._detail;
    d.uid = msgs[i].uid;
    msgs[i] = Object.assign(s, msgs[i]);
    const key = `${sentIndex.folder}:${s.uid}`;
    remember(key, d);
    for (const c of document.querySelectorAll("#conv .conv-card")) if (c.dataset.key === oldKey) c.dataset.key = key;
  }
  return msgs;
}

/** Sent messages that belong to a conversation (they reply to it, or it replies to them). */
function sentFor(members) {
  const ids = new Set();
  const refs = new Set();
  for (const m of members) {
    if (m.message_id) ids.add(bareId(m.message_id));
    for (const r of [...(m.in_reply_to || []), ...(m.references || [])]) refs.add(bareId(r));
  }
  const out = [];
  for (const s of sentIndex.msgs) {
    const sid = bareId(s.message_id);
    const links = [...(s.in_reply_to || []), ...(s.references || [])].map(bareId);
    if ((sid && refs.has(sid)) || links.some((l) => ids.has(l))) out.push(s);
  }
  return out;
}

/** Replies the conversation points to that aren't in this mailbox or the recent Sent list. */
async function lookupOlderSent(row, items) {
  const known = new Set(items.map((i) => bareId(i.summary.message_id)).filter(Boolean));
  const oldestSent = sentIndex.msgs.length >= SENT_INDEX_SIZE ? Math.min(...sentIndex.msgs.map((m) => Date.parse(m.date) || Infinity)) : null;
  if (oldestSent == null) return []; // the whole Sent mailbox is already in memory
  const missing = new Set();
  for (const m of row.members) for (const r of [...(m.in_reply_to || []), ...(m.references || [])]) {
    const id = bareId(r);
    if (id && !known.has(id)) missing.add(id);
  }
  if (!missing.size || (Date.parse(row.members.at(-1).date) || 0) > oldestSent) return [];
  const key = [...missing].sort().join(" ");
  if (!sentIndex.olderCache.has(key)) {
    sentIndex.olderCache.set(key, invoke("related_messages", { folder: sentIndex.folder, messageIds: [...missing] }).catch(() => []));
  }
  const found = await sentIndex.olderCache.get(key);
  return found.filter((m) => !known.has(bareId(m.message_id)));
}

async function loadDetail(it) {
  if (it.summary._detail) return it.summary._detail;
  const key = `${it.folder}:${it.summary.uid}`;
  let d = state.details.get(key);
  if (d) return d;
  try {
    d = await invoke("get_message", { folder: it.folder, uid: it.summary.uid, messageId: it.summary.message_id || null });
    remember(key, d);
    return d;
  } catch (e) {
    toast(String(e));
    return null;
  }
}

function skeletonLines() {
  const body = el("div", "body-skeleton");
  for (const w of [92, 85, 96, 60]) { const line = el("div"); line.style.width = w + "%"; body.append(line); }
  return body;
}

async function openMessage(uid, opts = {}) {
  state.selected = uid;
  state.multi = new Set([uid]);
  if (!opts.keepAnchor) state.anchor = uid;
  const folder = state.folder;
  markSelectedRow();
  clearTimeout(openMessage.readTimer);
  const key = `${folder}:${uid}`;
  let detail = state.details.get(key);
  if (!detail) {
    // Instant feedback: show what we already know (sender, subject, date) while the body loads.
    const s0 = summary(uid);
    if (s0) renderPlaceholder(s0);
    try {
      detail = await invoke("get_message", { folder, uid, messageId: s0?.message_id || null });
      remember(key, detail);
    } catch (e) {
      if (state.selected === uid) $("reader").replaceChildren(el("div", "empty", String(e)));
      return;
    }
  }
  if (state.selected !== uid || state.folder !== folder) return;
  renderMessage(detail);
  // Mark as read after the body is on screen, so it never delays opening.
  const s = summary(uid);
  if (s && !s.seen && !opts.noMarkRead) {
    if (settings.markRead === "open") setSeen(uid, true);
    else if (settings.markRead === "delay")
      openMessage.readTimer = setTimeout(() => { if (state.selected === uid) setSeen(uid, true); }, 3000);
  }
  prefetchAround(uid);
}

function remember(key, detail) {
  state.details.set(key, detail);
  if (state.details.size > 200) state.details.delete(state.details.keys().next().value);
}

/** Header with a shimmering body: shown for the split second a message is loading. */
function renderPlaceholder(s) {
  const head = el("div", "msg-head");
  const meta = el("div", "msg-meta");
  meta.append(el("div", "from", displayName(s.from)), el("div", "line", "\u00a0"), el("div", "subject", s.subject));
  head.append(avatar(s.from), meta, el("div", "msg-date", longDate(s.date)));
  const body = el("div", "body-skeleton");
  for (const w of [92, 85, 96, 60, 0, 88, 74]) {
    const line = el("div");
    line.style.width = w + "%";
    if (!w) line.style.visibility = "hidden";
    body.append(line);
  }
  $("reader").replaceChildren(head, body);
}

// ---------- prefetch: download likely-next messages in the background ----------

const PREFETCH_SMALL = 600 * 1024;           // fetched together
const PREFETCH_MAX_SIZE = 8 * 1024 * 1024;   // up to this size (long mails with pictures) one by one, after the small ones
const bigPrefetch = { queue: [], busy: false };

/** Asks Rust to download these messages ({ uid, size }) in the background. */
function prefetchBodies(folder, msgs) {
  const small = msgs.filter((m) => m.size < PREFETCH_SMALL).map((m) => m.uid);
  if (small.length) invoke("prefetch", { folder, uids: small }).catch(() => {});
  // Newest request first: what you are looking at now matters more than what you passed by.
  const big = msgs.filter((m) => m.size >= PREFETCH_SMALL && m.size < PREFETCH_MAX_SIZE).slice(0, 4).map((m) => ({ folder, uid: m.uid, acct: state.acct }));
  if (!big.length) return;
  const same = (a, b) => a.uid === b.uid && a.folder === b.folder && a.acct === b.acct;
  bigPrefetch.queue = [...big, ...bigPrefetch.queue.filter((q) => !big.some((b) => same(b, q)))].slice(0, 12);
  runBigPrefetch();
}

async function runBigPrefetch() {
  if (bigPrefetch.busy) return;
  bigPrefetch.busy = true;
  while (bigPrefetch.queue.length) {
    const { folder, uid, acct } = bigPrefetch.queue.shift();
    if (acct !== state.acct || state.details.has(`${folder}:${uid}`)) continue;
    await invoke("prefetch", { folder, uids: [uid] }).catch(() => {});
  }
  bigPrefetch.busy = false;
}

function prefetchUids(folder, uids) {
  const p = state.pages.get(folder);
  if (!p) return;
  const want = uids.filter((u) => !state.details.has(`${folder}:${u}`)).map((u) => p.messages.find((x) => x.uid === u)).filter(Boolean);
  // Rust keeps the parsed bodies; get_message then answers from memory.
  prefetchBodies(folder, want);
}

function prefetchAround(uid) {
  const i = state.rows.findIndex((r) => r.uid === uid);
  if (i < 0) return;
  const near = [i + 1, i + 2, i - 1, i + 3].map((j) => state.rows[j]).filter(Boolean);
  prefetchUids(state.folder, near.map((r) => r.uid));
  prefetchSentForRows(near);
}

function prefetchTop(folder) {
  const p = state.pages.get(folder);
  if (p) prefetchUids(folder, p.messages.slice(0, 15).map((m) => m.uid));
  if (folder === state.folder) prefetchSentForRows(state.rows.slice(0, 15));
}

/** Downloads Sent messages (your replies) in the background so conversations open with them ready. */
function prefetchSentBodies(summaries) {
  if (!sentIndex.folder) return;
  const want = summaries.filter((s) => s.uid > 0 && !state.details.has(`${sentIndex.folder}:${s.uid}`));
  // Rust skips what it already holds, so repeating this costs nothing.
  prefetchBodies(sentIndex.folder, want.slice(0, 20));
}

/** Your replies in the conversations of these list rows, fetched ahead of opening them. */
function prefetchSentForRows(rows) {
  if (!settings.conversations || !sentIndex.ready || !sentIndex.folder || sentIndex.folder === state.folder) return;
  const out = [];
  for (const r of rows) if (r.members?.length) out.push(...sentFor(r.members));
  prefetchSentBodies(out);
}

function renderMessage(m) {
  state.current = m;
  const head = el("div", "msg-head");
  const meta = el("div", "msg-meta");
  meta.append(el("div", "from", displayName(m.from)));
  meta.append(el("div", "line", "To: " + m.to.join(", ")));
  if (m.cc.length) meta.append(el("div", "line", "Cc: " + m.cc.join(", ")));
  meta.append(el("div", "subject", m.subject));
  head.append(avatar(m.from), meta, el("div", "msg-date", longDate(m.date)));
  $("reader").replaceChildren(head, ...messageParts(m, () => renderMessage(m), false));
  const qr = quickReplies(m);
  if (qr) $("reader").append(qr);
}

/** Whether remote pictures may load for this message. */
function remoteAllowed(m) {
  const sender = emailOf(m.from);
  return !!settings.loadRemoteImages || (!!sender && (settings.imageSenders || []).includes(sender)) || state.allowImagesFor === `${m.folder}:${m.uid}`;
}

/** Attachments, notices and the sandboxed body of one message. */
function messageParts(m, rerender, autoHeight) {
  const parts = [];
  if (m.attachments.length) parts.push(attachmentStrip(m));

  if (m.calendar && !isDraftsFolder(m.folder)) parts.unshift(inviteCard(m));
  if (typeof smartCards === "function" && !isDraftsFolder(m.folder)) { try { parts.unshift(...smartCards(m)); } catch (e) { console.warn(e); } }
  if (m.unsubscribe && !isDraftsFolder(m.folder)) parts.push(unsubscribeBar(m));
  if (isDraftsFolder(m.folder)) {
    const bar = el("div", "image-bar");
    const btn = el("button", "btn primary small-btn", "Edit Draft");
    btn.addEventListener("click", () => editDraft(m));
    bar.append(el("span", null, "This message is a draft."), btn);
    parts.push(bar);
  }

  const cleaned = m.html && settings.blockTrackers ? stripTrackers(m.html) : { html: m.html, count: 0 };
  const hasRemote = !!cleaned.html && REMOTE_RE.test(cleaned.html);
  const sender = emailOf(m.from);
  const allowRemote = remoteAllowed(m);
  if (hasRemote && !allowRemote) {
    const bar = el("div", "image-bar");
    const note = [];
    if (hasRemote && !allowRemote) note.push("Remote images are hidden to protect your privacy.");
    bar.append(el("span", null, note.join(" ")));
    if (hasRemote && !allowRemote) {
      const once = el("button", "link-btn", "Load images");
      once.addEventListener("click", () => { state.allowImagesFor = `${m.folder}:${m.uid}`; rerender(); });
      const always = el("button", "link-btn", "Always from this sender");
      always.title = sender;
      always.addEventListener("click", () => {
        settings.imageSenders = [...new Set([...(settings.imageSenders || []), sender])];
        saveSettings();
        rerender();
      });
      const btns = el("span", "image-bar-actions");
      btns.append(once);
      if (sender) btns.append(always);
      bar.append(btns);
    }
    parts.push(bar);
  }

  const frame = el("iframe", "body-frame" + (autoHeight ? " auto" : ""));
  // No scripts can run inside; same-origin only so we can route link clicks to the browser.
  frame.setAttribute("sandbox", "allow-same-origin");
  // A second CSP inside the frame blocks remote images/fonts until the user allows them.
  const csp = allowRemote ? "" : `<meta http-equiv="Content-Security-Policy" content="img-src data:; font-src data:; media-src data:">`;
  const base = `${csp}<style>body{font-family:"Segoe UI",system-ui,sans-serif;font-size:${Number(settings.fontSize)}px;line-height:1.5;color:#1d1d1f;margin:${autoHeight ? "4px 4px 12px" : "20px 24px"};word-wrap:break-word}img{max-width:100%;height:auto}pre{white-space:pre-wrap;font:inherit}blockquote{border-left:3px solid #c7c7cc;margin:0;padding-left:12px;color:#555}a{color:#0071e3}</style>`;
  const body = cleaned.html ?? `<pre>${linkify(escapeHtml(m.text || ""))}</pre>`;
  frame.srcdoc = `<!DOCTYPE html><html><head><meta charset="utf-8">${base}</head><body>${body}</body></html>`;
  // Set up as soon as the text is there. The "load" event waits for every remote picture, which
  // kept long messages squeezed into a small box (or links dead) until the slowest one arrived.
  let ready = false;
  const setUp = () => {
    if (ready) return;
    ready = true;
    const onLink = (ev) => {
      const a = ev.target.closest?.("a[href]");
      if (!a) return;
      ev.preventDefault();
      const href = a.getAttribute("href");
      if (/^mailto:/i.test(href)) openCompose({ to: href.slice(7).split("?")[0] });
      else if (/^https?:/i.test(href)) openExternal(href);
    };
    // Capture phase so nothing inside the mail can swallow or redirect the click.
    frame.contentDocument?.addEventListener("click", onLink, true);
    // Middle click opens a link too; right click (also an "auxclick") only shows the menu.
    frame.contentDocument?.addEventListener("auxclick", (ev) => { if (ev.button === 1) onLink(ev); else ev.preventDefault(); }, true);
    frame.contentDocument?.addEventListener("contextmenu", (ev) => bodyContextMenu(ev, frame), true);
    // Clicks, scrolling and keys inside the message never reach the app's own document, so the
    // link menu has to be closed from here too.
    frame.contentDocument?.addEventListener("mousedown", () => closeMenus(), true);
    frame.contentDocument?.addEventListener("scroll", () => closeMenus(), true);
    frame.contentDocument?.addEventListener("wheel", () => closeMenus(), { passive: true });
    frame.contentDocument?.addEventListener("keydown", (ev) => { if (ev.key === "Escape") closeMenus(); }, true);
    // Switching to another window while the message has focus (a click on the menu itself keeps the app focused).
    frame.contentWindow?.addEventListener("blur", () => setTimeout(() => { if (!document.hasFocus()) closeMenus(); }, 0));
    if (typeof attachSmartSelection === "function") attachSmartSelection(frame, m);
    if (autoHeight) {
      const fit = () => {
        const doc = frame.contentDocument;
        if (doc?.documentElement) frame.style.height = Math.max(60, doc.documentElement.scrollHeight) + "px";
      };
      fit();
      for (const img of frame.contentDocument?.images || []) img.addEventListener("load", fit);
      frame.addEventListener("load", fit);
      setTimeout(fit, 300);
    }
  };
  const watch = () => {
    if (ready || !frame.isConnected) return;
    const doc = frame.contentDocument;
    if (doc?.URL === "about:srcdoc" && doc.readyState !== "loading") setUp();
    else setTimeout(watch, 8);
  };
  setTimeout(watch, 0);
  frame.addEventListener("load", setUp);
  parts.push(frame);
  return parts;
}

// Images that only exist to report that you opened the mail: invisible pixels and known tracking hosts.
const TRACKER_RE = /(\/open(ed)?(\.gif|\.png|\.aspx|\?|\/)|\/track(ing)?\/(open|o)\b|\/wf\/open|pixel(\.gif|\.png|\?|\/)|beacon|\/e\/o\/|\/o\.gif|list-manage\.com\/track|mailtrack\.io|mandrillapp\.com\/track|sendgrid\.net\/wf|hubspotemail\.net|hs-analytics|mixpanel\.com\/track|google-analytics\.com|doubleclick\.net|mailchimp\.com\/track|exacttarget\.com\/open|rs6\.net\/on\.jsp|emltrk\.com|bananatag|yesware|getnotify|streak\.com|mixmax\.com\/api\/track|superhuman\.com\/.*\/track|cirrusinsight|readnotify|pointofmail|spypig|didtheyreadit)/i;

function stripTrackers(html) {
  const doc = new DOMParser().parseFromString(html, "text/html");
  let count = 0;
  for (const img of [...doc.querySelectorAll("img")]) {
    const src = img.getAttribute("src") || "";
    if (!/^(https?:)?\/\//i.test(src)) continue;
    const w = parseInt(img.getAttribute("width") || img.style.width || "", 10);
    const h = parseInt(img.getAttribute("height") || img.style.height || "", 10);
    const tiny = (w <= 2 && h <= 2) || (w <= 1 || h <= 1);
    const hidden = /display\s*:\s*none|visibility\s*:\s*hidden|opacity\s*:\s*0(?![.\d])/i.test(img.getAttribute("style") || "");
    if (tiny || hidden || TRACKER_RE.test(src)) { img.remove(); count++; }
  }
  if (!count) return { html, count };
  return { html: doc.head.innerHTML + doc.body.innerHTML, count };
}

const REMOTE_RE = /(src|background|srcset)\s*=\s*["']?\s*(https?:)?\/\/|url\(\s*["']?\s*(https?:)?\/\//i;

function linkify(html) {
  return html.replace(/\bhttps?:\/\/[^\s<]+/g, (u) => `<a href="${u}">${u}</a>`);
}

// ---------- actions ----------

function folderRole(name) {
  return state.folders.find((f) => f.name === name)?.role || (name === "INBOX" || name === ALL ? "inbox" : "other");
}
function niceName(name) { return NICE_NAMES[name] || name.replace(/^\[(Gmail|Google Mail)\]\//, ""); }

/** Take messages out of the list right away, then do the work on the server (put them back if it fails). */
async function removeMessages(uids, cmd, extra, doneText) {
  const folder = state.folder;
  const p = state.pages.get(folder);
  if (!p || !uids.length) return;
  const gone = new Set(uids);
  const firstIdx = Math.max(0, state.rows.findIndex((r) => r.members.some((m) => gone.has(m.uid))));
  const before = p.messages, beforeTotal = p.total, beforeResults = state.search.results;
  p.messages = p.messages.filter((m) => !gone.has(m.uid));
  p.total -= before.length - p.messages.length;
  if (state.search.results) state.search.results = state.search.results.filter((m) => !gone.has(m.uid));
  for (const u of uids) state.details.delete(`${folder}:${u}`);
  state.multi.clear();
  renderList();
  renderFolders();
  const next = state.rows[Math.min(firstIdx, state.rows.length - 1)];
  if (next) openRow(next.uid, { noMarkRead: uids.length > 1 }); else { state.selected = null; showEmptyReader(); }
  try {
    await invoke(cmd, { folder, uids, ...extra });
    toast(doneText);
  } catch (e) {
    p.messages = before; p.total = beforeTotal;
    if (beforeResults) state.search.results = beforeResults;
    if (state.folder === folder) renderList();
    renderFolders();
    toast(String(e));
  }
  if (folder === "INBOX") reportUnread();
}

function countText(n) { return n === 1 ? "1 message" : `${n} messages`; }

async function deleteSelected(uids = selectedUids()) {
  if (!uids.length) return;
  const inTrash = folderRole(state.folder) === "trash";
  const what = uids.length > 1 ? `these ${uids.length} messages` : "this message";
  if (inTrash) {
    if (!(await askConfirm(`Delete ${what} permanently?`, "They will be removed from iCloud for good. This can't be undone.", "Delete"))) return;
  } else if (settings.confirmDelete && !(await askConfirm(`Delete ${what}?`, "They will be moved to Trash.", "Delete"))) return;
  removeMessages(uids, "delete_messages", {}, inTrash ? `Deleted ${countText(uids.length)}` : `Moved ${countText(uids.length)} to Trash`);
}

function moveSelected(dest, uids = selectedUids()) {
  if (!uids.length || dest === state.folder) return;
  removeMessages(uids, "move_messages", { dest }, `Moved ${countText(uids.length)} to ${niceName(dest)}`);
}

function moveItems(uids) {
  return state.folders
    .filter((f) => f.selectable && f.name !== state.folder)
    .map((f) => ({ label: niceName(f.name), icon: ICONS[f.role] || ICONS.other, action: () => moveSelected(f.name, uids) }));
}

async function emptyTrash(name = state.folder) {
  const p = state.pages.get(name);
  const n = p?.total;
  const body = (n ? `All ${countText(n)} in Trash` : "Everything in Trash") + " will be removed from iCloud for good. This can't be undone.";
  if (!(await askConfirm("Empty Trash?", body, "Empty Trash"))) return;
  const before = p && { messages: p.messages, total: p.total };
  if (p) { p.messages = []; p.total = 0; }
  if (state.folder === name) { state.selected = null; state.multi.clear(); renderList(); showEmptyReader(); }
  try {
    await invoke("empty_trash");
    toast("Trash emptied");
  } catch (e) {
    if (p && before) { p.messages = before.messages; p.total = before.total; }
    if (state.folder === name) renderList();
    toast(String(e));
  }
  loadFolder(name);
}

function setFlagFor(uids, flag, on) {
  const folder = state.folder;
  const list = uids.map(summary).filter((s) => s && s[flag] !== on);
  if (!list.length) return;
  if (flag === "seen") clearTimeout(openMessage.readTimer);
  for (const s of list) s[flag] = on;
  refreshRows(list.map((s) => s.uid));
  renderFolders();
  if (state.multi.size > 1) renderBulkPane();
  if (folder === "INBOX") reportUnread();
  invoke("set_flags", { folder, uids: list.map((s) => s.uid), flag, on }).catch((e) => {
    for (const s of list) s[flag] = !on;
    if (state.folder === folder) renderList();
    renderFolders();
    toast(String(e));
  });
}

function setSeen(uid, seen) { setFlagFor([uid], "seen", seen); }

function toggleRead() {
  const sums = selectedUids().map(summary).filter(Boolean);
  if (sums.length) setFlagFor(sums.map((s) => s.uid), "seen", sums.some((s) => !s.seen));
}

function updateReadButton() {}

// ---------- in-app confirm dialog ----------

function askConfirm(title, body, okLabel) {
  return new Promise((resolve) => {
    const dlg = $("confirm");
    $("confirm-title").textContent = title;
    $("confirm-body").textContent = body;
    $("confirm-ok").textContent = okLabel;
    rememberFocus();
    dlg.classList.remove("hidden");
    $("confirm-ok").focus();
    const done = (v) => {
      dlg.classList.add("hidden");
      restoreFocus();
      $("confirm-ok").onclick = $("confirm-cancel").onclick = dlg.onkeydown = dlg.onclick = null;
      resolve(v);
    };
    $("confirm-ok").onclick = () => done(true);
    $("confirm-cancel").onclick = () => done(false);
    dlg.onclick = (ev) => { if (ev.target === dlg) done(false); };
    dlg.onkeydown = (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); done(false); } };
  });
}

// ---------- context menu ----------

function closeMenus() { document.querySelectorAll(".ctx-menu").forEach((m) => m.remove()); }

/** items: { label, action, danger, icon, submenu: items[] } or { sep: true } */
const ICON_LINK_OPEN = '<path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>';
const ICON_COPY = '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3"/>';
const ICON_MAIL = '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3 7 9 6 9-6"/>';
function copyText(t, what = "Copied") {
  navigator.clipboard?.writeText(t).then(() => toast(what), () => toast("Couldn't copy"));
}
// Right-click inside a message body: a small menu instead of WebView2's own (and never opening the link).
function bodyContextMenu(ev, frame) {
  ev.preventDefault();
  ev.stopPropagation();
  const doc = frame.contentDocument;
  const fr = frame.getBoundingClientRect();
  const x = fr.left + ev.clientX, y = fr.top + ev.clientY;
  const a = ev.target.closest?.("a[href]");
  const sel = doc?.getSelection();
  const text = sel && !sel.isCollapsed ? sel.toString() : "";
  const items = [];
  if (a) {
    const href = a.getAttribute("href") || "";
    if (/^mailto:/i.test(href)) {
      const addr = decodeURIComponent(href.slice(7).split("?")[0]);
      items.push({ label: "New Message", icon: ICON_MAIL, action: () => openCompose({ to: addr }) });
      items.push({ label: "Copy Email Address", icon: ICON_COPY, action: () => copyText(addr, "Address copied") });
    } else if (/^https?:/i.test(href)) {
      items.push({ label: "Open Link", icon: ICON_LINK_OPEN, action: () => openExternal(href) });
      items.push({ label: "Copy Link", icon: ICON_COPY, action: () => copyText(href, "Link copied") });
    }
  }
  if (text.trim()) {
    if (items.length) items.push({ sep: true });
    items.push({ label: "Copy", icon: ICON_COPY, action: () => copyText(text) });
  }
  if (items.length) showMenu(items, x, y);
}

function showMenu(items, x, y, parent = null) {
  if (!parent) closeMenus();
  const menu = el("div", "ctx-menu");
  menu.setAttribute("role", "menu");
  for (const it of items) {
    if (it.sep) { menu.append(el("div", "ctx-sep")); continue; }
    const b = el("button", "ctx-item" + (it.danger ? " danger" : "") + (it.submenu ? " has-sub" : ""));
    b.type = "button";
    b.innerHTML = it.icon ? `<svg viewBox="0 0 24 24">${it.icon}</svg>` : "<span class='ctx-icon'></span>";
    b.append(el("span", "ctx-label", it.label));
    if (it.submenu) {
      b.append(el("span", "ctx-arrow", "›"));
      const open = () => {
        menu.querySelectorAll(".ctx-item.open").forEach((o) => o.classList.remove("open"));
        document.querySelectorAll(".ctx-menu.sub").forEach((m) => m.remove());
        b.classList.add("open");
        const r = b.getBoundingClientRect();
        showMenu(it.submenu, r.right + 2, r.top - 5, menu);
      };
      b.addEventListener("mouseenter", open);
      b.addEventListener("click", open);
    } else {
      b.addEventListener("mouseenter", () => {
        if (!parent) document.querySelectorAll(".ctx-menu.sub").forEach((m) => m.remove());
        menu.querySelectorAll(".ctx-item.open").forEach((o) => o.classList.remove("open"));
      });
      b.addEventListener("click", () => { closeMenus(); it.action(); });
    }
    menu.append(b);
  }
  if (parent) menu.classList.add("sub");
  if (!items.length) menu.append(el("div", "ctx-empty", "No other mailboxes"));
  document.body.append(menu);
  const r = menu.getBoundingClientRect();
  if (x + r.width > innerWidth - 4) x = parent ? parent.getBoundingClientRect().left - r.width - 2 : innerWidth - r.width - 4;
  if (y + r.height > innerHeight - 4) y = Math.max(4, innerHeight - r.height - 4);
  menu.style.left = `${Math.max(4, x)}px`;
  menu.style.top = `${y}px`;
  return menu;
}

document.addEventListener("mousedown", (ev) => { if (!ev.target.closest(".ctx-menu")) closeMenus(); }, true);
window.addEventListener("blur", closeMenus);
window.addEventListener("resize", closeMenus);
$("list").addEventListener("scroll", closeMenus, { passive: true });

// No browser menu (Back, Refresh…) outside text fields
document.addEventListener("contextmenu", (ev) => {
  if (!ev.target.closest("input, textarea, [contenteditable=true], .ctx-menu")) ev.preventDefault();
});

$("list").addEventListener("contextmenu", (ev) => {
  const row = ev.target.closest(".row");
  if (!row) return;
  ev.preventDefault();
  const uid = Number(row.dataset.uid);
  if (!state.multi.has(uid)) openRow(uid, { noMarkRead: true });
  const uids = selectedUids();
  const sums = uids.map(summary).filter(Boolean);
  const anyUnread = sums.some((s) => !s.seen);
  const anyUnflagged = sums.some((s) => !s.flagged);
  const inTrash = folderRole(state.folder) === "trash";
  const items = [];
  if (state.multi.size <= 1) {
    items.push(
      { label: "Reply", icon: '<path d="M10 6 4 12l6 6M4 12h10a6 6 0 0 1 6 6"/>', action: () => whenLoaded(uid, () => reply(false)) },
      { label: "Reply All", icon: '<path d="M12 6 6 12l6 6M8 6 2 12l6 6M6 12h8a6 6 0 0 1 6 6"/>', action: () => whenLoaded(uid, () => reply(true)) },
      { label: "Forward", icon: '<path d="M14 6l6 6-6 6M20 12H10a6 6 0 0 0-6 6"/>', action: () => whenLoaded(uid, forward) },
      { label: "Print…", icon: ICON_PRINT, action: () => whenLoaded(uid, printMessage) },
      { label: "Save as", icon: ICON_SAVE, submenu: [
        { label: "PDF", icon: ICON_PDF, action: () => whenLoaded(uid, saveMessagePdf) },
        { label: ".eml (original message)", icon: ICON_SAVE, action: () => whenLoaded(uid, saveMessageEml) },
      ] },
      { sep: true },
    );
  }
  items.push(
    { label: anyUnread ? "Mark as Read" : "Mark as Unread", icon: anyUnread ? '<circle cx="12" cy="12" r="5"/>' : '<circle cx="12" cy="12" r="5" fill="currentColor"/>', action: () => setFlagFor(uids, "seen", anyUnread) },
    { label: anyUnflagged ? "Flag" : "Unflag", icon: '<path d="M6 21V4M6 4h11l-2 4 2 4H6"/>', action: () => setFlagFor(uids, "flagged", anyUnflagged) },
    ...(state.folder === ALL ? [] : [folderRole(state.folder) === "junk"
      ? { label: "Not Junk", icon: ICON_JUNK, action: () => notJunk(uids) }
      : { label: "Move to Junk", icon: ICON_JUNK, action: () => moveToJunk(uids) }]),
    ...(state.multi.size <= 1 ? [isPinnedRow(state.rowOf.get(uid))
      ? { label: "Unpin", icon: ICON_PIN, action: () => setRowPinned(state.rowOf.get(uid), false) }
      : { label: "Pin to Top", icon: ICON_PIN, action: () => setRowPinned(state.rowOf.get(uid), true) }] : []),
    ...(state.multi.size <= 1 ? [isMutedRow(state.rowOf.get(uid))
      ? { label: "Unmute Conversation", icon: ICON_BELL, action: () => setRowMuted(state.rowOf.get(uid), false) }
      : { label: "Mute Conversation", icon: ICON_MUTE, action: () => setRowMuted(state.rowOf.get(uid), true) }] : []),
    folderRole(state.folder) === "snoozed"
      ? { label: "Unsnooze Now", icon: ICONS.snoozed, action: () => unsnoozeUids(uids) }
      : { label: "Snooze", icon: ICONS.snoozed, submenu: snoozeItems(uids) },
    { sep: true },
    ...(state.folder === ALL ? [] : [{ label: "Move to", icon: ICONS.other, submenu: moveItems(uids) }]),
    ...(state.multi.size <= 1 && sums[0] ? senderItems(sums[0]) : []),
    { sep: true },
    { label: inTrash ? "Delete Permanently" : "Delete", danger: true, icon: '<path d="M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13"/>', action: () => deleteSelected(uids) },
  );
  if (inTrash) items.push({ sep: true }, { label: "Empty Trash", danger: true, action: () => emptyTrash() });
  showMenu(items, ev.clientX, ev.clientY);
});

/** Run fn once the message's body is open in the reader (reply/forward need it). */
async function whenLoaded(uid, fn) {
  const row = state.rowOf.get(uid);
  const latest = row ? row.members[0] : summary(uid);
  if (!latest) return;
  const d = await loadDetail({ folder: state.folder, summary: latest });
  if (d) { state.current = d; fn(); }
}

// ---------- drag and drop onto mailboxes ----------

let drag = null;
$("list").addEventListener("dragstart", (ev) => {
  const row = ev.target.closest(".row");
  if (!row) return;
  const uid = Number(row.dataset.uid);
  if (!state.multi.has(uid)) openRow(uid, { noMarkRead: true });
  const uids = selectedUids();
  drag = { folder: state.folder, uids };
  ev.dataTransfer.effectAllowed = "move";
  ev.dataTransfer.setData("text/plain", "");
  const ghost = $("drag-ghost");
  ghost.querySelector("span").textContent = uids.length > 1 ? countText(uids.length) : (summary(uid)?.subject || "(no subject)");
  ghost.querySelector("b").textContent = uids.length > 1 ? String(uids.length) : "";
  ghost.querySelector("b").classList.toggle("hidden", uids.length < 2);
  ev.dataTransfer.setDragImage(ghost, 14, 14);
  document.body.classList.add("dragging");
});
$("list").addEventListener("dragend", () => {
  drag = null;
  document.body.classList.remove("dragging");
  document.querySelectorAll(".folder.drop-target").forEach((f) => f.classList.remove("drop-target"));
});
const foldersNav = $("folders");
foldersNav.addEventListener("dragover", (ev) => {
  const f = ev.target.closest(".folder");
  if (!drag || !f || f.dataset.folder === drag.folder) return;
  ev.preventDefault();
  ev.dataTransfer.dropEffect = "move";
  foldersNav.querySelectorAll(".folder.drop-target").forEach((o) => o !== f && o.classList.remove("drop-target"));
  f.classList.add("drop-target");
});
foldersNav.addEventListener("dragleave", (ev) => {
  const f = ev.target.closest(".folder");
  if (f && !f.contains(ev.relatedTarget)) f.classList.remove("drop-target");
});
foldersNav.addEventListener("drop", (ev) => {
  const f = ev.target.closest(".folder");
  if (!drag || !f) return;
  ev.preventDefault();
  f.classList.remove("drop-target");
  const { folder, uids } = drag;
  if (folder === state.folder) moveSelected(f.dataset.folder, uids);
});

function textToHtml(t) {
  return escapeHtml(t || "").replace(/\r?\n/g, "<br>");
}

/** The signature for a From address: its own one if set, else the default. */
function signatureFor(addr) {
  const own = (settings.signatures || {})[(addr || "").toLowerCase()];
  return (own && own.trim() ? own : settings.signature || "").trim();
}

/** A placeholder that applySignature() fills for the chosen From address. */
function signatureBlock() {
  return `<div class="signature" data-auto="1"></div>`;
}

/** Puts the signature of the current From address into the message (and swaps it when From changes). */
function applySignature() {
  const box = editor.querySelector(".signature[data-auto]");
  if (!box) return;
  const sig = signatureFor($("c-from").value || composeCtx.account || state.account?.email);
  box.innerHTML = sig ? `<div><br></div>${textToHtml(sig)}` : "";
}

function quote(m) {
  if (!settings.quoteReplies) return "";
  return `<div><br></div><div>On ${escapeHtml(longDate(m.date))}, ${escapeHtml(m.from)} wrote:</div>` +
    quotedBody(m);
}

function reply(all) {
  const m = state.current;
  if (!m) return;
  const mine = myAddresses();
  const seen = new Set(mine);
  const pick = (list) => list.filter((a) => { const e = emailOf(a); if (!e || seen.has(e)) return false; seen.add(e); return true; });
  const to = pick([m.reply_to || m.from]);
  const cc = all ? pick([...m.to, ...m.cc]) : [];
  openCompose({
    title: all ? "Reply All" : "Reply",
    to: to.join(", "),
    cc: cc.join(", "),
    subject: /^re:/i.test(m.subject) ? m.subject : "Re: " + m.subject,
    html: "<div><br></div>" + signatureBlock() + quote(m),
    inReplyTo: m.message_id || null,
    references: [...m.references, m.message_id].filter(Boolean),
    ...fromFor(m),
  });
}

function forward() {
  const m = state.current;
  if (!m) return;
  const head = `From: ${m.from}\nDate: ${longDate(m.date)}\nSubject: ${m.subject}\nTo: ${m.to.join(", ")}`;
  openCompose({
    title: "Forward",
    ...fromFor(m),
    attachSource: m.attachments.length ? { folder: m.folder, uid: m.uid, list: m.attachments } : null,
    subject: /^fwd?:/i.test(m.subject) ? m.subject : "Fwd: " + m.subject,
    html: "<div><br></div>" + signatureBlock() +
      `<div><br></div><div>---------- Forwarded message ----------</div><div>${textToHtml(head)}</div><div><br></div>` +
      quotedBody(m),
  });
}

/** Opens a message from the Drafts mailbox for editing. */
function editDraft(m) {
  openCompose({
    title: "Draft",
    to: m.to.join(", "),
    cc: m.cc.join(", "),
    subject: m.subject === "(no subject)" ? "" : m.subject,
    html: m.html ? editorHtml(m.html, !!settings.loadRemoteImages) : textToHtml(m.text),
    draftId: m.message_id || null,
    savedOnServer: true,
    from: emailOf(m.from),
    attachSource: m.attachments.length ? { folder: m.folder, uid: m.uid, list: m.attachments } : null,
  });
}

function isDraftsFolder(name) {
  return state.folders.some((f) => f.name === name && f.role === "drafts") || name === "Drafts";
}

document.querySelector(".reader-toolbar").addEventListener("click", (ev) => {
  const a = ev.target.closest("[data-action]")?.dataset.action;
  if (a === "delete") deleteSelected();
  else if (a === "junk") { if (folderRole(state.folder) === "junk") notJunk(selectedUids()); else moveToJunk(selectedUids()); }
  else if (a === "move") {
    const r = ev.target.closest("[data-action]").getBoundingClientRect();
    showMenu(moveItems(selectedUids()), r.left, r.bottom + 4);
  }
  else if (a === "reply") reply(false);
  else if (a === "replyAll") reply(true);
  else if (a === "forward") forward();
  else if (a === "more") {
    const r = ev.target.closest("[data-action]").getBoundingClientRect();
    showMenu(messageMoreItems(), r.right - 200, r.bottom + 4);
  }
});

// ---------- print, Save as PDF, Save as .eml ----------

const ICON_PRINT = '<path d="M7 9V4h10v5M7 17H5a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-2M7 14h10v6H7z"/>';
const ICON_PDF = '<path d="M7 3h7l5 5v13H7zM14 3v5h5M10 16h6M10 12h6"/>';
const ICON_SAVE = '<path d="M12 4v11M7.5 10.5 12 15l4.5-4.5M5 19h14"/>';

function messageMoreItems() {
  const has = !!state.current;
  if (!has) return [];
  return [
    { label: "Print…", icon: ICON_PRINT, action: printMessage },
    { label: "Save as PDF", icon: ICON_PDF, action: saveMessagePdf },
    { label: "Save as .eml", icon: ICON_SAVE, action: saveMessageEml },
  ];
}

/** Builds the print layout of the open message: a header and its body (styles kept apart in a shadow root). */
function buildPrintLayout(m) {
  const root = $("print-root");
  root.replaceChildren();
  const head = el("div", "print-head");
  head.append(el("h1", null, m.subject || "(no subject)"));
  const rows = [["From", m.from], ["To", m.to.join(", ")], ...(m.cc.length ? [["Cc", m.cc.join(", ")]] : []), ["Date", longDate(m.date)]];
  if (m.attachments.length) rows.push(["Attachments", m.attachments.map((a) => a.filename).join(", ")]);
  const dl = el("dl");
  for (const [k, v] of rows) dl.append(el("dt", null, k), el("dd", null, v));
  head.append(dl);
  const body = el("div", "print-body");
  const shadow = body.attachShadow({ mode: "open" });
  const allowRemote = remoteAllowed(m);
  let html = m.html && settings.blockTrackers ? stripTrackers(m.html).html : m.html;
  if (html && !allowRemote) {
    const doc = new DOMParser().parseFromString(html, "text/html");
    doc.querySelectorAll("img").forEach((img) => { if (/^(https?:)?\/\//i.test(img.getAttribute("src") || "")) img.remove(); });
    html = doc.body.innerHTML;
  }
  shadow.innerHTML = `<style>:host{display:block;font:14px/1.5 "Segoe UI",system-ui,sans-serif;color:#000}img{max-width:100%;height:auto}pre{white-space:pre-wrap;font:inherit}table{max-width:100%}blockquote{border-left:3px solid #bbb;margin:0;padding-left:12px;color:#444}</style>` +
    (html ?? `<pre>${escapeHtml(m.text || "")}</pre>`);
  root.append(head, body);
}

function clearPrintLayout() { $("print-root").replaceChildren(); }

function printMessage() {
  const m = state.current;
  if (!m) return;
  buildPrintLayout(m);
  addEventListener("afterprint", clearPrintLayout, { once: true });
  // Let images inside the layout load before the print preview takes its snapshot.
  setTimeout(() => print(), 150);
}

async function saveMessagePdf() {
  const m = state.current;
  if (!m) return;
  buildPrintLayout(m);
  toast("Saving PDF…", 10000);
  try {
    await new Promise((r) => setTimeout(r, 150));
    const path = await rawInvoke("save_pdf", { subject: m.subject || "Message" });
    toast.timer && clearTimeout(toast.timer); $("toast").classList.add("hidden");
    actionToast(`Saved ${path.split(/[\\/]/).pop()} to Downloads`, "Show in folder", 6000, () => { hideActionToast(); invoke("reveal_saved", { path }).catch((e) => toast(String(e))); });
  } catch (e) {
    toast(String(e), 5000);
  } finally {
    clearPrintLayout();
  }
}

async function saveMessageEml() {
  const m = state.current;
  if (!m) return;
  try {
    const path = await invoke("save_eml", { folder: m.folder, uid: m.uid, subject: m.subject || "Message" });
    actionToast(`Saved ${path.split(/[\\/]/).pop()} to Downloads`, "Show in folder", 6000, () => { hideActionToast(); invoke("reveal_saved", { path }).catch((e) => toast(String(e))); });
  } catch (e) {
    toast(String(e), 5000);
  }
}

$("btn-refresh").addEventListener("click", () => checkMail());
$("btn-empty-trash").addEventListener("click", () => emptyTrash());
$("btn-compose").addEventListener("click", () => openCompose({ html: "<div><br></div>" + signatureBlock() }));
document.addEventListener("click", (ev) => {
  const a = ev.target.closest("a[data-external]");
  if (a) { ev.preventDefault(); openExternal(a.href); }
});

// ---------- compose ----------

let composeCtx = {};
let autosaveTimer = null;
const editor = $("c-editor");
document.execCommand("styleWithCSS", false, true);

function newDraftId() {
  return `<${crypto.randomUUID()}@halcyon.mail>`;
}

function openCompose(opts) {
  composeCtx = { draftId: opts.draftId || newDraftId(), dirty: false, ...opts };
  // Replies, forwards and drafts go out from the account the message belongs to.
  composeCtx.account = opts.account || ((opts.inReplyTo || opts.attachSource || opts.draftId) && state.current?._acct) || state.acct;
  $("compose-title").textContent = opts.title || "New Message";
  $("c-to").value = opts.to || "";
  $("c-cc").value = opts.cc || "";
  $("c-bcc").value = opts.bcc || "";
  $("c-subject").value = opts.subject || "";
  editor.innerHTML = opts.html || "<div><br></div>";
  $("bcc-row").classList.toggle("hidden", !opts.bcc);
  $("compose-error").classList.add("hidden");
  $("link-row").classList.add("hidden");
  rememberFocus();
  $("compose").classList.remove("hidden");
  rawInvoke("set_ui_busy", { busy: true }).catch(() => {});
  composeCtx.attachments = opts.attachments ? opts.attachments.slice() : [];
  renderComposeAttachments();
  if (opts.attachSource && !opts.attachments) loadSourceAttachments(opts.attachSource);
  renderFromPicker(opts.from || opts.fromChoice || "", opts.fromExtra || []);
  applySignature();
  if (opts.to) {
    editor.focus();
    placeCaretAtStart(editor);
  } else {
    $("c-to").focus();
  }
  clearInterval(autosaveTimer);
  autosaveTimer = setInterval(() => { if (composeCtx.dirty) saveDraft(true); }, 20_000);
  updateFollowUpButton();
}

function placeCaretAtStart(elm) {
  const r = document.createRange();
  r.setStart(elm, 0);
  r.collapse(true);
  const sel = getSelection();
  sel.removeAllRanges();
  sel.addRange(r);
}

function hasContent() {
  return $("c-to").value.trim() || $("c-subject").value.trim() || editor.innerText.trim();
}

function collectMessage() {
  return {
    to: [$("c-to").value],
    cc: [$("c-cc").value],
    bcc: [$("c-bcc").value],
    subject: $("c-subject").value,
    body: editor.innerText,
    html: releaseRemote(editor.innerHTML),
    in_reply_to: composeCtx.inReplyTo || null,
    references: composeCtx.references || [],
    from_name: settings.fromName || null,
    from_email: $("c-from").value || settings.fromEmail || null,
    draft_id: composeCtx.draftId,
    follow_up_days: composeCtx.followUp || null,
    attachments: (composeCtx.attachments || []).filter((a) => a.data).map(({ filename, content_type, data }) => ({ filename, content_type, data })),
  };
}

async function saveDraft(quiet) {
  const message = collectMessage();
  composeCtx.dirty = false;
  try {
    await invoke("save_draft", { message });
    composeCtx.savedOnServer = true;
    const drafts = state.folders.find((f) => f.role === "drafts")?.name || "Drafts";
    if (state.folder === drafts) loadFolder(drafts); else state.pages.delete(drafts);
    if (!quiet) toast("Saved to Drafts");
  } catch (e) {
    composeCtx.dirty = true;
    if (!quiet) toast("Couldn't save draft: " + e, 5000);
  }
}

function hideCompose() {
  clearInterval(autosaveTimer);
  if (typeof animateOut === "function" && !$("compose").classList.contains("hidden")) animateOut($("compose"));
  $("compose").classList.add("hidden");
  rawInvoke("set_ui_busy", { busy: false }).catch(() => {});
  restoreFocus();
}

/** Close keeps your work: anything changed is saved to Drafts. */
function closeCompose() {
  if (composeCtx.dirty && hasContent()) saveDraft(false);
  hideCompose();
}

function discardCompose() {
  if (composeCtx.savedOnServer) {
    invoke("delete_draft", { draftId: composeCtx.draftId })
      .then(() => {
        const drafts = state.folders.find((f) => f.role === "drafts")?.name || "Drafts";
        if (state.folder === drafts) loadFolder(drafts); else state.pages.delete(drafts);
      })
      .catch((e) => toast(String(e)));
  }
  hideCompose();
  toast("Draft deleted");
}

$("compose-cancel").addEventListener("click", closeCompose);
$("compose-discard").addEventListener("click", discardCompose);
$("compose-save").addEventListener("click", () => saveDraft(false));
$("btn-bcc").addEventListener("click", () => { $("bcc-row").classList.remove("hidden"); $("c-bcc").focus(); });
for (const id of ["c-to", "c-cc", "c-bcc", "c-subject"]) $(id).addEventListener("input", () => (composeCtx.dirty = true));
editor.addEventListener("input", () => (composeCtx.dirty = true));

// Formatting toolbar
let savedRange = null;
function saveSelection() {
  const sel = getSelection();
  if (sel.rangeCount && editor.contains(sel.anchorNode)) savedRange = sel.getRangeAt(0).cloneRange();
}
function restoreSelection() {
  editor.focus();
  if (savedRange) {
    const sel = getSelection();
    sel.removeAllRanges();
    sel.addRange(savedRange);
  }
}
editor.addEventListener("keyup", saveSelection);
editor.addEventListener("mouseup", saveSelection);
editor.addEventListener("blur", saveSelection);

function format(cmd, value = null) {
  restoreSelection();
  document.execCommand(cmd, false, value);
  composeCtx.dirty = true;
  saveSelection();
  updateFormatState();
}

function updateFormatState() {
  for (const b of document.querySelectorAll(".fmt-bar [data-cmd]")) {
    try { b.classList.toggle("on", document.queryCommandState(b.dataset.cmd)); } catch { /* not a state command */ }
  }
}
document.addEventListener("selectionchange", () => { if (document.activeElement === editor) updateFormatState(); });

const fmtBar = document.querySelector(".fmt-bar");
fmtBar.addEventListener("mousedown", (ev) => { if (ev.target.closest("button")) ev.preventDefault(); }); // keep the selection
fmtBar.addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-cmd]");
  if (!b) return;
  const cmd = b.dataset.cmd;
  if (cmd === "createLink") {
    saveSelection();
    $("link-row").classList.remove("hidden");
    $("link-url").value = "https://";
    $("link-url").focus();
    $("link-url").select();
  } else if (cmd === "formatBlock") {
    format("formatBlock", b.dataset.value);
  } else {
    format(cmd, b.dataset.value || null);
  }
});
$("fmt-size").addEventListener("change", (ev) => { format("fontSize", ev.target.value); ev.target.value = ""; });
$("fmt-font").addEventListener("change", (ev) => { format("fontName", ev.target.value); ev.target.value = ""; });
$("fmt-color").addEventListener("input", (ev) => format("foreColor", ev.target.value));
$("fmt-highlight").addEventListener("input", (ev) => format("hiliteColor", ev.target.value));
$("link-apply").addEventListener("click", () => {
  const url = $("link-url").value.trim();
  $("link-row").classList.add("hidden");
  if (/^(https?:\/\/|mailto:)/i.test(url)) {
    restoreSelection();
    if (getSelection().isCollapsed) document.execCommand("insertHTML", false, `<a href="${escapeHtml(url)}">${escapeHtml(url)}</a>`);
    else document.execCommand("createLink", false, url);
    composeCtx.dirty = true;
  } else {
    toast("Links must start with https://, http:// or mailto:");
  }
});
$("link-url").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") { ev.preventDefault(); $("link-apply").click(); }
  if (ev.key === "Escape") { ev.stopPropagation(); $("link-row").classList.add("hidden"); restoreSelection(); }
});

// Sending, with undo
const pendingSends = new Map(); // send id -> compose state, to reopen on undo or failure

$("compose-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const message = collectMessage();
  if (!message.to[0].trim() && !message.cc[0].trim() && !message.bcc[0].trim()) {
    $("compose-error").textContent = "Add at least one recipient.";
    $("compose-error").classList.remove("hidden");
    return;
  }
  if ((composeCtx.attachments || []).some((a) => a.loading)) {
    $("compose-error").textContent = "Attachments are still loading. Try again in a moment.";
    $("compose-error").classList.remove("hidden");
    return;
  }
  // Pictures inside the message count too (they are base64 text in the HTML).
  const pictures = (message.html.match(/src="data:image\/[^"]*/g) || []).reduce((n, u) => n + u.length * 0.75, 0);
  const total = (composeCtx.attachments || []).reduce((n, a) => n + (a.size || 0), 0) + pictures;
  if (total > ICLOUD_ATTACH_LIMIT) {
    $("compose-error").textContent = `Attachments and pictures add up to ${fmtSize(total)}. iCloud Mail accepts up to 20 MB per message.`;
    $("compose-error").classList.remove("hidden");
    return;
  }
  rememberFrom(message.from_email);
  const delay = Number(settings.undoSendDelay) || 0;
  const snapshot = { ...composeCtx, fromChoice: $("c-from").value, from: undefined, to: $("c-to").value, cc: $("c-cc").value, bcc: $("c-bcc").value, subject: $("c-subject").value, html: editor.innerHTML };
  const btn = $("compose-send");
  btn.disabled = true;
  try {
    const id = await invoke("queue_send", { message, delaySecs: delay });
    pendingSends.set(id, snapshot);
    hideCompose();
    if (delay > 0) showUndo(id, delay);
    else actionToast("Sending…", null, 0);
  } catch (e) {
    $("compose-error").textContent = String(e);
    $("compose-error").classList.remove("hidden");
  } finally {
    btn.disabled = false;
  }
});

function showUndo(id, delay) {
  let left = delay;
  const tick = () => actionToast(`Sending in ${left}s`, "Undo", 0, async () => {
    clearInterval(timer);
    const snap = pendingSends.get(id);
    if (await invoke("cancel_send", { id })) {
      pendingSends.delete(id);
      hideActionToast();
      openCompose(snap);
      composeCtx.dirty = true;
      toast("Sending cancelled");
    } else {
      toast("Too late, the message was already sent");
    }
  });
  tick();
  const timer = setInterval(() => {
    left -= 1;
    if (left <= 0 || !pendingSends.has(id)) { clearInterval(timer); if (pendingSends.has(id)) actionToast("Sending…", null, 0); return; }
    tick();
  }, 1000);
}

window.__TAURI__.event.listen("message-sent", (ev) => {
  const { account, message } = ev.payload;
  if ((account || "").toLowerCase() === (state.acct || "").toLowerCase()) showJustSent(message);
});

window.__TAURI__.event.listen("send-finished", (ev) => {
  setTimeout(loadSentIndex, 1500);
  const r = ev.payload;
  const snap = pendingSends.get(r.id);
  pendingSends.delete(r.id);
  hideActionToast();
  if (r.outbox) {
    toast("You're offline. The message is in the Outbox and goes out as soon as you're back online.", 6000);
    return;
  }
  if (r.error) {
    toast("Message not sent: " + r.error, 7000);
    if (snap) { openCompose(snap); composeCtx.dirty = true; }
    return;
  }
  if (r.sent_folder) {
    toast("Message sent");
    if (state.folder === r.sent_folder) loadFolder(r.sent_folder); else state.pages.delete(r.sent_folder);
  } else {
    toast("Message sent, but a copy couldn't be saved to Sent: " + r.save_error, 6000);
  }
  const drafts = state.folders.find((f) => f.role === "drafts")?.name || "Drafts";
  if (state.folder === drafts) loadFolder(drafts); else state.pages.delete(drafts);
});

// Toast with an action button (used for Undo Send)
let actionCb = null;
function actionToast(text, actionLabel, ms, cb) {
  const t = $("action-toast");
  $("action-text").textContent = text;
  $("action-btn").classList.toggle("hidden", !actionLabel);
  $("action-btn").textContent = actionLabel || "";
  actionCb = cb || null;
  t.classList.remove("hidden");
  clearTimeout(actionToast.timer);
  if (ms) actionToast.timer = setTimeout(hideActionToast, ms);
}
function hideActionToast() { $("action-toast").classList.add("hidden"); }
$("action-btn").addEventListener("click", () => actionCb && actionCb());

// ---------- keyboard ----------

document.addEventListener("keydown", (ev) => {
  if (!$("shortcuts").classList.contains("hidden")) {
    if (ev.key === "Escape" || ev.key === "?") { toggleShortcuts(); ev.preventDefault(); }
    return;
  }
  if (!$("settings").classList.contains("hidden")) {
    if (ev.key === "Escape") closeSettings();
    return;
  }
  if (ev.ctrlKey && ev.key === ",") { openSettings(); ev.preventDefault(); return; }
  const composing = !$("compose").classList.contains("hidden");
  if (composing) {
    if (ev.key === "Escape") closeCompose();
    if (ev.key === "Enter" && ev.ctrlKey) $("compose-form").requestSubmit();
    if (ev.key === "s" && ev.ctrlKey) { ev.preventDefault(); saveDraft(false); }
    return;
  }
  if (!$("confirm").classList.contains("hidden") || ["welcome", "whats-new", "ask-text", "event-editor", "contact-editor"].some((id) => $(id) && !$(id).classList.contains("hidden"))) return;
  if (ev.key === "Escape" && document.querySelector(".ctx-menu")) { closeMenus(); return; }
  if (ev.ctrlKey && (ev.key === "k" || ev.key === "K") && !$("app").classList.contains("hidden")) { ev.preventDefault(); openPalette(); return; }
  if ($("app").classList.contains("hidden") || ev.target.matches("input, textarea")) return;
  // Calendar and Contacts have their own keys.
  if (($("app").dataset.mode || "mail") !== "mail") return;
  if (ev.ctrlKey && (ev.key === "a" || ev.key === "A")) { selectAll(); ev.preventDefault(); return; }
  if (ev.ctrlKey && (ev.key === "p" || ev.key === "P")) { ev.preventDefault(); printMessage(); return; }
  if ((ev.ctrlKey && (ev.key === "f" || ev.key === "F")) || ev.key === "/") { $("search").focus(); $("search").select(); ev.preventDefault(); return; }
  if (ev.key === "?") { toggleShortcuts(); ev.preventDefault(); return; }
  if (ev.ctrlKey && /^[1-9]$/.test(ev.key)) {
    const f = state.folders.filter((x) => x.selectable)[Number(ev.key) - 1];
    if (f) selectFolder(f.name);
    ev.preventDefault();
    return;
  }
  if (ev.key === "Escape" && state.multi.size > 1) { openRow(state.selected ?? state.rows[0]?.uid); return; }
  const idx = state.rows.findIndex((r) => r.uid === state.selected);
  switch (ev.key) {
    case "ArrowDown": case "j": case "ArrowUp": case "k": {
      const step = ev.key === "ArrowDown" || ev.key === "j" ? 1 : -1;
      const target = state.rows[idx < 0 ? 0 : idx + step];
      if (target) {
        if (ev.shiftKey && state.anchor != null) selectRange(state.anchor, target.uid);
        else openRow(target.uid);
      }
      ev.preventDefault(); break;
    }
    case "Delete": case "Backspace": deleteSelected(); break;
    case "J": if (state.folder !== ALL) { if (folderRole(state.folder) === "junk") notJunk(selectedUids()); else moveToJunk(selectedUids()); } ev.preventDefault(); break;
    case "r": reply(false); ev.preventDefault(); break;
    case "R": reply(true); ev.preventDefault(); break;
    case "f": forward(); ev.preventDefault(); break;
    case "u": case "U": toggleRead(); break;
    case "s": {
      const sums = selectedUids().map(summary).filter(Boolean);
      if (sums.length) setFlagFor(sums.map((x) => x.uid), "flagged", sums.some((x) => !x.flagged));
      break;
    }
    case "e": {
      const archive = state.folders.find((f) => f.role === "archive")?.name;
      if (archive) moveSelected(archive); else toast("No Archive mailbox found");
      break;
    }
    case "z": {
      const r = $("list").querySelector(".row.selected")?.getBoundingClientRect() || { left: 300, bottom: 120 };
      if (folderRole(state.folder) !== "snoozed") showMenu(snoozeItems(selectedUids()), r.left + 40, r.bottom);
      break;
    }
    case "m": {
      if (state.folder === ALL) break;
      const r = $("list").querySelector(".row.selected")?.getBoundingClientRect() || { left: 300, bottom: 120 };
      showMenu(moveItems(selectedUids()), r.left + 40, r.bottom);
      break;
    }
    case "n": openCompose({ html: "<div><br></div>" + signatureBlock() }); ev.preventDefault(); break;
    case "F5": checkMail(); ev.preventDefault(); break;
  }
});

// ---------- settings sheet ----------

function openSettings() {
  $("set-email").textContent = state.account?.email || "";
  for (const input of document.querySelectorAll("#settings [data-key]")) {
    const v = settings[input.dataset.key];
    if (input.type === "checkbox") input.checked = !!v;
    else input.value = v ?? "";
  }
  for (const input of document.querySelectorAll("#settings [data-pref]")) input.checked = !!prefs[input.dataset.pref];
  for (const input of document.querySelectorAll("#settings [data-pref-value]")) input.value = prefs[input.dataset.prefValue];
  invoke("get_push_status").then(showPushStatus).catch(() => {});
  renderRules();
  renderVipSettings();
  renderAccountsSettings();
  renderSignatureSettings();
  renderTemplatesSettings();
  renderNotifySettings();
  loadAppInfo();
  refreshCacheUsage();
  rememberFocus();
  $("settings").classList.remove("hidden");
  document.querySelector(".settings .tab.active")?.focus();
}

function closeSettings() {
  if ($("settings").classList.contains("hidden")) return;
  if (typeof animateOut === "function") animateOut($("settings"));
  $("settings").classList.add("hidden");
  restoreFocus();
  if (state.current) renderMessage(state.current); // text size / images may have changed
}

$("btn-settings").addEventListener("click", openSettings);
$("btn-test-notify").addEventListener("click", () =>
  invoke("test_notification").then(() => toast("Test notification sent")).catch((e) => toast("Notification failed: " + e)));
$("settings-close").addEventListener("click", closeSettings);
$("settings").addEventListener("click", (ev) => { if (ev.target.id === "settings") closeSettings(); });

for (const input of document.querySelectorAll("#settings [data-key]")) {
  input.addEventListener(input.tagName === "SELECT" || input.type === "checkbox" ? "change" : "input", () => {
    settings[input.dataset.key] = input.type === "checkbox" ? input.checked : input.value;
    saveSettings();
  });
}

for (const input of document.querySelectorAll("#settings [data-pref-value]")) {
  input.addEventListener("change", () => savePref(input.dataset.prefValue, input.value));
}
for (const input of document.querySelectorAll("#settings [data-pref]")) {
  input.addEventListener("change", () => savePref(input.dataset.pref, input.checked));
}

for (const tab of document.querySelectorAll(".settings .tab")) {
  tab.addEventListener("click", () => {
    for (const t of document.querySelectorAll(".settings .tab")) t.classList.toggle("active", t === tab);
    for (const p of document.querySelectorAll(".settings .pane")) p.classList.toggle("hidden", p.dataset.pane !== tab.dataset.tab);
  });
}

applySettings();
// Start once every script (app.js, extras.js…) has loaded.
window.addEventListener("DOMContentLoaded", () => loadPrefs().then(boot));


// ---------- search ----------

let searchTimer = null;
function runSearch() {
  const q = $("search").value.trim();
  if (state.view === "vip") {
    state.view = null;
    state.search.label = "";
    $("folder-title").textContent = titleOf(state.folder);
    renderFolders();
  }
  state.search.query = q;
  clearTimeout(searchTimer);
  $("search-clear").classList.toggle("hidden", !q);
  if (!q) {
    state.search.results = null;
    state.search.busy = false;
    renderList();
    return;
  }
  // Instant results from what's already loaded, then the full search on iCloud.
  const needle = q.toLowerCase();
  const local = (state.pages.get(state.folder)?.messages || []).filter((m) =>
    [m.from, m.to, m.subject].some((f) => (f || "").toLowerCase().includes(needle)));
  state.search.results = local;
  state.search.busy = true;
  renderList();
  const seq = ++state.search.seq;
  const folder = state.folder;
  const merge = (found) => {
    const byUid = new Map((state.search.results || []).map((m) => [m.uid, m]));
    for (const m of found || []) if (!byUid.has(m.uid)) byUid.set(m.uid, m);
    state.search.results = [...byUid.values()];
  };
  // Saved mail on this PC (message text included) answers at once, also offline.
  invoke("offline_search", { folder, query: q }).then((found) => {
    if (seq !== state.search.seq || folder !== state.folder || !found?.length) return;
    merge(found);
    renderList();
  }).catch(() => {});
  if (state.offline) {
    setTimeout(() => { if (seq === state.search.seq) { state.search.busy = false; renderList(); } }, 200);
    return;
  }
  searchTimer = setTimeout(async () => {
    try {
      const found = await invoke("search_messages", { folder, query: q });
      if (seq !== state.search.seq || folder !== state.folder) return;
      merge(found);
    } catch (e) {
      if (seq === state.search.seq) toast("Search: " + String(e));
    }
    if (seq !== state.search.seq) return;
    state.search.busy = false;
    renderList();
  }, 350);
}

function clearSearch() {
  $("search").value = "";
  runSearch();
}

$("search").addEventListener("input", runSearch);
$("search").addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") { ev.stopPropagation(); clearSearch(); $("list").focus(); }
  if (ev.key === "Enter") { ev.preventDefault(); runSearch(); }
  if (ev.key === "ArrowDown") { ev.preventDefault(); $("list").focus(); if (state.rows[0]) openRow(state.rows[0].uid); }
});
$("search-clear").addEventListener("click", () => { clearSearch(); $("search").focus(); });

// ---------- sort ----------

const CHECK = '<path d="M5 12.5l4.5 4.5L19 7.5"/>';
$("btn-sort").addEventListener("click", (ev) => {
  const r = ev.currentTarget.getBoundingClientRect();
  const items = Object.entries(SORTS).map(([key, [label]]) => ({
    label, icon: settings.sort === key ? CHECK : "", action: () => { settings.sort = key; saveSettings(); renderList(); },
  }));
  items.push({ sep: true }, {
    label: "Show as Conversations", icon: settings.conversations ? CHECK : "",
    action: () => { settings.conversations = !settings.conversations; saveSettings(); state.multi.clear(); renderList(); if (state.selected != null) openRow(state.rowOf.get(state.selected)?.uid ?? state.selected, { noMarkRead: true }); },
  });
  showMenu(items, r.right - 220, r.bottom + 4);
});

// ---------- clicking a notification opens the message ----------

window.__TAURI__.event.listen("open-message", () => openPendingMessage());

/** Opens the message a clicked notification points at (kept in Rust until the window takes it). */
async function openPendingMessage() {
  if (!state.account || !$("compose").classList.contains("hidden")) return; // don't interrupt writing
  let t = null;
  try { t = await rawInvoke("take_pending_open"); } catch {}
  if (!t) return;
  let { folder, uid, account } = t;
  if (state.search.query) clearSearch();
  if (state.folder === ALL && folder === "INBOX" && account) {
    folder = ALL;
    uid = encodeUid(account, uid);
  } else if (account && account.toLowerCase() !== (state.acct || "").toLowerCase()) {
    await switchAccount(account, folder);
  }
  if (state.folder !== folder) selectFolder(folder);
  await loadFolder(folder);
  const row = state.rowOf.get(uid);
  if (row) openRow(row.uid); else openMessage(uid);
  $("list").querySelector(".row.selected")?.scrollIntoView({ block: "nearest" });
}


// ---------- keyboard shortcut cheat sheet (?) ----------

function toggleShortcuts() {
  const opening = $("shortcuts").classList.contains("hidden");
  if (opening) rememberFocus();
  $("shortcuts").classList.toggle("hidden");
  if (opening) $("shortcuts").querySelector(".modal-close")?.focus(); else restoreFocus();
}
$("shortcuts").addEventListener("click", (ev) => { if (ev.target.id === "shortcuts" || ev.target.closest(".modal-close")) toggleShortcuts(); });
$("btn-shortcuts").addEventListener("click", () => { closeSettings(); toggleShortcuts(); });

// ---------- resizable panes ----------

function applyPaneSizes() {
  const app = $("app");
  app.style.setProperty("--sidebar-w", `${settings.sidebarWidth}px`);
  app.style.setProperty("--list-w", `${settings.listWidth}px`);
}
applyPaneSizes();

// Settings, Compose and dialogs sit over the panes: no resizing behind them.
const overlayOpen = () => !!document.querySelector(".compose-backdrop:not(.hidden), .modal:not(.hidden)");

for (const handle of document.querySelectorAll(".splitter")) {
  const key = handle.dataset.split === "sidebar" ? "sidebarWidth" : "listWidth";
  const limits = key === "sidebarWidth" ? [170, 380] : [260, 720];
  handle.addEventListener("pointerdown", (ev) => {
    if (overlayOpen()) return;
    ev.preventDefault();
    handle.setPointerCapture(ev.pointerId);
    const startX = ev.clientX, start = settings[key];
    document.body.classList.add("resizing");
    const move = (e) => {
      const room = innerWidth - 380 - (key === "sidebarWidth" ? settings.listWidth : settings.sidebarWidth);
      settings[key] = Math.round(Math.min(Math.max(start + e.clientX - startX, limits[0]), Math.min(limits[1], room)));
      applyPaneSizes();
    };
    let done = false;
    const up = () => {
      if (done) return;
      done = true;
      handle.removeEventListener("pointermove", move);
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) handle.removeEventListener(t, up);
      window.removeEventListener("blur", up);
      document.body.classList.remove("resizing");
      saveSettings();
    };
    handle.addEventListener("pointermove", move);
    // Any way the drag can end must clear "resizing", or the mail stops taking the mouse wheel.
    for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) handle.addEventListener(t, up);
    window.addEventListener("blur", up);
  });
  handle.addEventListener("dblclick", () => { if (overlayOpen()) return; settings[key] = DEFAULT_SETTINGS[key]; applyPaneSizes(); saveSettings(); });
}

$("btn-clear-senders").addEventListener("click", () => {
  const n = (settings.imageSenders || []).length;
  settings.imageSenders = [];
  saveSettings();
  toast(n ? `Cleared ${n} sender${n === 1 ? "" : "s"}` : "The list is already empty");
});


// ---------- attachments: preview, open, save ----------

const ICLOUD_ATTACH_LIMIT = 20 * 1024 * 1024;
function fmtSize(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.ceil(n / 1024)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
function fileKind(name, type) {
  const ext = (name.split(".").pop() || "").toLowerCase();
  if (/^image\/(png|jpe?g|gif|webp|bmp|avif)$/i.test(type) || ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"].includes(ext)) return "image";
  if (type === "application/pdf" || ext === "pdf") return "pdf";
  if (/^text\/(plain|csv|calendar|x-vcard|vcard)$/i.test(type) || ["txt", "csv", "log", "md", "ics", "vcf", "json"].includes(ext)) return "text";
  return "other";
}
const FILE_ICON = '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>';
const IMG_ICON = '<rect x="3" y="5" width="18" height="14" rx="2"/><circle cx="9" cy="10" r="1.6"/><path d="M21 16l-5-5-8 8"/>';

const FILE_TYPES = [
  [["pdf"], "#e5484d"],
  [["doc", "docx", "rtf", "odt", "pages"], "#2f6fed"],
  [["xls", "xlsx", "xlsm", "csv", "numbers", "ods"], "#1f9d55"],
  [["ppt", "pptx", "key", "odp"], "#f76b15"],
  [["zip", "rar", "7z", "gz", "tar", "tgz"], "#8e6c4a"],
  [["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic", "avif", "svg", "tif", "tiff"], "#8e4ec6"],
  [["mp3", "wav", "m4a", "aac", "flac", "ogg"], "#d6409f"],
  [["mp4", "mov", "avi", "mkv", "webm", "wmv"], "#0f9fb5"],
  [["ics"], "#f5a623"],
  [["vcf"], "#6e56cf"],
];
function fileBadge(name, type) {
  let ext = (name.includes(".") ? name.split(".").pop() : "").toLowerCase().slice(0, 4);
  if (!ext && /^image\//.test(type || "")) ext = "img";
  const hit = FILE_TYPES.find(([exts]) => exts.includes(ext));
  return { ext: ext || "file", color: hit ? hit[1] : "#7c8594" };
}
const DOWNLOAD_ICON = '<path d="M12 4v11M7 10l5 5 5-5M5 20h14"/>';
// One attachment as a card: a coloured file-type badge, the name, and "PDF · 76 KB".
function attachmentTile(a, { tag = "button", loading = false } = {}) {
  const tile = el(tag, "att-tile" + (loading ? " loading" : ""));
  if (tag === "button") tile.type = "button";
  const { ext, color } = fileBadge(a.filename || "", a.content_type);
  const badge = el("span", "att-badge", ext.toUpperCase());
  badge.style.setProperty("--badge", color);
  const info = el("span", "att-info");
  info.append(el("span", "att-name", a.filename), el("span", "att-meta", loading ? "Loading…" : `${ext.toUpperCase()} · ${fmtSize(a.size || 0)}`));
  tile.append(badge, info);
  return tile;
}

function attachmentStrip(m) {
  const wrap = el("div", "attachments");
  if (m.attachments.length > 1) {
    const total = m.attachments.reduce((n, a) => n + (a.size || 0), 0);
    const head = el("div", "att-summary");
    head.append(el("span", "", `${m.attachments.length} attachments · ${fmtSize(total)}`));
    const all = el("button", "link-btn att-all", "Save All");
    all.type = "button";
    all.addEventListener("click", () => saveAttachments(m, null));
    head.append(all);
    wrap.append(head);
  }
  const grid = el("div", "att-grid");
  m.attachments.forEach((a, i) => {
    const tile = attachmentTile(a, { tag: "div" });
    tile.tabIndex = 0;
    tile.setAttribute("role", "button");
    tile.title = `${a.filename} (${fmtSize(a.size)}). Click to preview, right-click for more`;
    const save = el("button", "att-action");
    save.type = "button";
    save.title = "Save to Downloads";
    save.setAttribute("aria-label", `Save ${a.filename} to Downloads`);
    save.innerHTML = `<svg viewBox="0 0 24 24">${DOWNLOAD_ICON}</svg>`;
    save.addEventListener("click", (ev) => { ev.stopPropagation(); saveAttachments(m, i); });
    tile.append(save);
    tile.addEventListener("click", () => previewAttachment(m, i));
    tile.addEventListener("keydown", (ev) => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); previewAttachment(m, i); } });
    tile.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      showMenu([
        { label: "Preview", action: () => previewAttachment(m, i) },
        { label: "Open", action: () => openAttachment(m, i) },
        { label: "Save to Downloads", action: () => saveAttachments(m, i) },
      ], ev.clientX, ev.clientY);
    });
    grid.append(tile);
  });
  wrap.append(grid);
  return wrap;
}

async function saveAttachments(m, index) {
  try {
    const paths = await invoke("save_attachments", { folder: m.folder, uid: m.uid, index });
    const text = paths.length === 1 ? `Saved ${paths[0].split(/[\\/]/).pop()} to Downloads` : `Saved ${paths.length} files to Downloads`;
    actionToast(text, "Show in folder", 6000, () => { hideActionToast(); invoke("reveal_saved", { path: paths[0] }).catch((e) => toast(String(e))); });
  } catch (e) {
    toast(String(e));
  }
}

async function openAttachment(m, index) {
  try { await invoke("open_attachment", { folder: m.folder, uid: m.uid, index }); }
  catch (e) { toast(String(e)); }
}

let preview = null;
async function previewAttachment(m, index) {
  const a = m.attachments[index];
  preview = { m, index };
  const box = $("att-preview");
  $("att-preview-name").textContent = a.filename;
  $("att-preview-size").textContent = `${fmtSize(a.size)}${m.attachments.length > 1 ? ` · ${index + 1} of ${m.attachments.length}` : ""}`;
  const body = $("att-preview-body");
  body.replaceChildren(skeletonLines());
  box.classList.remove("hidden");
  const kind = fileKind(a.filename, a.content_type);
  if (kind === "other") {
    body.replaceChildren(noPreview(a));
    return;
  }
  try {
    const d = await invoke("attachment_data", { folder: m.folder, uid: m.uid, index });
    if (preview?.m !== m || preview.index !== index) return;
    if (kind === "image") {
      const img = el("img", "att-img");
      img.src = `data:${d.content_type.startsWith("image/") ? d.content_type : "image/png"};base64,${d.data}`;
      img.alt = a.filename;
      body.replaceChildren(img);
    } else if (kind === "pdf") {
      const bytes = Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0));
      const url = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
      const frame = el("iframe", "att-pdf");
      frame.src = url;
      body.replaceChildren(frame);
      preview.url = url;
    } else {
      const bytes = Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0));
      body.replaceChildren(el("pre", "att-text", new TextDecoder().decode(bytes).slice(0, 500_000)));
    }
  } catch (e) {
    body.replaceChildren(noPreview(a, String(e)));
  }
}
function noPreview(a, why) {
  const box = el("div", "empty");
  box.innerHTML = `<svg viewBox="0 0 24 24">${FILE_ICON}</svg>`;
  box.append(el("div", null, why || `No preview for this kind of file.`), el("div", "muted small", "Use Open or Save above."));
  return box;
}
function closePreview() {
  $("att-preview").classList.add("hidden");
  if (preview?.url) URL.revokeObjectURL(preview.url);
  $("att-preview-body").replaceChildren();
  preview = null;
}
$("att-preview").addEventListener("click", (ev) => { if (ev.target.id === "att-preview") closePreview(); });
$("att-close").addEventListener("click", closePreview);
$("att-open").addEventListener("click", () => preview && openAttachment(preview.m, preview.index));
$("att-save").addEventListener("click", () => preview && saveAttachments(preview.m, preview.index));
document.addEventListener("keydown", (ev) => {
  if (!preview) return;
  if (ev.key === "Escape") { closePreview(); ev.stopImmediatePropagation(); }
  else if (ev.key === "ArrowRight" && preview.index < preview.m.attachments.length - 1) { previewAttachment(preview.m, preview.index + 1); ev.stopImmediatePropagation(); }
  else if (ev.key === "ArrowLeft" && preview.index > 0) { previewAttachment(preview.m, preview.index - 1); ev.stopImmediatePropagation(); }
}, true);

// ---------- attachments in the composer: button, drag and drop, forward/draft ----------

function renderComposeAttachments() {
  const box = $("c-attachments");
  const list = composeCtx.attachments || [];
  box.classList.toggle("hidden", !list.length);
  box.replaceChildren();
  list.forEach((a, i) => {
    const chip = attachmentTile(a, { tag: "span", loading: a.loading });
    chip.classList.add("in-compose");
    const x = el("button", "att-action att-remove", "×");
    x.type = "button";
    x.title = "Remove";
    x.addEventListener("click", () => { composeCtx.attachments.splice(i, 1); composeCtx.dirty = true; renderComposeAttachments(); });
    chip.append(x);
    box.append(chip);
  });
  const total = list.reduce((n, a) => n + (a.size || 0), 0);
  if (total > ICLOUD_ATTACH_LIMIT) box.append(el("span", "att-warn", `${fmtSize(total)}: over iCloud's 20 MB limit`));
}

function addFiles(files) {
  for (const f of files) {
    const item = { filename: f.name, content_type: f.type || "application/octet-stream", size: f.size, data: null, loading: true };
    composeCtx.attachments.push(item);
    const r = new FileReader();
    r.onload = () => { item.data = String(r.result).split(",")[1] || ""; item.loading = false; composeCtx.dirty = true; renderComposeAttachments(); };
    r.onerror = () => { composeCtx.attachments.splice(composeCtx.attachments.indexOf(item), 1); toast(`Couldn't read ${f.name}`); renderComposeAttachments(); };
    r.readAsDataURL(f);
  }
  renderComposeAttachments();
}

async function loadSourceAttachments(src) {
  const ctx = composeCtx;
  const items = src.list.map((a) => ({ filename: a.filename, content_type: a.content_type, size: a.size, data: null, loading: true }));
  ctx.attachments.push(...items);
  renderComposeAttachments();
  await Promise.all(items.map(async (item, i) => {
    try {
      const d = await invoke("attachment_data", { folder: src.folder, uid: src.uid, index: i });
      item.data = d.data;
    } catch (e) {
      ctx.attachments.splice(ctx.attachments.indexOf(item), 1);
      toast(String(e));
    }
    item.loading = false;
    if (composeCtx === ctx) renderComposeAttachments();
  }));
}

$("btn-attach").addEventListener("click", () => $("c-file").click());
$("c-file").addEventListener("change", (ev) => { addFiles([...ev.target.files]); ev.target.value = ""; });
const composeEl = $("compose-form");
let dragDepth = 0;
const hasFiles = (ev) => [...(ev.dataTransfer?.types || [])].includes("Files");
composeEl.addEventListener("dragenter", (ev) => { if (!hasFiles(ev)) return; ev.preventDefault(); dragDepth++; composeEl.classList.add("drop-files"); });
composeEl.addEventListener("dragover", (ev) => { if (!hasFiles(ev)) return; ev.preventDefault(); ev.dataTransfer.dropEffect = "copy"; });
composeEl.addEventListener("dragleave", () => { if (--dragDepth <= 0) { dragDepth = 0; composeEl.classList.remove("drop-files"); } });
composeEl.addEventListener("drop", (ev) => {
  if (!hasFiles(ev)) return;
  ev.preventDefault();
  dragDepth = 0;
  composeEl.classList.remove("drop-files");
  addFiles([...ev.dataTransfer.files]);
});
// Don't let a file dropped anywhere else replace the app with the file.
window.addEventListener("dragover", (ev) => { if (hasFiles(ev)) ev.preventDefault(); });
window.addEventListener("drop", (ev) => { if (hasFiles(ev)) ev.preventDefault(); });

// ---------- From address: aliases and Hide My Email ----------

function parseAliases() {
  return (settings.aliases || "").split(/[\s,;]+/).map((x) => x.trim().toLowerCase()).filter((x) => /.+@.+\..+/.test(x));
}

/** Every address that is you: main, Send-from, saved aliases, and addresses you've sent from. */
function myAddresses() {
  const out = [];
  const add = (e) => { e = (e || "").trim().toLowerCase(); if (e && !out.includes(e)) out.push(e); };
  add(composeCtx?.account || state.account?.email);
  add(state.account?.email);
  add(settings.fromEmail);
  for (const a of state.accounts) add(a.email);
  parseAliases().forEach(add);
  for (const m of sentIndex.msgs || []) add(emailOf(m.from));
  return out;
}

/** For a reply or forward: answer from the address the mail was sent to, when it's one of yours. */
function fromFor(m) {
  const mine = myAddresses();
  const recipients = [...m.to, ...m.cc].map(emailOf).filter(Boolean);
  const hit = recipients.find((r) => mine.includes(r));
  if (hit) return { from: hit };
  // Sent to an Apple address that isn't listed yet (a Hide My Email or alias): offer it.
  const extra = recipients.filter((r) => /@(icloud|me|mac)\.com$|@privaterelay\.appleid\.com$/.test(r));
  return extra.length ? { fromExtra: extra } : {};
}

function renderFromPicker(choice, extra) {
  const sel = $("c-from");
  const mine = myAddresses();
  const primary = state.accounts[0]?.email;
  const ctxAcct = composeCtx.account || state.account?.email;
  const def = ((ctxAcct && ctxAcct !== primary ? ctxAcct : settings.fromEmail || ctxAcct) || "").toLowerCase();
  const opts = [...mine];
  for (const e of extra) if (!opts.includes(e)) opts.push(e);
  sel.replaceChildren();
  for (const e of opts) {
    const o = el("option", null, mine.includes(e) ? e : `${e} (this mail was sent to)`);
    o.value = e;
    sel.append(o);
  }
  sel.value = opts.includes((choice || "").toLowerCase()) ? choice.toLowerCase() : def;
  $("from-row").classList.toggle("hidden", opts.length < 2);
}

$("c-from").addEventListener("change", () => applySignature());

// Settings › Composing: one signature per address ("" key = the default for all addresses).
function signatureAddresses() {
  const out = [];
  const add = (e) => { e = (e || "").trim().toLowerCase(); if (e && !out.includes(e)) out.push(e); };
  for (const a of state.accounts) add(a.email);
  add(state.account?.email);
  add(settings.fromEmail);
  parseAliases().forEach(add);
  return out;
}

function renderSignatureSettings() {
  const sel = $("sig-addr");
  const keep = sel.value;
  sel.replaceChildren();
  const def = el("option", null, "All addresses (default)");
  def.value = "";
  sel.append(def);
  for (const e of signatureAddresses()) {
    const o = el("option", null, e + ((settings.signatures || {})[e]?.trim() ? "  ✎" : ""));
    o.value = e;
    sel.append(o);
  }
  sel.value = [...sel.options].some((o) => o.value === keep) ? keep : "";
  showSignatureText();
}

function showSignatureText() {
  const a = $("sig-addr").value;
  const t = $("sig-text");
  t.value = a ? (settings.signatures || {})[a] || "" : settings.signature || "";
  t.placeholder = a ? "Leave empty to use the default signature" : "Added to new messages, replies and forwards";
  t.setAttribute("aria-label", a ? `Signature for ${a}` : "Default signature");
}

$("sig-addr").addEventListener("change", showSignatureText);
$("sig-text").addEventListener("input", () => {
  const a = $("sig-addr").value;
  if (!a) settings.signature = $("sig-text").value;
  else {
    settings.signatures = { ...(settings.signatures || {}) };
    if ($("sig-text").value.trim()) settings.signatures[a] = $("sig-text").value;
    else delete settings.signatures[a];
  }
  saveSettings();
});
$("sig-text").addEventListener("change", renderSignatureSettings);

function rememberFrom(addr) {
  addr = (addr || "").toLowerCase();
  if (!addr || myAddresses().includes(addr)) return;
  settings.aliases = [...parseAliases(), addr].join("\n");
  saveSettings();
}


// ---------- VIPs ----------

function isVip(addr) {
  const e = emailOf(addr);
  return !!e && (prefs.vips || []).includes(e);
}

async function setVips(list) {
  try {
    prefs = await invoke("set_prefs", { prefs: { ...prefs, vips: [...new Set(list.map((x) => x.trim().toLowerCase()).filter(Boolean))] } });
  } catch (e) { toast(String(e)); }
  renderFolders();
  renderList();
  renderVipSettings();
}

function toggleVip(addr) {
  const e = emailOf(addr);
  if (!e) return;
  const vips = prefs.vips || [];
  const on = !vips.includes(e);
  setVips(on ? [...vips, e] : vips.filter((x) => x !== e));
  toast(on ? `${displayName(addr)} is now a VIP` : `${displayName(addr)} removed from VIPs`);
}

function senderItems(m) {
  const vip = isVip(m.from);
  return [
    { label: vip ? "Remove from VIPs" : "Add Sender to VIPs", icon: ICONS.vip, action: () => toggleVip(m.from) },
    { label: "Create Rule for Sender…", icon: '<path d="M4 6h16M4 12h10M4 18h6"/>', action: () => newRuleFrom(m) },
    ...(state.accounts.some((a) => a.contacts) ? [{ label: "Add Sender to Contacts", icon: '<circle cx="12" cy="9" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>', action: () => addSenderToContacts(m.from) }] : []),
  ];
}

async function showVips() {
  selectFolder("INBOX");
  state.view = "vip";
  state.search.label = "VIPs";
  state.search.results = [];
  state.search.busy = true;
  $("folder-title").textContent = "VIPs";
  renderFolders();
  renderList();
  try {
    const r = await invoke("vip_messages");
    if (state.view !== "vip") return;
    state.search.results = r;
  } catch (e) { toast(String(e)); }
  state.search.busy = false;
  if (state.view === "vip") renderList();
}

// ---------- when: presets and a date/time picker ----------

function fmtWhen(d) {
  const today = new Date();
  const tomorrow = new Date(today); tomorrow.setDate(today.getDate() + 1);
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  if (d.toDateString() === today.toDateString()) return `today ${time}`;
  if (d.toDateString() === tomorrow.toDateString()) return `tomorrow ${time}`;
  return `${d.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" })} ${time}`;
}

function whenPresets() {
  const now = new Date();
  const at = (days, h, m = 0) => { const x = new Date(now); x.setDate(x.getDate() + days); x.setHours(h, m, 0, 0); return x; };
  const list = [["In 1 hour", new Date(now.getTime() + 3600e3)]];
  if (now.getHours() < 17) list.push(["This evening", at(0, 18)]);
  list.push(["Tomorrow morning", at(1, 8)]);
  const toSat = (6 - now.getDay() + 7) % 7 || 7;
  if (toSat > 1) list.push(["This weekend", at(toSat, 9)]);
  const toMon = (1 - now.getDay() + 7) % 7 || 7;
  list.push(["Next week", at(toMon, 8)]);
  return list;
}

function whenItems(onPick) {
  const items = whenPresets().map(([label, d]) => ({ label: `${label} · ${fmtWhen(d)}`, action: () => onPick(d) }));
  items.push({ sep: true }, { label: "Pick Date & Time…", action: async () => { const d = await askWhen(); if (d) onPick(d); } });
  return items;
}

function askWhen() {
  return new Promise((resolve) => {
    const dlg = $("when");
    const input = $("when-input");
    const d = new Date(Date.now() + 3600e3);
    d.setMinutes(0, 0, 0);
    const pad = (n) => String(n).padStart(2, "0");
    input.value = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:00`;
    dlg.classList.remove("hidden");
    input.focus();
    const done = (v) => { dlg.classList.add("hidden"); $("when-ok").onclick = $("when-cancel").onclick = dlg.onkeydown = null; resolve(v); };
    $("when-ok").onclick = () => {
      const v = new Date(input.value);
      if (isNaN(v) || v <= new Date()) { input.setCustomValidity("Pick a time in the future"); input.reportValidity(); return; }
      done(v);
    };
    $("when-cancel").onclick = () => done(null);
    dlg.onkeydown = (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); done(null); } if (ev.key === "Enter") $("when-ok").click(); };
    input.oninput = () => input.setCustomValidity("");
  });
}

// ---------- snooze ----------

function snoozeItems(uids) {
  return whenItems((d) => snoozeUids(uids, d));
}

function snoozeUids(uids, when) {
  const items = uids.map(summary).filter(Boolean).map((m) => ({ uid: m.uid, message_id: m.message_id, subject: m.subject, from: m.from }));
  if (!items.length) return;
  removeMessages(uids, "snooze", { items, until: Math.floor(when.getTime() / 1000) }, `Snoozed until ${fmtWhen(when)}`);
}

async function unsnoozeUids(uids) {
  const sums = uids.map(summary).filter(Boolean);
  for (const m of sums) {
    try { await invoke("unsnooze", { messageId: m.message_id }); } catch (e) { toast(String(e)); }
  }
  toast(sums.length === 1 ? "Moved back" : `Moved ${sums.length} messages back`);
  loadFolder(state.folder);
}

async function loadSchedule() {
  try {
    const s = await invoke("get_schedule");
    state.schedule = { sends: Array.isArray(s?.sends) ? s.sends : [], snoozes: Array.isArray(s?.snoozes) ? s.snoozes : [], followups: Array.isArray(s?.followups) ? s.followups : [] };
  } catch { /* not signed in yet */ }
  renderFolders();
  if (folderRole(state.folder) === "snoozed") renderList();
  if (state.view === "scheduled" || state.view === "outbox") renderScheduled();
}
window.__TAURI__.event.listen("schedule-changed", () => loadSchedule());

// ---------- send later ----------

$("compose-later").addEventListener("click", (ev) => {
  const r = ev.currentTarget.getBoundingClientRect();
  const items = whenItems((d) => sendLater(d));
  items.unshift({ label: "Send Later", disabled: true, action: () => {} });
  showMenu(items.slice(1), r.right - 260, r.bottom + 4);
});

async function sendLater(when) {
  const message = collectMessage();
  if (!message.to[0].trim() && !message.cc[0].trim() && !message.bcc[0].trim()) {
    $("compose-error").textContent = "Add at least one recipient.";
    $("compose-error").classList.remove("hidden");
    return;
  }
  if ((composeCtx.attachments || []).some((a) => a.loading)) {
    $("compose-error").textContent = "Attachments are still loading. Try again in a moment.";
    $("compose-error").classList.remove("hidden");
    return;
  }
  try {
    const id = await invoke("schedule_send", { message, at: Math.floor(when.getTime() / 1000) });
    rememberFrom(message.from_email);
    hideCompose();
    actionToast(`Scheduled for ${fmtWhen(when)}`, "Undo", 8000, async () => {
      hideActionToast();
      const m = await invoke("cancel_scheduled", { id });
      if (m) reopenScheduled(m);
    });
  } catch (e) {
    $("compose-error").textContent = String(e);
    $("compose-error").classList.remove("hidden");
  }
}

function reopenScheduled(m) {
  openCompose({
    title: "Edit Scheduled Message",
    to: m.to.join(", "), cc: m.cc.join(", "), bcc: m.bcc.join(", "),
    subject: m.subject, html: m.html || textToHtml(m.body),
    inReplyTo: m.in_reply_to, references: m.references,
    from: m.from_email || "",
    attachments: (m.attachments || []).map((a) => ({ ...a, size: Math.floor((a.data.length * 3) / 4) })),
  });
  composeCtx.dirty = true;
}

function showScheduled(view = "scheduled") {
  state.view = view;
  state.selected = null;
  state.multi.clear();
  markSelectedRow();
  renderFolders();
  renderScheduled();
}
function showOutbox() { showScheduled("outbox"); }

function renderScheduled() {
  const outboxView = state.view === "outbox";
  const box = el("div", "sched");
  const btnIn = (actions) => (label, cls, fn) => { const b = el("button", "bulk-btn " + cls, label); b.type = "button"; b.addEventListener("click", fn); actions.append(b); };
  box.append(el("div", "sched-title", outboxView ? "Outbox" : "Scheduled to send"));
  const sends = state.schedule.sends.filter((x) => !!x.outbox === outboxView).sort((a, b) => a.at - b.at);
  if (!sends.length) box.append(el("div", "muted", outboxView ? "The Outbox is empty." : "Nothing is scheduled."));
  for (const x of sends) {
    const card = el("div", "sched-card");
    const meta = el("div", "sched-meta");
    meta.append(el("div", "subject", x.subject || "(no subject)"), el("div", "muted small", `To ${x.to || "(no recipients)"}`),
      el("div", "sched-when", outboxView ? "Waiting for a connection" : fmtWhen(new Date(x.at * 1000))));
    const actions = el("div", "sched-actions");
    const btn = btnIn(actions);
    btn(outboxView ? "Try Now" : "Send Now", "", () => invoke("send_scheduled_now", { id: x.id }).then(() => toast("Sending…")).catch((e) => toast(String(e))));
    btn("Edit", "", async () => { const m = await invoke("cancel_scheduled", { id: x.id }); if (m) reopenScheduled(m); });
    btn("Cancel", "danger", async () => {
      if (!(await askConfirm(outboxView ? "Remove this message from the Outbox?" : "Cancel this scheduled message?", "It won't be sent, and it won't be kept as a draft.", "Cancel Message"))) return;
      await invoke("cancel_scheduled", { id: x.id });
    });
    card.append(meta, actions);
    box.append(card);
  }
  if (outboxView) {
    box.append(el("div", "muted small", "Messages written while offline wait here and go out by themselves once you're back online."));
  } else {
    box.append(el("div", "muted small", "Halcyon Mail sends these at the set time while it's running (also in the tray)."));
    const follow = (state.schedule.followups || []).slice().sort((a, b) => (b.due - a.due) || a.at - b.at);
    if (follow.length) {
      box.append(el("div", "sched-title follow-title", "Waiting for a reply"));
      for (const f of follow) {
        const card = el("div", "sched-card" + (f.due ? " due" : ""));
        const meta = el("div", "sched-meta");
        meta.append(el("div", "subject", f.subject || "(no subject)"), el("div", "muted small", `To ${f.to}`),
          el("div", "sched-when", f.due ? "No reply yet" : "Reminds you " + fmtWhen(new Date(f.at * 1000)) + " if nobody answers"));
        const actions = el("div", "sched-actions");
        const btn = btnIn(actions);
        if (f.due) btn("Follow Up", "", () => openCompose({ to: f.to, account: f.account || undefined, subject: /^re:/i.test(f.subject) ? f.subject : "Re: " + f.subject, inReplyTo: f.message_id, references: [f.message_id] }));
        btn(f.due ? "Dismiss" : "Cancel", "danger", () => invoke("dismiss_follow_up", { messageId: f.message_id }).catch((e) => toast(String(e))));
        card.append(meta, actions);
        box.append(card);
      }
      box.append(el("div", "muted small", "Replies are looked for in your Inbox. When one arrives, the reminder goes away by itself."));
    }
  }
  $("reader").replaceChildren(box);
}

// ---------- rules (Settings › Rules) ----------

const RULE_FIELDS = [["from", "From"], ["to", "To"], ["subject", "Subject"]];
const RULE_ACTIONS = [["move", "Move to"], ["read", "Mark as read"], ["flag", "Flag"]];

function selectEl(options, value) {
  const sel = el("select");
  for (const [v, label] of options) { const o = el("option", null, label); o.value = v; sel.append(o); }
  sel.value = value;
  return sel;
}

let rulesTimer = null;
function saveRules(rules) {
  prefs = { ...prefs, rules };
  clearTimeout(rulesTimer);
  rulesTimer = setTimeout(() => invoke("set_prefs", { prefs }).then((p) => (prefs = p)).catch((e) => toast(String(e))), 400);
}

function renderRules() {
  const box = $("rules-list");
  box.replaceChildren();
  const rules = (prefs.rules || []).map((r) => ({ enabled: true, ...r }));
  const folders = state.folders.filter((f) => f.selectable && f.role !== "inbox").map((f) => [f.name, niceName(f.name)]);
  rules.forEach((r, i) => {
    const row = el("div", "rule");
    const on = el("input"); on.type = "checkbox"; on.className = "switch small"; on.checked = r.enabled !== false; on.title = "On / off";
    const field = selectEl(RULE_FIELDS, r.field || "from");
    const text = el("input"); text.type = "text"; text.placeholder = "text or address"; text.value = r.contains || "";
    const action = selectEl(RULE_ACTIONS, r.action || "move");
    const folder = selectEl(folders, r.folder || folders[0]?.[0] || "");
    folder.classList.toggle("hidden", action.value !== "move");
    const del = el("button", "icon-btn"); del.type = "button"; del.title = "Delete rule";
    del.innerHTML = '<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6 6 18"/></svg>';
    const update = () => {
      rules[i] = { enabled: on.checked, field: field.value, contains: text.value, action: action.value, folder: action.value === "move" ? folder.value : "" };
      folder.classList.toggle("hidden", action.value !== "move");
      saveRules(rules);
    };
    for (const c of [on, field, action, folder]) c.addEventListener("change", update);
    text.addEventListener("input", update);
    del.addEventListener("click", () => { rules.splice(i, 1); saveRules(rules); renderRules(); });
    const l1 = el("div", "rule-line"), l2 = el("div", "rule-line then");
    l1.append(on, el("span", "muted", "If"), field, el("span", "muted", "contains"), text, del);
    l2.append(el("span", "muted", "then"), action, folder);
    row.append(l1, l2);
    box.append(row);
  });
  if (!rules.length) box.append(el("div", "muted small", "No rules yet. Rules run on new mail in your Inbox, also while the window is closed."));
}

function newRuleFrom(m) {
  const rules = [...(prefs.rules || []), { enabled: true, field: "from", contains: emailOf(m.from), action: "move", folder: state.folders.find((f) => f.role === "archive")?.name || "" }];
  saveRules(rules);
  openSettings();
  document.querySelector('.settings .tab[data-tab="rules"]').click();
}

function renderVipSettings() {
  const box = $("vip-list");
  if (!box) return;
  box.replaceChildren();
  for (const v of prefs.vips || []) {
    const chip = el("span", "att-chip in-compose");
    chip.append(el("span", "vip-star", "★"), el("span", "att-name", v));
    const x = el("button", "att-remove", "×"); x.type = "button"; x.title = "Remove";
    x.addEventListener("click", () => setVips((prefs.vips || []).filter((y) => y !== v)));
    chip.append(x);
    box.append(chip);
  }
  if (!(prefs.vips || []).length) box.append(el("span", "muted small", "No VIPs yet. Right-click a message and choose Add Sender to VIPs."));
}

$("rule-add").addEventListener("click", () => {
  saveRules([...(prefs.rules || []), { enabled: true, field: "from", contains: "", action: "move", folder: state.folders.find((f) => f.role === "archive")?.name || "" }]);
  renderRules();
  $("rules-list").querySelector(".rule:last-child input[type=text]")?.focus();
});
$("rule-run").addEventListener("click", async () => {
  clearTimeout(rulesTimer);
  try {
    prefs = await invoke("set_prefs", { prefs });
    const n = await invoke("run_rules");
    toast(n ? `Rules handled ${n} message${n === 1 ? "" : "s"}` : "No messages matched");
  } catch (e) { toast(String(e)); }
});
$("vip-add").addEventListener("keydown", (ev) => {
  if (ev.key !== "Enter") return;
  ev.preventDefault();
  const v = ev.target.value.trim().toLowerCase();
  if (/.+@.+\..+/.test(v)) { setVips([...(prefs.vips || []), v]); ev.target.value = ""; }
  else toast("Type an email address");
});

// Safety net: if a panel drag ever ends without us hearing about it, the next wheel or click clears it.
for (const t of ["wheel", "pointerdown"]) {
  document.addEventListener(t, (ev) => {
    if (document.body.classList.contains("resizing") && !ev.target.closest?.(".splitter")) document.body.classList.remove("resizing");
  }, { passive: true, capture: true });
}


// ---------- offline ----------

function setOffline(off) {
  state.offline = off;
  $("offline-bar").classList.toggle("hidden", !off);
}
window.__TAURI__.event.listen("net-status", (ev) => {
  const online = !!ev.payload;
  const was = state.offline;
  setOffline(!online);
  if (online && was) { toast("Back online"); if (prefs.mail_check !== "manual") checkMail(); }
});

function fmtBytes(n) {
  if (!n) return "Empty";
  if (n < 1024 * 1024) return `${Math.max(1, Math.round(n / 1024))} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(n < 10 * 1024 * 1024 ? 1 : 0)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`;
}
async function refreshCacheUsage() {
  $("cache-limit").value = String(prefs?.offline_cache_mb ?? 500);
  try {
    const u = await invoke("cache_usage");
    if (!u) return;
    $("cache-mail-size").textContent = u.limit ? `${fmtBytes(u.mail)} of ${fmtBytes(u.limit)}` : fmtBytes(u.mail);
    $("cache-mail-meter").style.width = u.limit ? `${Math.min(100, (u.mail / u.limit) * 100)}%` : "0";
    $("cache-mail-meter").parentElement.classList.toggle("hidden", !u.limit);
    $("cache-web-size").textContent = fmtBytes(u.web);
  } catch {}
}
$("cache-limit").addEventListener("change", async () => {
  await savePref("offline_cache_mb", Number($("cache-limit").value));
  setTimeout(refreshCacheUsage, 600);
});
$("btn-clear-cache").addEventListener("click", async () => {
  if (!(await askConfirm("Clear saved mail?", "Mail and contacts saved on this PC for offline reading are removed, for every account. Nothing changes in your mailbox.", "Clear"))) return;
  try { await invoke("clear_all_offline_cache"); toast("Saved mail cleared"); } catch (e) { toast(String(e)); }
  refreshCacheUsage();
});
$("btn-clear-web-cache").addEventListener("click", async () => {
  try { await invoke("clear_web_cache"); toast("Image cache cleared"); } catch (e) { toast(String(e)); }
  refreshCacheUsage();
});

// ---------- contacts and address autocomplete ----------

const contactsState = { icloud: [], error: null, age: null };

async function loadContacts() {
  try {
    const v = await invoke("contacts");
    if (v && Array.isArray(v.contacts)) {
      contactsState.icloud = v.contacts;
      contactsState.error = v.error || null;
      contactsState.age = v.age ?? null;
    }
  } catch { /* not signed in */ }
  renderContactsStatus();
}
window.__TAURI__.event.listen("contacts-changed", () => loadContacts());

function renderContactsStatus() {
  const el = $("contacts-status");
  if (!el) return;
  const n = contactsState.icloud.length;
  el.textContent = contactsState.error && !n
    ? `Couldn't read your contacts: ${contactsState.error} Suggestions still come from people you've emailed.`
    : n ? `${n} contact${n === 1 ? "" : "s"} from your accounts, plus people you've emailed.` : "Suggestions come from your contacts and people you've emailed.";
}

$("btn-refresh-contacts").addEventListener("click", async (ev) => {
  const b = ev.currentTarget;
  b.disabled = true;
  try {
    const n = await invoke("refresh_contacts");
    toast(`Loaded ${n} contact${n === 1 ? "" : "s"}`);
  } catch (e) {
    contactsState.error = String(e);
    toast(String(e));
  }
  b.disabled = false;
  loadContacts();
});

/** Everyone we could suggest: iCloud contacts first, then people from mail you've sent and received. */
function contactPool() {
  const seen = new Map();
  const add = (name, email, weight) => {
    email = (email || "").trim().toLowerCase();
    if (!email.includes("@") || /no-?reply|mailer-daemon|notifications?@/i.test(email)) return;
    const cur = seen.get(email);
    if (cur) { cur.weight += weight; if (!cur.name && name) cur.name = name; return; }
    seen.set(email, { name: name || "", email, weight });
  };
  for (const c of contactsState.icloud) add(c.name, c.email, 5);
  const addrList = (s) => (s || "").split(/,(?=(?:[^"]*"[^"]*")*[^"]*$)/).map((x) => x.trim()).filter(Boolean);
  for (const m of sentIndex.msgs || []) for (const a of addrList(m.to)) add(displayName(a) === a ? "" : displayName(a), emailOf(a), 3);
  for (const p of state.pages.values()) for (const m of p.messages) add(displayName(m.from) === m.from ? "" : displayName(m.from), emailOf(m.from), 1);
  const mine = new Set(myAddresses().map((a) => a.toLowerCase()));
  return [...seen.values()].filter((c) => !mine.has(c.email));
}

function suggest(query, exclude) {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const scored = [];
  for (const c of contactPool()) {
    if (exclude.has(c.email)) continue;
    const name = c.name.toLowerCase();
    let score = 0;
    if (c.email.startsWith(q)) score = 3;
    else if (name.startsWith(q) || name.split(/\s+/).some((w) => w.startsWith(q))) score = 3;
    else if (c.email.includes(q) || name.includes(q)) score = 1;
    if (score) scored.push([score * 100 + Math.min(c.weight, 99), c]);
  }
  return scored.sort((a, b) => b[0] - a[0]).slice(0, 8).map((x) => x[1]);
}

function formatContact(c) {
  if (!c.name) return c.email;
  const n = /[",;<>@()]/.test(c.name) ? `"${c.name.replace(/"/g, "")}"` : c.name;
  return `${n} <${c.email}>`;
}

const ac = { box: null, input: null, items: [], index: 0 };

function closeAutocomplete() {
  ac.box?.remove();
  ac.box = null;
  ac.items = [];
}

function renderAutocomplete(input) {
  const v = input.value;
  const caret = input.selectionStart ?? v.length;
  const start = v.lastIndexOf(",", caret - 1) + 1;
  const token = v.slice(start, caret).trim();
  const exclude = new Set(v.split(",").map((x) => emailOf(x)).filter(Boolean));
  const items = token.length >= 1 ? suggest(token, exclude) : [];
  if (!items.length) { closeAutocomplete(); return; }
  ac.input = input;
  ac.items = items;
  ac.index = 0;
  ac.range = [start, caret];
  if (!ac.box) {
    ac.box = el("div", "ac-box");
    document.body.append(ac.box);
  }
  const r = input.getBoundingClientRect();
  ac.box.style.left = r.left + "px";
  ac.box.style.top = r.bottom + 4 + "px";
  ac.box.style.width = Math.max(300, r.width) + "px";
  ac.box.replaceChildren();
  items.forEach((c, i) => {
    const row = el("div", "ac-item" + (i === ac.index ? " active" : ""));
    const av = avatar(c.name ? `${c.name} <${c.email}>` : c.email);
    av.classList.add("small");
    const text = el("div", "ac-text");
    text.append(el("div", "ac-name", c.name || c.email), el("div", "ac-email", c.name ? c.email : ""));
    row.append(av, text);
    row.addEventListener("mousedown", (ev) => { ev.preventDefault(); pickSuggestion(i); });
    ac.box.append(row);
  });
}

function pickSuggestion(i) {
  const c = ac.items[i];
  const input = ac.input;
  if (!c || !input) return;
  const v = input.value;
  const [start, end] = ac.range;
  const before = v.slice(0, start).replace(/\s*$/, "");
  const after = v.slice(end).replace(/^[^,]*,?\s*/, "");
  const insert = (before ? before + " " : "") + formatContact(c) + ", ";
  input.value = insert + after;
  const pos = insert.length;
  input.setSelectionRange(pos, pos);
  closeAutocomplete();
  input.dispatchEvent(new Event("input", { bubbles: true }));
  closeAutocomplete();
}

for (const id of ["c-to", "c-cc", "c-bcc"]) {
  const input = $(id);
  input.setAttribute("autocomplete", "off");
  input.addEventListener("input", (ev) => { if (ev.isTrusted) renderAutocomplete(input); });
  input.addEventListener("blur", () => setTimeout(closeAutocomplete, 100));
  input.addEventListener("keydown", (ev) => {
    if (!ac.box || ac.input !== input) return;
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
      ev.preventDefault();
      ac.index = (ac.index + (ev.key === "ArrowDown" ? 1 : -1) + ac.items.length) % ac.items.length;
      [...ac.box.children].forEach((row, i) => row.classList.toggle("active", i === ac.index));
    } else if (ev.key === "Enter" || ev.key === "Tab" || (ev.key === "," && ac.items.length)) {
      ev.preventDefault();
      ev.stopPropagation();
      pickSuggestion(ac.index);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      closeAutocomplete();
    }
  });
}


// ---------- several accounts ----------

/** Each account's folders, lists and bodies, kept while another account is shown. */
const acctStore = new Map();

function accountColor(email) {
  let h = 0;
  for (const c of (email || "").toLowerCase()) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return `hsl(${h % 360} 55% 55%)`;
}

function stashAccount() {
  if (!state.acct) return;
  acctStore.set(state.acct.toLowerCase(), { folders: state.folders, pages: state.pages, details: state.details });
}

/** Shows another account (its Inbox by default). */
async function switchAccount(email, folder = "INBOX") {
  if (!email) return;
  if (email.toLowerCase() === (state.acct || "").toLowerCase()) {
    if (state.folder !== folder || state.view) selectFolder(folder);
    return;
  }
  stashAccount();
  const saved = acctStore.get(email.toLowerCase());
  state.acct = email;
  state.account = state.accounts.find((a) => a.email === email) || { email, display_name: "" };
  state.folders = saved?.folders || [];
  state.pages = saved?.pages || new Map();
  state.details = saved?.details || new Map();
  $("account-email").textContent = email;
  resetSentIndex();
  selectFolder(folder);
  if (!state.folders.length) {
    try { const f = await invoke("cached_folders"); if (Array.isArray(f) && f.length && !state.folders.length) { state.folders = f; renderFolders(); } } catch {}
  }
  invoke("list_folders").then((f) => { if (state.acct === email) { state.folders = f; renderFolders(); if (!sentIndex.ready) loadSentIndex(); } }).catch(() => {});
  loadSentIndex();
  loadContacts();
}

/** Keeps the Inbox of accounts that aren't shown up to date (badges, All Inboxes). */
async function refreshOtherInbox(email) {
  if (email.toLowerCase() === (state.acct || "").toLowerCase()) return loadFolder("INBOX");
  try {
    const page = await rawInvoke("list_messages", { account: email, folder: "INBOX", page: 0 });
    const key = email.toLowerCase();
    if (!acctStore.has(key)) acctStore.set(key, { folders: [], pages: new Map(), details: new Map() });
    acctStore.get(key).pages.set("INBOX", { total: page.total, page: 0, messages: page.messages });
    renderFolders();
  } catch { /* offline or signed out */ }
}

async function loadAccounts() {
  try { const a = await rawInvoke("list_accounts"); if (Array.isArray(a)) state.accounts = a; } catch { /* keep */ }
  if (state.acct && !state.accounts.some((a) => a.email === state.acct) && state.accounts.length) {
    switchAccount(state.accounts[0].email);
  }
  renderFolders();
  renderAccountsSettings();
}
window.__TAURI__.event.listen("accounts-changed", async () => {
  await loadAccounts();
  // Calendar and Contacts read every account again.
  cal.loadedCalendars = false;
  people.loaded = people.refreshed = false;
  if ($("app").dataset.mode === "calendar") loadCalendars().then(loadEvents);
  else if ($("app").dataset.mode === "contacts") loadCards(false);
});

// ---------- Settings › Accounts ----------

const PROVIDERS = [
  ["icloud", "iCloud", "https://account.apple.com", "Apple ID › Sign-In and Security › App-Specific Passwords"],
  ["gmail", "Gmail", "https://myaccount.google.com/apppasswords", "Google Account › Security › App passwords (needs 2-Step Verification)"],
  ["yahoo", "Yahoo Mail", "https://login.yahoo.com/account/security", "Yahoo Account Security › Generate app password"],
  ["outlook", "Outlook / Microsoft 365", "", ""],
  ["fastmail", "Fastmail", "https://app.fastmail.com/settings/security/apps", "Settings › Privacy & Security › App passwords"],
  ["imap", "Other (IMAP)", "", "Use the password or app password your provider gives mail apps"],
];

function renderAccountsSettings() {
  const box = $("accounts-list");
  if (!box) return;
  box.replaceChildren();
  state.accounts.forEach((a, i) => {
    const row = el("div", "setting acct-row");
    const dot = el("span", "acct-dot");
    dot.style.background = accountColor(a.email);
    const text = el("div", "acct-text");
    text.append(el("div", "acct-email", accountLabel(a.email)), el("div", "muted small", `${accountLabel(a.email) === a.email ? "" : a.email + " · "}${a.provider_name}${i === 0 ? " · main account" : ""}`));
    const rm = el("button", "btn secondary small-btn", state.accounts.length > 1 ? "Remove" : "Sign Out");
    rm.type = "button";
    rm.addEventListener("click", () => removeAccount(a.email));
    const name = el("button", "btn secondary small-btn", "Rename");
    name.type = "button";
    name.addEventListener("click", () => renameAccount(a.email));
    row.append(dot, text, name);
    if (a.provider === "outlook") {
      const again = el("button", "btn secondary small-btn", "Sign In Again");
      again.type = "button";
      again.title = "Renews the Microsoft sign-in, including access to calendars and contacts";
      again.addEventListener("click", () => signInAgain(a, again));
      row.append(again);
    }
    row.append(rm);
    box.append(row);
  });
}

async function signInAgain(a, btn) {
  btn.disabled = true;
  btn.textContent = "Waiting for Microsoft…";
  try {
    await rawInvoke("microsoft_sign_in", { email: a.email, displayName: a.display_name || "", clientId: MS_CLIENT_ID, again: true });
    toast(`Signed in to ${accountLabel(a.email)}`);
    invoke("refresh_contacts", { account: a.email }).catch(() => {});
  } catch (e) {
    toast(String(e), 6000);
  }
  renderAccountsSettings();
}

// Microsoft app (client) ID for Outlook.com sign-in. Public clients have no secret, so it
// ships with the app.
const MS_CLIENT_ID = "6a7fbbbb-a024-4fa6-a98c-744b47e4fbe0";

function providerHelp() {
  const p = PROVIDERS.find((x) => x[0] === $("na-provider").value) || PROVIDERS[0];
  const ms = p[0] === "outlook";
  $("na-servers").classList.toggle("hidden", p[0] !== "imap");
  $("na-pass-row").classList.toggle("hidden", ms);
  $("na-login-row").classList.toggle("hidden", ms);
  $("na-pass").required = !ms;
  $("na-submit").textContent = ms ? "Sign In with Microsoft" : "Add Account";
  const help = $("na-help");
  if (ms) {
    help.replaceChildren(el("span", null, "No app password needed: Microsoft's sign-in page opens in your browser. Works for Outlook.com, Hotmail and work or school accounts. IMAP must be on in Outlook › Settings › Mail › Forwarding and IMAP; for a work or school account, your IT admin may have to allow it. "));
    const a = el("button", "link-btn", "Open Outlook settings");
    a.type = "button";
    a.addEventListener("click", () => openExternal("https://outlook.live.com/mail/0/options/mail/forwarding"));
    help.append(a);
    return;
  }
  help.replaceChildren(el("span", null, `App password: ${p[3]}. `));
  if (p[2]) {
    const a = el("button", "link-btn", "Open the page");
    a.type = "button";
    a.addEventListener("click", () => openExternal(p[2]));
    help.append(a);
  }
}

$("na-provider").replaceChildren(...PROVIDERS.map(([v, name]) => { const o = el("option", null, name); o.value = v; return o; }));
$("na-provider").addEventListener("change", providerHelp);
$("na-email").addEventListener("change", () => {
  const d = ($("na-email").value.split("@")[1] || "").toLowerCase();
  const guess = /^(gmail|googlemail)\.com$/.test(d) ? "gmail" : /^(yahoo\.|ymail\.com|rocketmail\.com)/.test(d) ? "yahoo"
    : /^fastmail\./.test(d) ? "fastmail" : /^(icloud|me|mac)\.com$/.test(d) ? "icloud"
    : /^(outlook|hotmail|live|msn|passport)\./.test(d) ? "outlook" : null;
  if (guess) { $("na-provider").value = guess; providerHelp(); }
  $("na-error").textContent = "";
});
$("na-cancel").addEventListener("click", () => rawInvoke("cancel_microsoft_sign_in").catch(() => {}));
$("btn-add-account").addEventListener("click", () => {
  $("add-account").classList.toggle("hidden");
  providerHelp();
  $("na-email").focus();
});
$("na-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const btn = $("na-submit");
  btn.disabled = true; btn.textContent = "Signing in…";
  $("na-error").textContent = "";
  const provider = $("na-provider").value;
  const ms = provider === "outlook";
  if (ms) { btn.textContent = "Waiting for Microsoft…"; $("na-cancel").classList.remove("hidden"); }
  try {
    const saved = ms ? await rawInvoke("microsoft_sign_in", {
      email: $("na-email").value,
      displayName: $("na-name").value || settings.fromName || "",
      clientId: MS_CLIENT_ID,
    })
    : await rawInvoke("sign_in", {
      email: $("na-email").value,
      displayName: $("na-name").value || settings.fromName || "",
      password: $("na-pass").value,
      provider,
      imapHost: provider === "imap" ? $("na-imap").value : null,
      imapPort: provider === "imap" ? Number($("na-imap-port").value) || 993 : null,
      smtpHost: provider === "imap" ? $("na-smtp").value : null,
      smtpPort: provider === "imap" ? Number($("na-smtp-port").value) || 587 : null,
      login: $("na-login").value || null,
      caldavUrl: provider === "imap" ? $("na-caldav").value || null : null,
      carddavUrl: provider === "imap" ? $("na-carddav").value || null : null,
    });
    $("na-pass").value = "";
    $("na-form").reset();
    $("add-account").classList.add("hidden");
    state.accounts = await rawInvoke("list_accounts");
    renderAccountsSettings();
    renderFolders();
    refreshOtherInbox(saved.email);
    toast(`Added ${saved.email}`);
  } catch (e) {
    $("na-error").textContent = String(e);
  } finally {
    btn.disabled = false;
    $("na-cancel").classList.add("hidden");
    providerHelp();
  }
});


// ---------- accessibility: labels, roles and keyboard navigation ----------

/** Icon-only buttons get their tooltip as an accessible name; their drawings are hidden from screen readers. */
function labelIconButtons(root = document) {
  for (const b of root.querySelectorAll("button[title]:not([aria-label])")) {
    if (!b.textContent.trim()) b.setAttribute("aria-label", b.title.replace(/\s*\([^)]*\)\s*$/, ""));
  }
  for (const svg of root.querySelectorAll("svg:not([aria-hidden])")) svg.setAttribute("aria-hidden", "true");
}

function syncActiveDescendant() {
  const list = $("list");
  const sel = list.querySelector(`.row[data-uid="${state.selected}"]`) || list.querySelector(".row.selected");
  if (sel) list.setAttribute("aria-activedescendant", sel.id);
  else list.removeAttribute("aria-activedescendant");
}

/** Mailboxes as a tree: one Tab stop, arrow keys move, Left and Right close and open, Enter or Space opens. */
function shownFolderRows() {
  return [...$("folders").querySelectorAll(".folder, .account-head")].filter((r) => !r.closest(".folder-group.collapsed"));
}

function a11yFolders() {
  const items = shownFolderRows();
  const active = items.find((i) => i.classList.contains("active")) || items[0];
  for (const it of items) {
    it.setAttribute("role", "treeitem");
    it.tabIndex = it === active ? 0 : -1;
    it.setAttribute("aria-selected", String(it.classList.contains("active")));
    const name = it.querySelector(".name")?.textContent || "";
    const badge = it.querySelector(".badge")?.textContent;
    it.setAttribute("aria-label", it.classList.contains("account-head") ? `Account ${name}` : badge ? `${name}, ${badge} ${it.classList.contains("smart") ? "" : "unread"}`.trim() : name);
  }
}

$("folders").addEventListener("keydown", (ev) => {
  const items = shownFolderRows();
  const i = items.indexOf(document.activeElement);
  if (i < 0) return;
  let next = null;
  if (ev.key === "ArrowDown") next = items[Math.min(items.length - 1, i + 1)];
  else if (ev.key === "ArrowUp") next = items[Math.max(0, i - 1)];
  else if (ev.key === "Home") next = items[0];
  else if (ev.key === "End") next = items.at(-1);
  else if (ev.key === "ArrowLeft" || ev.key === "ArrowRight") {
    const row = items[i], left = ev.key === "ArrowLeft", closed = row.classList.contains("is-collapsed");
    ev.preventDefault();
    ev.stopPropagation();
    if (row.dataset.group && closed !== left) {
      toggleGroup(row);
      items.forEach((x) => (x.tabIndex = x === row ? 0 : -1));
      return;
    }
    // Already open or closed: into the group, or out to the row that holds this one.
    next = left ? row.closest(".folder-group")?.previousElementSibling : row.dataset.group && items[i + 1];
  } else if (ev.key === "Enter" || ev.key === " ") {
    ev.preventDefault();
    const label = items[i].getAttribute("aria-label");
    items[i].click();
    // The list is rebuilt: keep focus on the same mailbox.
    requestAnimationFrame(() => [...$("folders").querySelectorAll("[role=treeitem]")].find((x) => x.getAttribute("aria-label") === label)?.focus());
    return;
  }
  if (next) {
    ev.preventDefault();
    ev.stopPropagation();
    items.forEach((x) => (x.tabIndex = -1));
    next.tabIndex = 0;
    next.focus();
  }
});

/** F6 / Shift+F6 move between the mailboxes, the message list and the reading pane (as in Outlook). */
function cyclePanes(back) {
  const panes = [
    () => $("folders").querySelector("[tabindex='0']") || $("folders").querySelector("[role=option]"),
    () => $("list"),
    () => $("reader").querySelector("iframe, button, [tabindex]") || document.querySelector(".reader-toolbar button"),
  ];
  const at = document.activeElement;
  let cur = at?.closest(".sidebar") ? 0 : at?.closest(".list-pane") ? 1 : at?.closest(".reader-pane") ? 2 : -1;
  for (let n = 0; n < 3; n++) {
    cur = (cur + (back ? 2 : 1) + 3) % 3;
    const target = panes[cur]();
    if (target && target.offsetParent !== null) { target.focus(); return; }
  }
}

/** Shift+F10 or the menu key opens the right-click menu of the selected message. */
function openRowMenuFromKeyboard() {
  const row = $("list").querySelector(".row.selected");
  if (!row) return;
  const r = row.getBoundingClientRect();
  row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.left + 40, clientY: r.bottom - 4 }));
}

// Menus: arrow keys, Home/End, Escape, Right/Left for submenus; focus goes to the first item.
const menuObserver = new MutationObserver((records) => {
  for (const rec of records) for (const n of rec.addedNodes) {
    if (!(n instanceof HTMLElement) || !n.classList.contains("ctx-menu")) continue;
    n.querySelectorAll(".ctx-item").forEach((b) => {
      b.setAttribute("role", "menuitem");
      if (b.classList.contains("has-sub")) b.setAttribute("aria-haspopup", "menu");
    });
    labelIconButtons(n);
    if (menuFocusWanted || n.classList.contains("sub")) n.querySelector(".ctx-item")?.focus({ preventScroll: true });
  }
});
menuObserver.observe(document.body, { childList: true });
let menuFocusWanted = false;
document.addEventListener("keydown", () => { menuFocusWanted = true; }, true);
document.addEventListener("pointerdown", () => { menuFocusWanted = false; }, true);

document.addEventListener("keydown", (ev) => {
  const menu = document.activeElement?.closest?.(".ctx-menu");
  if (!menu) return;
  const items = [...menu.querySelectorAll(".ctx-item")];
  const i = items.indexOf(document.activeElement);
  const go = (j) => { ev.preventDefault(); ev.stopPropagation(); items[(j + items.length) % items.length]?.focus(); };
  if (ev.key === "ArrowDown") go(i + 1);
  else if (ev.key === "ArrowUp") go(i - 1);
  else if (ev.key === "Home") go(0);
  else if (ev.key === "End") go(items.length - 1);
  else if (ev.key === "ArrowRight" && document.activeElement.classList.contains("has-sub")) { ev.preventDefault(); ev.stopPropagation(); document.activeElement.click(); }
  else if ((ev.key === "ArrowLeft" || ev.key === "Escape") && menu.classList.contains("sub")) {
    ev.preventDefault(); ev.stopPropagation();
    menu.remove();
    document.querySelector(".ctx-item.open")?.focus();
  } else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); closeMenus(); restoreMenuFocus(); }
  else if (ev.key === "Tab") { ev.preventDefault(); closeMenus(); restoreMenuFocus(); }
}, true);

let focusBeforeMenu = null;
document.addEventListener("focusin", (ev) => { if (!ev.target.closest(".ctx-menu")) focusBeforeMenu = ev.target; });
function restoreMenuFocus() { if (focusBeforeMenu?.isConnected) focusBeforeMenu.focus(); }

// Dialogs: remember where focus was, keep Tab inside the open dialog, and go back on close.
const focusStack = [];
function rememberFocus() { focusStack.push(document.activeElement); }
function restoreFocus() {
  const elm = focusStack.pop();
  if (elm?.isConnected && elm.offsetParent !== null) elm.focus({ preventScroll: true });
}

function openDialogEl() {
  for (const id of ["ask-text", "confirm", "when", "welcome", "whats-new", "shortcuts", "settings", "compose"]) {
    const d = $(id);
    if (d && !d.classList.contains("hidden")) return d;
  }
  return null;
}

document.addEventListener("keydown", (ev) => {
  if (ev.key !== "Tab") return;
  const d = openDialogEl();
  if (!d) return;
  const focusables = [...d.querySelectorAll('button, [href], input, select, textarea, iframe, [contenteditable="true"], [tabindex]:not([tabindex="-1"])')]
    .filter((x) => !x.disabled && x.offsetParent !== null && !x.closest(".hidden"));
  if (!focusables.length) return;
  const first = focusables[0];
  const last = focusables.at(-1);
  if (!d.contains(document.activeElement)) { ev.preventDefault(); first.focus(); }
  else if (ev.shiftKey && document.activeElement === first) { ev.preventDefault(); last.focus(); }
  else if (!ev.shiftKey && document.activeElement === last) { ev.preventDefault(); first.focus(); }
});

// Panes, dialogs and live regions get their roles and names.
(function setUpAccessibility() {
  const set = (sel, attrs) => { const e = typeof sel === "string" ? document.querySelector(sel) : sel; if (e) for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v); };
  set(".sidebar", { "aria-label": "Mailboxes" });
  set("#folders", { role: "tree", "aria-label": "Mailboxes" });
  set(".list-pane", { "aria-label": "Message list" });
  set("#list", { role: "listbox", "aria-label": "Messages", "aria-multiselectable": "true" });
  set(".reader-pane", { "aria-label": "Reading pane" });
  set(".reader-toolbar", { role: "toolbar", "aria-label": "Message actions" });
  set("#reader", { role: "region", "aria-label": "Message", "aria-live": "off" });
  set("#compose .compose", { role: "dialog", "aria-modal": "true", "aria-labelledby": "compose-title" });
  set("#settings .settings", { role: "dialog", "aria-modal": "true", "aria-label": "Settings" });
  set(".settings-nav", { role: "tablist", "aria-orientation": "vertical", "aria-label": "Settings sections" });
  for (const t of document.querySelectorAll(".settings .tab")) {
    t.setAttribute("role", "tab");
    t.setAttribute("aria-selected", String(t.classList.contains("active")));
  }
  set("#toast", { role: "status", "aria-live": "polite" });
  set("#action-toast", { role: "status", "aria-live": "polite" });
  set("#offline-bar", { role: "status" });
  set("#search", { "aria-label": "Search mail" });
  set("#c-to", { "aria-label": "To" });
  set("#c-cc", { "aria-label": "Cc" });
  set("#c-bcc", { "aria-label": "Bcc" });
  set("#c-subject", { "aria-label": "Subject" });
  set("#c-editor", { role: "textbox", "aria-multiline": "true", "aria-label": "Message" });
  labelIconButtons();
  // Buttons added later (rules, attachments, compose tools) get labels too.
  let pending = new Set();
  new MutationObserver((records) => {
    for (const rec of records) {
      if (rec.target.closest?.("#list")) continue; // rows label themselves; scanning them is slow
      for (const n of rec.addedNodes) if (n.nodeType === 1) pending.add(n);
    }
    if (pending.size === 0 || pending.scheduled) return;
    pending.scheduled = true;
    requestAnimationFrame(() => {
      const nodes = [...pending];
      pending = new Set();
      for (const n of nodes) if (n.isConnected) { if (n.matches("button[title]") && !n.textContent.trim() && !n.getAttribute("aria-label")) labelIconButtons(n.parentElement || n); else labelIconButtons(n); }
    });
  }).observe(document.body, { childList: true, subtree: true });
})();

// Settings tabs: arrow keys move between sections; the selected one is announced.
document.querySelector(".settings-nav").addEventListener("keydown", (ev) => {
  const tabs = [...document.querySelectorAll(".settings .tab")];
  const i = tabs.indexOf(document.activeElement);
  if (i < 0 || !["ArrowDown", "ArrowUp", "Home", "End"].includes(ev.key)) return;
  ev.preventDefault();
  const j = ev.key === "Home" ? 0 : ev.key === "End" ? tabs.length - 1 : (i + (ev.key === "ArrowDown" ? 1 : -1) + tabs.length) % tabs.length;
  tabs[j].click();
  tabs[j].focus();
});
document.querySelector(".settings-nav").addEventListener("click", () =>
  requestAnimationFrame(() => document.querySelectorAll(".settings .tab").forEach((t) => t.setAttribute("aria-selected", String(t.classList.contains("active"))))));

// Message bodies get a title, so screen readers say what the frame is.
new MutationObserver(() => {
  for (const f of document.querySelectorAll("iframe.body-frame:not([title])")) f.title = "Message body";
}).observe($("reader"), { childList: true, subtree: true });

// Global keys for panes and menus (kept apart from the single-letter shortcuts).
document.addEventListener("keydown", (ev) => {
  if (ev.key === "F6") {
    if (openDialogEl()) return;
    ev.preventDefault();
    cyclePanes(ev.shiftKey);
  } else if ((ev.key === "F10" && ev.shiftKey) || ev.key === "ContextMenu") {
    if (openDialogEl() || !document.activeElement?.closest?.(".list-pane")) return;
    ev.preventDefault();
    openRowMenuFromKeyboard();
  }
});

// ---------- Junk, Not Junk and Unsubscribe ----------

const ICON_JUNK = '<path d="M12 3 3 19h18zM12 9v5M12 16.5v.5"/>';
const ICON_MUTE = '<path d="M6 9v4l-2 3h12M18 13V9a6 6 0 0 0-9.5-4.9M3 3l18 18M10 19a2 2 0 0 0 4 0"/>';
const ICON_BELL = '<path d="M6 9a6 6 0 0 1 12 0v4l2 3H4l2-3zM10 19a2 2 0 0 0 4 0"/>';

function junkFolder() { return state.folders.find((f) => f.role === "junk")?.name; }

function moveToJunk(uids) {
  const junk = junkFolder();
  if (!junk) return toast("No Junk mailbox found");
  if (uids.length) moveSelected(junk, uids);
}

function notJunk(uids) {
  if (uids.length) moveSelected(state.folders.find((f) => f.role === "inbox")?.name || "INBOX", uids);
}

function unsubscribeBar(m) {
  const bar = el("div", "image-bar unsub-bar");
  const sender = emailOf(m.from) || "";
  const done = (settings.unsubscribed || []).includes(sender);
  bar.append(el("span", null, done ? "You asked to unsubscribe from this mailing list." : "This message is from a mailing list."));
  if (!done) {
    const b = el("button", "link-btn", "Unsubscribe");
    b.addEventListener("click", () => unsubscribe(m));
    bar.append(b);
  }
  return bar;
}

async function unsubscribe(m) {
  const u = m.unsubscribe;
  const who = displayName(m.from);
  const how = u.one_click ? "Halcyon Mail will tell the sender right away." : u.http ? "The sender's unsubscribe page opens in your browser." : "A message asking to unsubscribe is prepared for you to send.";
  if (!(await askConfirm(`Unsubscribe from ${who}?`, how, "Unsubscribe"))) return;
  const sender = emailOf(m.from) || "";
  const remember = () => { settings.unsubscribed = [...new Set([...(settings.unsubscribed || []), sender])].slice(-500); saveSettings(); };
  try {
    if (u.one_click && u.http) {
      await rawInvoke("unsubscribe_one_click", { url: u.http });
      remember();
      toast(`Unsubscribed from ${who}. It can take a few days to stop.`, 4000);
    } else if (u.http) {
      openExternal(u.http);
      remember();
    } else if (u.mailto) {
      const [addr, query = ""] = u.mailto.replace(/^mailto:/i, "").split("?");
      const q = new URLSearchParams(query);
      openCompose({ to: decodeURIComponent(addr), subject: q.get("subject") || "unsubscribe", html: textToHtml(q.get("body") || "unsubscribe"), ...fromFor(m), title: "Unsubscribe" });
      remember();
    }
  } catch (e) {
    if (u.http) { openExternal(u.http); remember(); }
    else toast(String(e), 5000);
  }
  if (state.current === m) renderMessage(m);
}

// ---------- muted conversations ----------

state.muted = new Set();
const normId = (id) => (id || "").trim().replace(/^</, "").replace(/>$/, "").toLowerCase();

async function loadMuted() {
  try { const ids = await rawInvoke("muted_ids"); state.muted = new Set((ids || []).map(normId)); } catch {}
}

function rowIds(row) {
  const ids = new Set();
  for (const m of row?.members || []) [m.message_id, ...(m.in_reply_to || []), ...(m.references || [])].forEach((i) => { if (i) ids.add(normId(i)); });
  return [...ids];
}

function isMutedRow(row) {
  if (!row || !state.muted?.size) return false;
  return rowIds(row).some((i) => state.muted.has(i));
}

async function setRowMuted(row, muted) {
  if (!row) return;
  try {
    const ids = await rawInvoke("set_muted", { ids: rowIds(row), muted });
    state.muted = new Set((ids || []).map(normId));
    renderList();
    toast(muted ? "Conversation muted: no notifications for new replies" : "Conversation unmuted");
  } catch (e) { toast(String(e)); }
}

// ---------- swipe actions in the list ----------

function archiveUids(uids) {
  const archive = state.folders.find((f) => f.role === "archive")?.name;
  if (!archive) return toast("No Archive mailbox found");
  moveSelected(archive, uids);
}

/** Swipe a row (touch, pen or two-finger touchpad): right archives, left deletes. */
(function setUpSwipe() {
  const list = $("list");
  const THRESHOLD = 110;
  let drag = null;
  const rowUids = (row) => { const r = state.rowOf.get(Number(row.dataset.uid)); return r ? r.members.map((m) => m.uid) : [Number(row.dataset.uid)]; };
  const finish = (row, dx) => {
    row.style.transform = "";
    row.classList.remove("swiping", "swipe-left", "swipe-right");
    if (Math.abs(dx) < THRESHOLD || settings.swipeActions === false) return;
    if (dx > 0) { if (state.folder !== ALL) archiveUids(rowUids(row)); }
    else deleteSelected(rowUids(row));
  };
  const show = (row, dx) => {
    row.classList.add("swiping");
    row.classList.toggle("swipe-right", dx > 30);
    row.classList.toggle("swipe-left", dx < -30);
    row.style.transform = `translateX(${Math.max(-160, Math.min(160, dx))}px)`;
  };
  list.addEventListener("pointerdown", (ev) => {
    if (ev.pointerType === "mouse" || settings.swipeActions === false) return;
    const row = ev.target.closest(".row");
    if (row) drag = { row, x: ev.clientX, y: ev.clientY, dx: 0, active: false, id: ev.pointerId };
  });
  list.addEventListener("pointermove", (ev) => {
    if (!drag || ev.pointerId !== drag.id) return;
    const dx = ev.clientX - drag.x, dy = ev.clientY - drag.y;
    if (!drag.active && Math.abs(dx) > 12 && Math.abs(dx) > Math.abs(dy) * 1.5) { drag.active = true; drag.row.setPointerCapture(ev.pointerId); }
    if (drag.active) { drag.dx = dx; show(drag.row, dx); ev.preventDefault(); }
  });
  const end = () => { if (drag?.active) finish(drag.row, drag.dx); drag = null; };
  list.addEventListener("pointerup", end);
  list.addEventListener("pointercancel", () => { if (drag) { drag.row.style.transform = ""; drag.row.classList.remove("swiping", "swipe-left", "swipe-right"); } drag = null; });
  // Two-finger touchpad swipes arrive as horizontal wheel events.
  let wheel = null;
  list.addEventListener("wheel", (ev) => {
    if (settings.swipeActions === false || Math.abs(ev.deltaX) <= Math.abs(ev.deltaY)) return;
    const row = ev.target.closest(".row");
    if (!row) return;
    ev.preventDefault();
    if (!wheel || wheel.row !== row) wheel = { row, dx: 0 };
    wheel.dx -= ev.deltaX;
    show(row, wheel.dx);
    clearTimeout(wheel.timer);
    wheel.timer = setTimeout(() => { const w = wheel; wheel = null; if (w) finish(w.row, w.dx); }, 160);
  }, { passive: false });
})();

// ---------- templates and quick replies ----------

function templates() { return Array.isArray(settings.templates) ? settings.templates : []; }

function saveTemplates(list) { settings.templates = list; saveSettings(); }

/** Asks for a line of text in an in-app dialog. Resolves to the text, or null when cancelled. */
/** With a placeholder, the field may be left empty (the placeholder is what then applies). */
function askText(title, value = "", okLabel = "Save", placeholder = "") {
  return new Promise((resolve) => {
    const dlg = $("ask-text");
    $("ask-text-title").textContent = title;
    $("ask-text-input").value = value;
    $("ask-text-input").placeholder = placeholder;
    $("ask-text-ok").textContent = okLabel;
    rememberFocus();
    dlg.classList.remove("hidden");
    $("ask-text-input").focus();
    $("ask-text-input").select();
    const done = (v) => {
      dlg.classList.add("hidden");
      $("ask-text-form").onsubmit = $("ask-text-cancel").onclick = dlg.onkeydown = null;
      restoreFocus();
      resolve(v);
    };
    $("ask-text-form").onsubmit = (ev) => { ev.preventDefault(); const v = $("ask-text-input").value.trim(); if (v || placeholder) done(v); };
    $("ask-text-cancel").onclick = () => done(null);
    dlg.onkeydown = (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); done(null); } };
  });
}

/** The message text without the signature and quoted original, for saving as a template. */
function composedBody() {
  const clone = editor.cloneNode(true);
  clone.querySelectorAll(".signature, blockquote").forEach((n) => n.remove());
  return clone.innerHTML.replace(/(<div><br><\/div>\s*)+$/i, "").trim();
}

function insertTemplate(t) {
  editor.focus();
  if (!editor.contains(getSelection().anchorNode)) placeCaretAtStart(editor);
  document.execCommand("insertHTML", false, t.html);
  if (!$("c-subject").value.trim() && t.subject) $("c-subject").value = t.subject;
  composeCtx.dirty = true;
}

$("btn-templates").addEventListener("click", (ev) => {
  const r = ev.currentTarget.getBoundingClientRect();
  const items = templates().map((t) => ({ label: t.name, action: () => insertTemplate(t) }));
  if (items.length) items.push({ sep: true });
  items.push({ label: "Save as Template…", icon: ICON_SAVE, action: async () => {
    const html = composedBody();
    if (!editor.innerText.trim() || !html) return toast("Write something first");
    const name = await askText("Name this template", $("c-subject").value.replace(/^(re|fwd?):\s*/i, ""));
    if (!name) return;
    saveTemplates([...templates().filter((t) => t.name !== name), { name, html, subject: $("c-subject").value.trim() }]);
    toast(`Saved template “${name}”`);
  } });
  showMenu(items, r.left, r.bottom + 4);
});

function renderTemplatesSettings() {
  const box = $("templates-list");
  box.replaceChildren();
  for (const t of templates()) {
    const row = el("div", "setting");
    const text = el("div", "acct-text");
    const preview = el("div", "muted small", (new DOMParser().parseFromString(t.html, "text/html").body.textContent || "").slice(0, 80));
    text.append(el("div", "acct-email", t.name), preview);
    const ren = el("button", "btn secondary small-btn", "Rename");
    ren.type = "button";
    ren.addEventListener("click", async () => {
      const name = await askText("Rename template", t.name);
      if (name) { saveTemplates(templates().map((x) => (x === t ? { ...x, name } : x))); renderTemplatesSettings(); }
    });
    const del = el("button", "btn secondary small-btn", "Delete");
    del.type = "button";
    del.addEventListener("click", () => { saveTemplates(templates().filter((x) => x !== t)); renderTemplatesSettings(); });
    const btns = el("span", "pair");
    btns.append(ren, del);
    row.append(text, btns);
    box.append(row);
  }
}

$("btn-new-template").addEventListener("click", () => {
  closeSettings();
  openCompose({ title: "New Template", html: "<div><br></div>" });
  toast("Write the template, then Templates › Save as Template", 4000);
});

/** Quick replies under a single message: one click starts a reply with the template in it. */
function quickReplies(m) {
  const list = templates().slice(0, 5);
  if (!list.length || isDraftsFolder(m.folder) || folderRole(m.folder) === "sent") return null;
  const bar = el("div", "quick-replies");
  bar.setAttribute("aria-label", "Quick replies");
  bar.append(el("span", "muted small", "Quick reply:"));
  for (const t of list) {
    const b = el("button", "chip-btn", t.name);
    b.type = "button";
    b.addEventListener("click", () => {
      state.current = m;
      reply(false);
      placeCaretAtStart(editor);
      document.execCommand("insertHTML", false, t.html);
      composeCtx.dirty = true;
    });
    bar.append(b);
  }
  return bar;
}

// ---------- notifications per account and do not disturb ----------

function renderNotifySettings() {
  const box = $("notify-accounts");
  box.replaceChildren();
  if (state.accounts.length > 1) {
    for (const a of state.accounts) {
      const row = el("label", "setting");
      row.append(el("span", null, `Notify for ${a.email}`));
      const sw = el("input", "switch");
      sw.type = "checkbox";
      sw.checked = !(prefs.quiet_accounts || []).some((q) => q.toLowerCase() === a.email.toLowerCase());
      sw.addEventListener("change", () => {
        const others = (prefs.quiet_accounts || []).filter((q) => q.toLowerCase() !== a.email.toLowerCase());
        savePref("quiet_accounts", sw.checked ? others : [...others, a.email.toLowerCase()]);
      });
      row.append(sw);
      box.append(row);
    }
  }
  $("dnd-start").value = prefs.dnd_start || "22:00";
  $("dnd-end").value = prefs.dnd_end || "07:00";
  $("dnd-hours").classList.toggle("hidden", !prefs.dnd_enabled);
}
$("dnd-start").addEventListener("change", () => savePref("dnd_start", $("dnd-start").value || "22:00"));
$("dnd-end").addEventListener("change", () => savePref("dnd_end", $("dnd-end").value || "07:00"));

// ---------- About, What's New and the first-run welcome ----------

const RELEASE_NOTES = [
  ["0.30.0", ["Calendars and contacts now work with Outlook / Microsoft 365, Yahoo and Fastmail accounts too, not just iCloud",
    "Other accounts can use any CalDAV and CardDAV server: enter the addresses when you add the account",
    "Outlook accounts added before this version: choose Sign In Again in Settings › Accounts to allow calendars and contacts"]],
  ["0.29.0", ["Accounts and folders with other folders inside open and close with an arrow in the sidebar, and stay that way after a restart",
    "Give an account a name to show instead of its email address: right-click it in the sidebar, or use Settings › Accounts",
    "Choose how new mail is found: instantly (push), every 1 to 60 minutes, or only when you refresh (Settings › General › New mail)",
    "Outlook / Microsoft 365 is one choice when you add an account: personal, work and school accounts all sign in the same way, with no Microsoft app ID to enter"]],
  ["0.28.2", ["Replies you send show up in the open conversation right away",
    "Replies and forwards keep the original message's formatting and pictures",
    "Long messages and messages with many pictures open faster"]],
  ["0.28.1", ["The blue unread dot now lines up with the middle of the sender's name on Windows fonts, not just near it"]],
  ["0.28.0", ["Browser code fill was removed. Halcyon Mail takes away its browser registration and files by itself; remove the Halcyon Mail Code Fill extension from your browser's extensions page",
    "The blue unread dot lines up with the sender's name at every list density"]],
  ["0.26.4", ["The link menu closes when you click anywhere else, scroll, press Esc or switch windows"]],
  ["0.26.3", ["Right-clicking a link no longer opens it: you get Open Link and Copy Link instead (New Message and Copy Email Address for email links), and Copy for selected text",
    "Code notifications show one copy button: on Windows 11 that's Windows' own Copy chip; Halcyon adds its Copy code button only on Windows 10"]],
  ["0.26.2", ["The paperclip shows only for mail with a real attachment (pictures inside a message no longer count), and lines up with the date"]],
  ["0.26.1", ["Mail with attachments shows a paperclip next to the date in the message list",
    "Attachment cards have even spacing, a fixed width with the Save button beside the name, and a gap before the message"]],
  ["0.26.0", ["Choose how much space saved mail may use (Settings › Viewing › Offline); the oldest saved messages make room first",
    "See how much space saved mail and the image cache use, and clear either one (Settings › Viewing › Storage)",
    "New attachment cards with a coloured file-type badge and a Save button"]],
  ["0.25.0", ["Highlight a tracking number to track the shipment (UPS, FedEx, USPS, DHL); highlight an address, date or phone number for Open in Maps, Add to Calendar or Call",
    "Sign-in codes show at the top of the message with a Copy button, and on the Windows notification too",
    "Shipping emails get a package card with the carrier and a Track button"]],
  ["0.24.1", ["Fixed: panel sizes, the Welcome dialog and other settings could be forgotten when the app closed. They are now also saved to a file on your PC"]],
  ["0.24.0", ["What's New no longer pops up by itself; find it under Settings › About",
    "Removed the \"Use less memory in the background\" option: the window now stays ready in the background",
    "Calendar and Contacts use a + button for new events and contacts",
    "Fixed: no more blue line around the fields when writing a message"]],
  ["0.23.0", ["More motion: the highlight slides between folders, messages ripple in when you change folder, and messages, New Message and Settings open and close smoothly",
    "Fixed: the heavy blue box around the To field (and other fields) when writing a message; focus now shows as a thin accent line"]],
  ["0.22.0", ["Mica: on Windows 11 the sidebar and title bar take on your desktop's tint (Settings › General › Translucent window)",
    "The Mail, Calendar and Contacts switch now slides between sections, and each section fades in",
    "Animations are turned off when Windows is set to show fewer animations"]],
  ["0.21.2", ["Fixed: What's New kept popping up when you opened the app. It now shows once for each new version"]],
  ["0.21.0", ["Contacts: your iCloud contacts, searchable, with letter headings. Add, change and delete contacts; they sync with your iPhone and Mac",
    "Emails, phone numbers, addresses, birthday and notes, with Home, Work and Mobile labels",
    "Right-click a sender's name in a message › Add Sender to Contacts",
    "Contacts is also in the taskbar jump list and in Ctrl+K"]],
  ["0.20.0", ["Calendar: your iCloud calendars by day, week or month. Add, change and delete events; they sync with your iPhone and Mac",
    "Meeting invitations in mail show a card: Accept, Maybe or Decline adds the event to your calendar and tells the organizer",
    "Switch between Mail and Calendar at the top of the sidebar, or from the taskbar icon's menu"]],
  ["0.19.0", ["Pin important mail to the top (right-click › Pin to Top)",
    "Command palette: press Ctrl+K and type what you want, like “move to Receipts”",
    "Follow-up reminders: the bell next to Send reminds you if nobody replies",
    "Outbox: mail you send while offline goes out by itself when you're back",
    "Search finds saved mail instantly, message text included, even offline",
    "Accent colors and a compact or roomy message list (Settings › General)",
    "Unread count on the taskbar icon, and New Message in its right-click menu"]],
  ["0.18.0", ["Create, rename and delete your own folders: use + next to Mailboxes, or right-click a folder",
    "Folders inside folders are shown as a tree",
    "The buttons that appeared over a message when you pointed at it are gone"]],
  ["0.17.0", ["Move to Junk and Not Junk (Shift+J), and Unsubscribe for mailing lists, one click where the sender supports it",
    "Mute a conversation: no notifications for its new replies",
    "Notifications per account, and do-not-disturb hours",
    "Templates, and quick replies under a message",
    "Swipe right to archive or left to delete",
    "A welcome guide, help with app-specific passwords, this What's New and an About page",
    "Smoother with very large mailboxes"]],
  ["0.16.0", ["A signature for each account and alias", "Print, Save as PDF and Save as .eml",
    "Screen reader labels and full keyboard navigation (F6, Shift+F10)", "Uses far less memory while in the tray"]],
  ["0.15.0", ["Outlook.com and Hotmail accounts, with Microsoft sign-in"]],
  ["0.14.0", ["Several accounts (iCloud, Gmail, Yahoo, Fastmail, any IMAP) and All Inboxes"]],
  ["0.13.0", ["Works offline with saved mail", "Address suggestions from iCloud Contacts"]],
];

let appVersion = "";
async function loadAppInfo() {
  try {
    const info = await rawInvoke("app_info");
    appVersion = info.version;
    $("about-version").textContent = `Version ${info.version}${info.webview ? ` · WebView2 ${info.webview}` : ""}`;
  } catch {}
}

function showWhatsNew() {
  const body = $("whats-new-body");
  body.replaceChildren();
  for (const [v, notes] of RELEASE_NOTES) {
    body.append(el("h4", null, `Version ${v}`));
    const ul = el("ul");
    for (const n of notes) ul.append(el("li", null, n));
    body.append(ul);
  }
  rememberFocus();
  $("whats-new").classList.remove("hidden");
  $("whats-new").querySelector(".modal-close").focus();
}
function closeWhatsNew() { $("whats-new").classList.add("hidden"); restoreFocus(); }
$("whats-new").addEventListener("click", (ev) => { if (ev.target.id === "whats-new" || ev.target.closest(".modal-close")) closeWhatsNew(); });
$("whats-new").addEventListener("keydown", (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); closeWhatsNew(); } });
$("btn-whats-new").addEventListener("click", () => { closeSettings(); showWhatsNew(); });
document.addEventListener("click", (ev) => { const b = ev.target.closest("[data-open]"); if (b) openExternal(b.dataset.open); });

/** After sign-in: a one-time welcome for new users, or What's New after an update. */
async function greetAfterSignIn() {
  await loadAppInfo();
  const stored = [prefs.last_version, localStorage.getItem("halcyon.lastVersion")].filter(Boolean);
  const seen = stored.reduce((a, b) => (newerVersion(b, a) ? b : a), stored[0] || "");
  // Anyone with a saved version number has used the app before, so has seen the welcome.
  const welcomed = prefs.welcomed || !!prefs.last_version || !!localStorage.getItem("halcyon.welcomed");
  if (!welcomed || !prefs.welcomed) {
    localStorage.setItem("halcyon.welcomed", "1");
    try { prefs = (await invoke("set_prefs", { prefs: { ...prefs, welcomed: true } })) || prefs; } catch (e) { console.warn(e); }
  }
  if (!welcomed) {
    rememberFocus();
    $("welcome").classList.remove("hidden");
    $("welcome-ok").focus();
  }
  // What's New no longer opens by itself: it lives under Settings › About.
  // Remember the newest version seen. Opening an older copy (an installed one next to
  // the standalone .exe, say) must not make the newer one show What's New again.
  if (appVersion && (!seen || newerVersion(appVersion, seen))) {
    localStorage.setItem("halcyon.lastVersion", appVersion);
    try { prefs = (await invoke("set_prefs", { prefs: { ...prefs, last_version: appVersion } })) || prefs; } catch (e) { console.warn(e); }
  } else if (seen && prefs.last_version !== seen) {
    try { prefs = (await invoke("set_prefs", { prefs: { ...prefs, last_version: seen } })) || prefs; } catch (e) { console.warn(e); }
  }
}
function newerVersion(a, b) {
  const pa = String(a).split(".").map((n) => parseInt(n, 10) || 0), pb = String(b).split(".").map((n) => parseInt(n, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) if ((pa[i] || 0) !== (pb[i] || 0)) return (pa[i] || 0) > (pb[i] || 0);
  return false;
}
const closeWelcome = () => { $("welcome").classList.add("hidden"); restoreFocus(); };
$("welcome-ok").addEventListener("click", closeWelcome);
$("welcome").addEventListener("keydown", (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); closeWelcome(); } });
