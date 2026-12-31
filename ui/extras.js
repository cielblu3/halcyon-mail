// Halcyon Mail: pinned mail, command palette (Ctrl+K), look and feel, the taskbar badge,
// jump-list actions and follow-up reminders. Loaded after app.js and shares its globals.
"use strict";

// ---------- pinned messages ----------

const ICON_PIN = '<path d="M9 4h6l-1 6 4 3v2H6v-2l4-3zM12 15v6"/>';

function pinnedSet() {
  if (!Array.isArray(settings.pinned)) settings.pinned = [];
  if (pinnedSet.cache?.src !== settings.pinned) pinnedSet.cache = { src: settings.pinned, set: new Set(settings.pinned) };
  return pinnedSet.cache.set;
}

/** A conversation is pinned when any of its messages was pinned. */
function isPinnedRow(row) {
  if (!row || !settings.pinned?.length) return false;
  const set = pinnedSet();
  return row.members.some((m) => m.message_id && set.has(normId(m.message_id)));
}

/** Pinned conversations first, in their usual order; the rest keep theirs. */
function pinFirst(rows) {
  if (!settings.pinned?.length || state.search.results) return rows;
  const top = [], rest = [];
  for (const r of rows) (isPinnedRow(r) ? top : rest).push(r);
  return top.length ? top.concat(rest) : rows;
}

function setRowPinned(row, pinned) {
  if (!row) return;
  const ids = row.members.map((m) => m.message_id).filter(Boolean).map(normId);
  if (!ids.length) return toast("This message can't be pinned (it has no Message-ID)");
  const set = new Set(settings.pinned || []);
  for (const id of ids) pinned ? set.add(id) : set.delete(id);
  // Keep the list from growing without end.
  settings.pinned = [...set].slice(-500);
  saveSettings();
  renderList();
  toast(pinned ? "Pinned to the top" : "Unpinned");
}

// ---------- look and feel ----------

function applyLook() {
  const root = document.documentElement;
  const accent = settings.accent && settings.accent !== "default" ? settings.accent : null;
  for (const [k, v] of Object.entries({
    "--accent": accent,
    "--sel": accent,
    "--accent-soft": accent && `color-mix(in srgb, ${accent} 16%, var(--bg))`,
  })) v ? root.style.setProperty(k, v) : root.style.removeProperty(k);
  root.dataset.density = settings.density || "regular";
  updateTaskbarBadge();
}

// ---------- taskbar badge ----------

let lastBadge = -1;

function totalUnread() {
  let n = 0;
  for (const a of state.accounts.length ? state.accounts : [{ email: state.acct }]) {
    if (!a.email) continue;
    const p = a.email === state.acct ? state.pages.get("INBOX") : otherInbox(a.email);
    if (p) for (const m of p.messages) if (!m.seen) n++;
  }
  return n;
}

/** Draws the unread count as a small red badge for the taskbar button. */
function badgePixels(n) {
  const size = 32;
  const c = document.createElement("canvas");
  c.width = c.height = size;
  const g = c.getContext("2d");
  g.fillStyle = "#e5484d";
  g.beginPath();
  g.arc(size / 2, size / 2, size / 2 - 1, 0, Math.PI * 2);
  g.fill();
  const text = n > 99 ? "99+" : String(n);
  g.fillStyle = "#fff";
  g.font = `700 ${text.length > 2 ? 13 : text.length > 1 ? 17 : 20}px "Segoe UI", sans-serif`;
  g.textAlign = "center";
  g.textBaseline = "middle";
  g.fillText(text, size / 2, size / 2 + 1);
  return { rgba: Array.from(g.getImageData(0, 0, size, size).data), size };
}

function updateTaskbarBadge() {
  if (!state.acct) return;
  const n = settings.taskbarBadge === false ? 0 : totalUnread();
  if (n === lastBadge) return;
  lastBadge = n;
  const args = n ? badgePixels(n) : { rgba: [], size: 0 };
  rawInvoke("set_taskbar_badge", args).catch(() => {});
}

// ---------- jump list and other app actions ----------

async function runPendingAction() {
  let action = null;
  try { action = await rawInvoke("take_pending_action"); } catch { return; }
  if (!action || !state.acct) return;
  closeMenus();
  if (action === "compose") openCompose({ html: "<div><br></div>" + signatureBlock() });
  else if (action === "calendar" && typeof showCalendar === "function") showCalendar();
  else if (action === "contacts" && typeof showContactsView === "function") showContactsView();
}
window.__TAURI__.event.listen("app-action", runPendingAction);

// ---------- follow-up reminders ----------

const FOLLOW_UP_CHOICES = [[0, "Don't remind me"], [1, "If no reply in 1 day"], [3, "If no reply in 3 days"], [7, "If no reply in 1 week"], [14, "If no reply in 2 weeks"]];

function updateFollowUpButton() {
  const b = $("compose-followup");
  if (!b) return;
  const d = composeCtx.followUp || 0;
  b.classList.toggle("on", !!d);
  b.title = d ? `Reminds you if nobody replies within ${d === 1 ? "a day" : d === 7 ? "a week" : d === 14 ? "two weeks" : d + " days"}` : "Remind me if nobody replies";
  $("fu-days").textContent = d ? (d >= 7 ? d / 7 + "w" : d + "d") : "";
  $("fu-days").classList.toggle("hidden", !d);
}

$("compose-followup")?.addEventListener("click", (ev) => {
  const r = ev.currentTarget.getBoundingClientRect();
  const cur = composeCtx.followUp || 0;
  showMenu(FOLLOW_UP_CHOICES.map(([d, label]) => ({
    label, icon: d === cur ? CHECK : "",
    action: () => { composeCtx.followUp = d || null; updateFollowUpButton(); if (d) toast("You'll be reminded if nobody replies"); },
  })), r.right - 240, r.bottom + 4);
});

// ---------- command palette (Ctrl+K) ----------

const palette = { el: null, input: null, list: null, items: [], shown: [], index: 0 };

function buildPalette() {
  if (palette.el) return;
  const backdrop = el("div", "palette-backdrop hidden");
  backdrop.id = "palette";
  const card = el("div", "palette");
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-label", "Command palette");
  const input = el("input", "palette-input");
  input.type = "text";
  input.placeholder = "Type a command, a mailbox or “move to …”";
  input.setAttribute("aria-label", "Command");
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-controls", "palette-list");
  input.setAttribute("aria-expanded", "true");
  const list = el("div", "palette-list");
  list.id = "palette-list";
  list.setAttribute("role", "listbox");
  card.append(input, list);
  backdrop.append(card);
  document.body.append(backdrop);
  Object.assign(palette, { el: backdrop, input, list });
  backdrop.addEventListener("mousedown", (ev) => { if (ev.target === backdrop) closePalette(); });
  input.addEventListener("input", () => { palette.index = 0; renderPalette(); });
  input.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); closePalette(); }
    else if (ev.key === "ArrowDown") { ev.preventDefault(); palette.index = Math.min(palette.shown.length - 1, palette.index + 1); renderPalette(); }
    else if (ev.key === "ArrowUp") { ev.preventDefault(); palette.index = Math.max(0, palette.index - 1); renderPalette(); }
    else if (ev.key === "Enter") { ev.preventDefault(); runPaletteItem(palette.shown[palette.index]); }
    else if (ev.key === "Tab") ev.preventDefault();
  });
}

function paletteCommands() {
  const sel = state.view ? [] : selectedUids();
  const has = sel.length > 0;
  const sums = sel.map(summary).filter(Boolean);
  const anyUnread = sums.some((m) => !m.seen), anyUnflagged = sums.some((m) => !m.flagged);
  const row = state.rowOf.get(state.selected);
  const cmds = [
    { group: "Mail", label: "New Message", hint: "N", run: () => openCompose({ html: "<div><br></div>" + signatureBlock() }) },
    { group: "Mail", label: "Check for New Mail", hint: "F5", run: checkMail },
    { group: "Mail", label: "Search", hint: "Ctrl+F", run: () => { $("search").focus(); $("search").select(); } },
  ];
  if (has && state.current) cmds.push(
    { group: "Message", label: "Reply", hint: "R", run: () => reply(false) },
    { group: "Message", label: "Reply All", hint: "Shift+R", run: () => reply(true) },
    { group: "Message", label: "Forward", hint: "Shift+F", run: forward },
    { group: "Message", label: "Print", hint: "Ctrl+P", run: printMessage },
  );
  if (has) {
    cmds.push(
      { group: "Message", label: anyUnread ? "Mark as Read" : "Mark as Unread", run: () => setFlagFor(sel, "seen", anyUnread) },
      { group: "Message", label: anyUnflagged ? "Flag" : "Unflag", run: () => setFlagFor(sel, "flagged", anyUnflagged) },
      { group: "Message", label: "Delete", hint: "Del", run: () => deleteSelected(sel) },
    );
    if (state.folder !== ALL) cmds.push({ group: "Message", label: "Archive", hint: "E", run: () => archiveUids(sel) }, { group: "Message", label: "Move to Junk", run: () => moveToJunk(sel) });
    if (row && state.multi.size <= 1) cmds.push(
      isPinnedRow(row) ? { group: "Message", label: "Unpin", run: () => setRowPinned(row, false) } : { group: "Message", label: "Pin to Top", run: () => setRowPinned(row, true) },
      isMutedRow(row) ? { group: "Message", label: "Unmute Conversation", run: () => setRowMuted(row, false) } : { group: "Message", label: "Mute Conversation", run: () => setRowMuted(row, true) },
    );
    if (state.folder !== ALL) for (const f of state.folders) {
      if (!f.selectable || f.name === state.folder) continue;
      cmds.push({ group: "Move to", label: "Move to " + folderLabel(f), keywords: "move " + f.name, run: () => moveSelected(f.name, sel) });
    }
  }
  for (const f of state.folders) if (f.selectable) cmds.push({ group: "Go to", label: "Go to " + folderLabel(f), keywords: "open mailbox folder " + f.name, run: () => selectFolder(f.name) });
  if (state.accounts.length > 1) {
    cmds.push({ group: "Go to", label: "Go to All Inboxes", run: () => selectFolder(ALL) });
    for (const a of state.accounts) if (a.email !== state.acct) cmds.push({ group: "Go to", label: "Switch to " + a.email, keywords: "account", run: () => switchAccount(a.email, "INBOX") });
  }
  if (typeof showCalendar === "function") cmds.push({ group: "Go to", label: "Calendar", run: showCalendar });
  if (typeof showContactsView === "function") cmds.push({ group: "Go to", label: "Contacts", run: showContactsView });
  if (state.schedule.sends.some((x) => x.outbox)) cmds.push({ group: "Go to", label: "Outbox", run: showOutbox });
  if (state.schedule.sends.length || (state.schedule.followups || []).length) cmds.push({ group: "Go to", label: "Scheduled and Follow-ups", run: () => showScheduled() });
  cmds.push(
    { group: "Mailboxes", label: "New Folder…", run: () => newFolder() },
    { group: "View", label: settings.conversations ? "Show Messages One by One" : "Group by Conversation", run: () => { settings.conversations = !settings.conversations; saveSettings(); renderList(); } },
  );
  for (const [key, [label]] of Object.entries(SORTS)) cmds.push({ group: "View", label: "Sort: " + label, run: () => { settings.sort = key; saveSettings(); renderList(); } });
  for (const [v, label] of [["system", "Match Windows"], ["light", "Light"], ["dark", "Dark"]]) cmds.push({ group: "View", label: "Appearance: " + label, keywords: "theme", run: () => { settings.theme = v; saveSettings(); } });
  for (const [v, label] of [["compact", "Compact"], ["regular", "Regular"], ["roomy", "Roomy"]]) cmds.push({ group: "View", label: "List Density: " + label, run: () => { settings.density = v; saveSettings(); } });
  cmds.push(
    { group: "App", label: "Settings", hint: "Ctrl+,", run: openSettings },
    { group: "App", label: "Keyboard Shortcuts", hint: "?", run: toggleShortcuts },
    { group: "App", label: "What's New", run: showWhatsNew },
  );
  return cmds;
}

/** Fuzzy match: every typed word must start a word of the label (or keywords), or appear in it. */
function paletteScore(item, words) {
  if (!words.length) return 1;
  const hay = (item.label + " " + (item.keywords || "")).toLowerCase();
  let score = 0;
  for (const w of words) {
    const i = hay.indexOf(w);
    if (i < 0) return 0;
    score += i === 0 ? 3 : /\W/.test(hay[i - 1]) ? 2 : 1;
  }
  return score;
}

function renderPalette() {
  const words = palette.input.value.toLowerCase().split(/\s+/).filter(Boolean);
  palette.shown = palette.items
    .map((it, i) => ({ it, i, s: paletteScore(it, words) }))
    .filter((x) => x.s > 0)
    .sort((a, b) => b.s - a.s || a.i - b.i)
    .slice(0, 60)
    .map((x) => x.it);
  palette.index = Math.min(palette.index, Math.max(0, palette.shown.length - 1));
  const frag = document.createDocumentFragment();
  palette.shown.forEach((it, i) => {
    const r = el("div", "palette-item" + (i === palette.index ? " active" : ""));
    r.id = "pal-" + i;
    r.setAttribute("role", "option");
    r.setAttribute("aria-selected", String(i === palette.index));
    r.append(el("span", "pal-label", it.label), el("span", "pal-group", it.hint || it.group));
    r.addEventListener("mousemove", () => { if (palette.index !== i) { palette.index = i; renderPalette(); } });
    r.addEventListener("click", () => runPaletteItem(it));
    frag.append(r);
  });
  if (!palette.shown.length) frag.append(el("div", "palette-empty", "No matching command"));
  palette.list.replaceChildren(frag);
  palette.input.setAttribute("aria-activedescendant", palette.shown.length ? "pal-" + palette.index : "");
  palette.list.querySelector(".active")?.scrollIntoView({ block: "nearest" });
}

function openPalette() {
  buildPalette();
  closeMenus();
  palette.items = paletteCommands();
  palette.input.value = "";
  palette.index = 0;
  renderPalette();
  rememberFocus();
  palette.el.classList.remove("hidden");
  palette.input.focus();
}

function closePalette() {
  if (!palette.el || palette.el.classList.contains("hidden")) return;
  palette.el.classList.add("hidden");
  restoreFocus();
}

function runPaletteItem(it) {
  if (!it) return;
  closePalette();
  try { it.run(); } catch (e) { toast(String(e)); }
}

applyLook();


// ---------- motion (0.23) ----------

const lessMotion = matchMedia("(prefers-reduced-motion: reduce)");
const EASE = "cubic-bezier(.2,.8,.2,1)";

/** Messages ripple in, top first, when you open another folder. */
function animateListIn(list) {
  if (lessMotion.matches || !Element.prototype.animate) return;
  const rows = [...list.children].slice(0, 16);
  rows.forEach((r, i) => r.animate(
    [{ opacity: 0, transform: "translateY(10px)" }, { opacity: 1, transform: "none" }],
    { duration: 280, delay: i * 16, easing: EASE, fill: "backwards" }));
}

/** A dialog closes with a short fade and drop. A copy (without ids) plays it, so the
 * real dialog is hidden straight away and can open again at once. */
function animateOut(backdrop) {
  if (lessMotion.matches || !backdrop || !Element.prototype.animate) return;
  const ghost = backdrop.cloneNode(true);
  ghost.removeAttribute("id");
  ghost.querySelectorAll("[id]").forEach((e) => e.removeAttribute("id"));
  ghost.querySelectorAll("iframe").forEach((e) => e.remove());
  ghost.setAttribute("aria-hidden", "true");
  ghost.inert = true;
  ghost.style.pointerEvents = "none";
  ghost.style.animation = "none";
  const card = ghost.firstElementChild;
  if (card) card.style.animation = "none";
  document.body.append(ghost);
  ghost.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 160, easing: "ease-in", fill: "forwards" });
  const done = () => ghost.remove();
  if (card) card.animate([{ transform: "none", opacity: 1 }, { transform: "translateY(10px) scale(.98)", opacity: 0 }], { duration: 160, easing: "ease-in", fill: "forwards" }).onfinish = done;
  setTimeout(done, 400);
}

/** The folder highlight slides from the old folder to the new one. */
const folderPill = document.createElement("div");
folderPill.className = "folder-pill";
folderPill.setAttribute("aria-hidden", "true");
let folderPillKey = null;

function placeFolderPill(instant) {
  const nav = $("folders");
  const active = nav.querySelector(".folder.active");
  // In a closed or moving group the row shows its own highlight, which is cut off with it.
  if (!active || !active.offsetHeight || active.closest(".folder-group.collapsed, .folder-group.moving")) {
    folderPill.remove();
    nav.classList.remove("has-pill");
    folderPillKey = null;
    return;
  }
  // The folder list is redrawn often (counts change); the pill goes back in each time.
  if (folderPill.parentNode !== nav) nav.prepend(folderPill);
  nav.classList.add("has-pill");
  const key = (active.dataset.account || "") + "\u0001" + (active.dataset.folder || active.textContent);
  const go = { y: active.offsetTop, x: active.offsetLeft, w: active.offsetWidth, h: active.offsetHeight };
  const css = (p) => ({ transform: `translate(${p.x}px, ${p.y}px)`, width: p.w + "px", height: p.h + "px" });
  const from = folderPill._at;
  Object.assign(folderPill.style, css(go));
  if (!instant && from && folderPillKey && folderPillKey !== key && !lessMotion.matches && folderPill.animate) {
    // A script animation keeps running when a redraw takes the pill out and puts it back.
    folderPill._anim?.cancel();
    folderPill._anim = folderPill.animate([css(from), css(go)], { duration: 300, easing: EASE });
  }
  folderPill._at = go;
  folderPillKey = key;
}
if (window.ResizeObserver) new ResizeObserver(() => placeFolderPill(true)).observe($("folders"));
