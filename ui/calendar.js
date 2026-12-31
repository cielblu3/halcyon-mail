// Halcyon Mail: Calendar (every account that has calendars) and meeting invitations in mail.
// Loaded after app.js and extras.js and shares their globals.
"use strict";

const cal = {
  view: "month",          // month, week or day
  cursor: startOfDay(new Date()),
  calendars: [],          // [{ href, name, color, account }]
  loadedCalendars: false,
  events: [],             // events of the range on screen
  range: null,            // [from, to) as Dates
  seq: 0,
  error: null,
};

const DAY_MS = 86400000;
const pad2 = (n) => String(n).padStart(2, "0");

function startOfDay(d) { return new Date(d.getFullYear(), d.getMonth(), d.getDate()); }
function addDays(d, n) { return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n); }
function sameDay(a, b) { return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate(); }

/** First day of the week for this PC's language (0 = Sunday). */
function weekStart() {
  try {
    const loc = new Intl.Locale(navigator.language || "en-US");
    const fd = (loc.getWeekInfo?.() || loc.weekInfo)?.firstDay;
    if (fd) return fd % 7;
  } catch { /* older WebView2 */ }
  return 0;
}

/** Event time strings from Rust: "2026-12-20" (all day, local), "…Z" (UTC) or local time. */
function parseWhen(s) {
  if (!s) return new Date(NaN);
  const m = /^(\d{4})-(\d{2})-(\d{2})(?:T(\d{2}):(\d{2})(?::(\d{2}))?)?(Z)?$/.exec(s);
  if (!m) return new Date(s);
  const [, y, mo, d, h = "0", mi = "0", se = "0", z] = m;
  return z ? new Date(Date.UTC(+y, +mo - 1, +d, +h, +mi, +se)) : new Date(+y, +mo - 1, +d, +h, +mi, +se);
}
const isoDate = (d) => `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
const isoUtc = (d) => d.toISOString().replace(/\.\d{3}Z$/, "Z");
const icalUtc = (d) => isoUtc(d).replace(/[-:]/g, "");

function eventSpan(e) {
  const s = parseWhen(e.start);
  let en = parseWhen(e.end);
  if (!(en > s)) en = new Date(s.getTime() + (e.all_day ? DAY_MS : 30 * 60000));
  return [s, en];
}

const fmtTime = (d) => d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
const fmtDay = (d, opts = { weekday: "long", month: "long", day: "numeric" }) => d.toLocaleDateString([], opts);

function eventWhenText(e) {
  const [s, en] = eventSpan(e);
  if (e.all_day) {
    const last = addDays(en, -1);
    return sameDay(s, last) ? fmtDay(s) + " · All day" : `${fmtDay(s, { month: "short", day: "numeric" })} – ${fmtDay(last, { month: "short", day: "numeric", year: "numeric" })} · All day`;
  }
  return sameDay(s, en) ? `${fmtDay(s)} · ${fmtTime(s)} – ${fmtTime(en)}` : `${fmtDay(s, { weekday: "short", month: "short", day: "numeric" })} ${fmtTime(s)} – ${fmtDay(en, { weekday: "short", month: "short", day: "numeric" })} ${fmtTime(en)}`;
}

function calendarOf(e) { return cal.calendars.find((c) => c.href === e.calendar); }
function colorOf(e) { return calendarOf(e)?.color || "#1badf8"; }
function hiddenCals() { return new Set(settings.hiddenCalendars || []); }
function visibleCalendars() { const h = hiddenCals(); return cal.calendars.filter((c) => !h.has(c.href)); }
function writableCalendars() { return cal.calendars.filter((c) => !c.read_only); }
const isOutlook = (email) => state.accounts.find((a) => a.email === email)?.provider === "outlook";
function defaultCalendar() {
  const can = writableCalendars();
  return can.find((c) => c.href === settings.defaultCalendar) || visibleCalendars().find((c) => !c.read_only) || can[0] || null;
}

// ---------- switching between Mail, Calendar and Contacts ----------

function setAppMode(mode) {
  const app = $("app");
  app.classList.toggle("mode-cal", mode === "calendar");
  app.classList.toggle("mode-contacts", mode === "contacts");
  app.dataset.mode = mode;
  for (const b of document.querySelectorAll(".app-switch button")) {
    b.classList.toggle("active", b.dataset.mode === mode);
    b.setAttribute("aria-pressed", String(b.dataset.mode === mode));
  }
  placeSwitchPill(true);
  if (mode === "mail" && typeof placeFolderPill === "function") requestAnimationFrame(() => placeFolderPill(true));
  const prev = app.dataset.prevMode;
  app.dataset.prevMode = mode;
  if (prev && prev !== mode) animateModeChange(mode);
  document.querySelector(".sidebar-head .brand").textContent = mode === "calendar" ? "Calendar" : mode === "contacts" ? "Contacts" : "Mail";
  $("btn-compose").title = mode === "calendar" ? "New event" : mode === "contacts" ? "New contact" : "New message (N)";
  // A pencil writes a message; a plus adds an event or a contact.
  $("btn-compose").querySelector("svg").innerHTML = mode === "mail" ? '<path d="M4 20h4l10.5-10.5-4-4L4 16v4zM16 4l4 4"/>' : '<path d="M12 5v14M5 12h14"/>';
  $("btn-compose").setAttribute("aria-label", $("btn-compose").title);
}

function showMail() { setAppMode("mail"); }

// ---------- switch animation ----------

const fewerAnimations = matchMedia("(prefers-reduced-motion: reduce)");

/** Puts the sliding highlight under the active section. The buttons share the row by
 * flex-grow (the active one 2.2, the others 1), so its final place can be worked out
 * now, while the buttons are still growing and shrinking towards it. */
function placeSwitchPill(animate) {
  const sw = document.querySelector(".app-switch");
  const pill = sw?.querySelector(".app-switch-pill");
  if (!pill) return;
  const buttons = [...sw.querySelectorAll("button[data-mode]")];
  const cs = getComputedStyle(sw);
  const pad = parseFloat(cs.paddingLeft) || 0;
  const gap = parseFloat(cs.columnGap) || 0;
  const inner = sw.clientWidth - pad - (parseFloat(cs.paddingRight) || 0) - gap * (buttons.length - 1);
  const grow = buttons.map((b) => (b.classList.contains("active") ? 2.2 : 1));
  // Each button's own padding comes first; flex-grow shares out what is left.
  const bcs = getComputedStyle(buttons[0]);
  const bpad = (parseFloat(bcs.paddingLeft) || 0) + (parseFloat(bcs.paddingRight) || 0);
  const unit = (inner - bpad * buttons.length) / grow.reduce((a, b) => a + b, 0);
  const widthOf = (k) => grow[k] * unit + bpad;
  let left = pad;
  const i = buttons.findIndex((b) => b.classList.contains("active"));
  if (i < 0) return;
  for (let k = 0; k < i; k++) left += widthOf(k) + gap;
  if (!animate || fewerAnimations.matches) pill.style.transition = "none";
  pill.style.transform = `translateX(${left}px)`;
  pill.style.width = `${widthOf(i)}px`;
  if (pill.style.transition) { void pill.offsetWidth; pill.style.transition = ""; }
}
{
  const sw = document.querySelector(".app-switch");
  if (sw && window.ResizeObserver) new ResizeObserver(() => placeSwitchPill(false)).observe(sw);
  requestAnimationFrame(() => placeSwitchPill(false));
}

/** Fades the section that just opened in, with a small rise. */
function animateModeChange(mode) {
  if (fewerAnimations.matches || !Element.prototype.animate) return;
  const parts = mode === "calendar" ? ["#calendar-view", "#cal-side"]
    : mode === "contacts" ? ["#contacts-view", "#contacts-side"]
    : ["#app .list-pane", "#app .reader-pane", "#app .folders"];
  parts.forEach((sel, n) => {
    const el = document.querySelector(sel);
    if (!el) return;
    el.animate([{ opacity: 0, transform: "translateY(6px)" }, { opacity: 1, transform: "none" }],
      { duration: 240, delay: n * 30, easing: "cubic-bezier(.2,.8,.2,1)", fill: "backwards" });
  });
  const brand = document.querySelector(".sidebar-head .brand");
  brand?.animate([{ opacity: 0, transform: "translateX(-4px)" }, { opacity: 1, transform: "none" }], { duration: 200, easing: "ease-out" });
}

async function showCalendar() {
  closeMenus();
  setAppMode("calendar");
  renderCalendarShell();
  if (!cal.loadedCalendars) await loadCalendars();
  await loadEvents();
}

document.querySelector(".app-switch")?.addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-mode]");
  if (!b) return;
  if (b.dataset.mode === "calendar") showCalendar();
  else if (b.dataset.mode === "contacts" && typeof showContactsView === "function") showContactsView();
  else showMail();
});

// The compose button makes an event (or a contact) in those views.
$("btn-compose").addEventListener("click", (ev) => {
  const mode = $("app").dataset.mode;
  if (mode === "calendar") { ev.stopImmediatePropagation(); openEventEditor(null, { day: cal.view === "month" ? cal.cursor : null }); }
}, true);

// ---------- loading ----------

async function loadCalendars() {
  try {
    const r = await rawInvoke("calendar_list");
    cal.calendars = r.calendars || [];
    cal.listError = r.error || null; // one account's calendars may be missing while others work
    cal.error = r.error || null;
    cal.loadedCalendars = true;
  } catch (e) {
    cal.error = String(e);
  }
  renderCalSidebar();
}

function visibleRange() {
  const c = cal.cursor;
  if (cal.view === "day") return [startOfDay(c), addDays(startOfDay(c), 1)];
  const ws = weekStart();
  if (cal.view === "week") {
    const s = addDays(startOfDay(c), -((c.getDay() - ws + 7) % 7));
    return [s, addDays(s, 7)];
  }
  const first = new Date(c.getFullYear(), c.getMonth(), 1);
  const s = addDays(first, -((first.getDay() - ws + 7) % 7));
  return [s, addDays(s, 42)];
}

async function loadEvents() {
  const [from, to] = visibleRange();
  cal.range = [from, to];
  const seq = ++cal.seq;
  renderCalendarBody();
  const cals = visibleCalendars();
  if (!cals.length) { cal.events = []; renderCalendarBody(); return; }
  $("cal-status").textContent = "Updating…";
  try {
    const r = await rawInvoke("calendar_events", { calendars: cals, start: icalUtc(from), end: icalUtc(to) });
    if (seq !== cal.seq) return;
    cal.events = r.events || [];
    cal.error = r.error || cal.listError || null;
  } catch (e) {
    if (seq !== cal.seq) return;
    cal.error = String(e);
  }
  $("cal-status").textContent = cal.error ? (/Sign In Again/.test(cal.error) ? cal.error : "Some calendars couldn't be updated. Showing saved events.") : "";
  $("cal-status").title = cal.error || "";
  renderCalendarBody();
}

// ---------- drawing ----------

function renderCalendarShell() {
  const view = $("calendar-view");
  if (view.dataset.built) { renderCalHeader(); return; }
  view.dataset.built = "1";
  view.innerHTML = `
    <header class="cal-head">
      <div class="cal-nav">
        <button type="button" class="icon-btn" id="cal-prev" title="Previous" aria-label="Previous"><svg viewBox="0 0 24 24"><path d="M15 6l-6 6 6 6"/></svg></button>
        <button type="button" class="btn secondary small-btn" id="cal-today">Today</button>
        <button type="button" class="icon-btn" id="cal-next" title="Next" aria-label="Next"><svg viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg></button>
      </div>
      <h2 id="cal-title"></h2>
      <span id="cal-status" class="muted small" role="status"></span>
      <div class="seg" role="tablist" aria-label="Calendar view">
        <button type="button" role="tab" data-view="day">Day</button>
        <button type="button" role="tab" data-view="week">Week</button>
        <button type="button" role="tab" data-view="month">Month</button>
      </div>
    </header>
    <div id="cal-body" class="cal-body"></div>`;
  $("cal-prev").addEventListener("click", () => moveCursor(-1));
  $("cal-next").addEventListener("click", () => moveCursor(1));
  $("cal-today").addEventListener("click", () => { cal.cursor = startOfDay(new Date()); loadEvents(); renderCalHeader(); });
  view.querySelector(".seg").addEventListener("click", (ev) => {
    const b = ev.target.closest("[data-view]");
    if (!b) return;
    cal.view = b.dataset.view;
    renderCalHeader();
    loadEvents();
  });
  view.addEventListener("keydown", (ev) => {
    if (ev.target.matches("input, textarea, select")) return;
    if (ev.key === "ArrowLeft") { moveCursor(-1); ev.preventDefault(); }
    else if (ev.key === "ArrowRight") { moveCursor(1); ev.preventDefault(); }
    else if (ev.key === "t" || ev.key === "T") { cal.cursor = startOfDay(new Date()); renderCalHeader(); loadEvents(); }
    else if (ev.key === "d") { cal.view = "day"; renderCalHeader(); loadEvents(); }
    else if (ev.key === "w") { cal.view = "week"; renderCalHeader(); loadEvents(); }
    else if (ev.key === "m") { cal.view = "month"; renderCalHeader(); loadEvents(); }
    else if (ev.key === "n") { openEventEditor(null, {}); ev.preventDefault(); }
  });
  view.tabIndex = -1;
  renderCalHeader();
}

function moveCursor(dir) {
  const c = cal.cursor;
  cal.cursor = cal.view === "month" ? new Date(c.getFullYear(), c.getMonth() + dir, 1) : addDays(c, dir * (cal.view === "week" ? 7 : 1));
  renderCalHeader();
  loadEvents();
}

function renderCalHeader() {
  const c = cal.cursor;
  let title;
  if (cal.view === "month") title = c.toLocaleDateString([], { month: "long", year: "numeric" });
  else if (cal.view === "day") title = fmtDay(c, { weekday: "long", month: "long", day: "numeric", year: "numeric" });
  else {
    const [s] = visibleRange();
    const e = addDays(s, 6);
    title = s.getMonth() === e.getMonth()
      ? `${s.toLocaleDateString([], { month: "long" })} ${s.getDate()} – ${e.getDate()}, ${e.getFullYear()}`
      : `${s.toLocaleDateString([], { month: "short", day: "numeric" })} – ${e.toLocaleDateString([], { month: "short", day: "numeric", year: "numeric" })}`;
  }
  $("cal-title").textContent = title;
  for (const b of $("calendar-view").querySelectorAll(".seg [data-view]")) {
    b.classList.toggle("active", b.dataset.view === cal.view);
    b.setAttribute("aria-selected", String(b.dataset.view === cal.view));
  }
  renderMiniMonth();
}

function eventsOnDay(day) {
  const s = day, e = addDays(day, 1);
  return cal.events.filter((ev) => { const [a, b] = eventSpan(ev); return a < e && b > s; });
}

function sortForDay(list) {
  return list.slice().sort((a, b) => (b.all_day - a.all_day) || (parseWhen(a.start) - parseWhen(b.start)) || a.title.localeCompare(b.title));
}

function renderCalendarBody() {
  const body = $("cal-body");
  if (!body) return;
  if (!cal.calendars.length && cal.loadedCalendars) {
    body.replaceChildren(el("div", "cal-empty", cal.error
      ? "Couldn't load your calendars: " + cal.error
      : "None of your accounts has a calendar here yet. iCloud, Outlook / Microsoft 365, Yahoo, Fastmail and CalDAV servers work: add one in Settings › Accounts."));
    return;
  }
  if (cal.view === "month") renderMonth(body); else renderTimeGrid(body, cal.view === "week" ? 7 : 1);
}

function chip(ev, day) {
  const [s] = eventSpan(ev);
  const c = el("button", "cal-chip" + (ev.all_day ? " allday" : ""));
  c.type = "button";
  c.style.setProperty("--c", colorOf(ev));
  const time = !ev.all_day && sameDay(s, day) ? fmtTime(s) + " " : "";
  c.append(el("span", "chip-dot"), el("span", "chip-text", time + (ev.title || "(no title)")));
  c.title = `${ev.title || "(no title)"}\n${eventWhenText(ev)}${ev.location ? "\n" + ev.location : ""}`;
  c.addEventListener("click", (e) => { e.stopPropagation(); openEventEditor(ev); });
  return c;
}

function renderMonth(body) {
  const [from] = cal.range || visibleRange();
  const grid = el("div", "month-grid");
  const ws = weekStart();
  for (let i = 0; i < 7; i++) grid.append(el("div", "month-dow", addDays(from, i).toLocaleDateString([], { weekday: "short" })));
  const today = startOfDay(new Date());
  for (let i = 0; i < 42; i++) {
    const day = addDays(from, i);
    const cell = el("div", "month-cell" + (day.getMonth() !== cal.cursor.getMonth() ? " other" : "") + (sameDay(day, today) ? " today" : ""));
    cell.setAttribute("role", "gridcell");
    const num = el("button", "month-num", String(day.getDate()));
    num.type = "button";
    num.title = "Show this day";
    num.addEventListener("click", (e) => { e.stopPropagation(); cal.cursor = day; cal.view = "day"; renderCalHeader(); loadEvents(); });
    cell.append(num);
    const list = sortForDay(eventsOnDay(day));
    const max = 3;
    for (const ev of list.slice(0, list.length > max + 1 ? max : max + 1)) cell.append(chip(ev, day));
    if (list.length > max + 1) {
      const more = el("button", "cal-more", `${list.length - max} more`);
      more.type = "button";
      more.addEventListener("click", (e) => { e.stopPropagation(); cal.cursor = day; cal.view = "day"; renderCalHeader(); loadEvents(); });
      cell.append(more);
    }
    cell.addEventListener("click", () => openEventEditor(null, { day }));
    grid.append(cell);
  }
  void ws;
  body.replaceChildren(grid);
}

const HOUR_PX = 48;

/** Side-by-side columns for events that overlap in time. */
function layoutDay(list) {
  const items = list.map((ev) => { const [s, e] = eventSpan(ev); return { ev, s, e }; }).sort((a, b) => a.s - b.s || b.e - a.e);
  const out = [];
  let group = [], groupEnd = 0;
  const flush = () => {
    const cols = [];
    for (const it of group) {
      let c = cols.findIndex((end) => end <= it.s);
      if (c < 0) { c = cols.length; cols.push(0); }
      cols[c] = it.e;
      it.col = c;
    }
    for (const it of group) { it.cols = cols.length; out.push(it); }
    group = [];
  };
  for (const it of items) {
    if (group.length && it.s >= groupEnd) flush();
    group.push(it);
    groupEnd = Math.max(groupEnd, +it.e);
  }
  if (group.length) flush();
  return out;
}

function renderTimeGrid(body, days) {
  const [from] = cal.range || visibleRange();
  const wrap = el("div", "tg");
  wrap.style.setProperty("--days", days);
  const head = el("div", "tg-head");
  head.append(el("div", "tg-gutter"));
  const allday = el("div", "tg-allday");
  allday.append(el("div", "tg-gutter small muted", "all-day"));
  const today = startOfDay(new Date());
  for (let i = 0; i < days; i++) {
    const day = addDays(from, i);
    const h = el("div", "tg-dayhead" + (sameDay(day, today) ? " today" : ""));
    h.append(el("span", "dow", day.toLocaleDateString([], { weekday: "short" })), el("span", "dnum", String(day.getDate())));
    head.append(h);
    const ad = el("div", "tg-adcell");
    for (const ev of sortForDay(eventsOnDay(day)).filter((x) => x.all_day || eventSpan(x)[1] - eventSpan(x)[0] >= DAY_MS)) ad.append(chip(ev, day));
    ad.addEventListener("click", () => openEventEditor(null, { day, allDay: true }));
    allday.append(ad);
  }
  const scroller = el("div", "tg-scroll");
  const grid = el("div", "tg-grid");
  const gutter = el("div", "tg-hours");
  for (let h = 0; h < 24; h++) gutter.append(el("div", "tg-hour", h ? new Date(2000, 0, 1, h).toLocaleTimeString([], { hour: "numeric" }) : ""));
  grid.append(gutter);
  for (let i = 0; i < days; i++) {
    const day = addDays(from, i);
    const col = el("div", "tg-col" + (sameDay(day, today) ? " today" : ""));
    col.addEventListener("click", (e) => {
      if (e.target !== col) return;
      const r = col.getBoundingClientRect();
      const mins = Math.max(0, Math.min(23.5 * 60, Math.floor(((e.clientY - r.top) / HOUR_PX) * 2) * 30));
      const start = new Date(day.getFullYear(), day.getMonth(), day.getDate(), Math.floor(mins / 60), mins % 60);
      openEventEditor(null, { start });
    });
    const timed = eventsOnDay(day).filter((x) => !x.all_day && eventSpan(x)[1] - eventSpan(x)[0] < DAY_MS);
    for (const it of layoutDay(timed)) {
      const s = Math.max(it.s, day), e = Math.min(it.e, addDays(day, 1));
      const top = ((s - day) / 3600000) * HOUR_PX;
      const height = Math.max(18, ((e - s) / 3600000) * HOUR_PX - 2);
      const b = el("button", "tg-event");
      b.type = "button";
      b.style.cssText = `top:${top}px;height:${height}px;left:calc(${(it.col / it.cols) * 100}% + 2px);width:calc(${100 / it.cols}% - 4px);--c:${colorOf(it.ev)}`;
      b.append(el("span", "ev-title", it.ev.title || "(no title)"), el("span", "ev-time", `${fmtTime(it.s)} – ${fmtTime(it.e)}${it.ev.location ? " · " + it.ev.location : ""}`));
      b.title = `${it.ev.title || "(no title)"}\n${eventWhenText(it.ev)}`;
      b.addEventListener("click", (ev) => { ev.stopPropagation(); openEventEditor(it.ev); });
      col.append(b);
    }
    if (sameDay(day, today)) {
      const now = new Date();
      const line = el("div", "tg-now");
      line.style.top = `${((now - day) / 3600000) * HOUR_PX}px`;
      col.append(line);
    }
    grid.append(col);
  }
  scroller.append(grid);
  wrap.append(head, allday, scroller);
  body.replaceChildren(wrap);
  // Line the day headings up with the columns when the hours show a scrollbar.
  const sbw = scroller.offsetWidth - scroller.clientWidth;
  head.style.paddingRight = allday.style.paddingRight = sbw + "px";
  // Start the day at 7 AM (or just before the first event).
  const first = cal.events.filter((x) => !x.all_day).map((x) => eventSpan(x)[0]).filter((d) => d >= from && d < addDays(from, days)).map((d) => d.getHours());
  scroller.scrollTop = Math.max(0, (Math.min(7, ...first) - 0.5) * HOUR_PX);
}

// ---------- sidebar: mini month and calendar list ----------

function renderCalSidebar() {
  const side = $("cal-side");
  if (!side) return;
  side.replaceChildren();
  const mini = el("div", "mini-month");
  mini.id = "mini-month";
  side.append(mini);
  renderMiniMonth();
  side.append(el("div", "section-label", "Calendars"));
  const byAcct = new Map();
  for (const c of cal.calendars) { if (!byAcct.has(c.account)) byAcct.set(c.account, []); byAcct.get(c.account).push(c); }
  const hidden = hiddenCals();
  for (const [acct, list] of byAcct) {
    if (byAcct.size > 1) side.append(el("div", "account-head", accountLabel(acct)));
    for (const c of list) {
      const row = el("label", "cal-item");
      const box = el("input");
      box.type = "checkbox";
      box.checked = !hidden.has(c.href);
      box.style.setProperty("--c", c.color);
      box.addEventListener("change", () => {
        const h = hiddenCals();
        box.checked ? h.delete(c.href) : h.add(c.href);
        settings.hiddenCalendars = [...h];
        saveSettings();
        loadEvents();
      });
      row.append(box, el("span", "name", c.name));
      side.append(row);
    }
  }
  if (!cal.calendars.length && cal.loadedCalendars) side.append(el("div", "muted small cal-side-note", "No calendars."));
}

function renderMiniMonth() {
  const mini = $("mini-month");
  if (!mini) return;
  const c = cal.cursor;
  const first = new Date(c.getFullYear(), c.getMonth(), 1);
  const ws = weekStart();
  const start = addDays(first, -((first.getDay() - ws + 7) % 7));
  const today = startOfDay(new Date());
  const [rs, re] = visibleRange();
  mini.replaceChildren();
  const head = el("div", "mini-head");
  const prev = el("button", "mini-nav", "‹"); prev.type = "button"; prev.title = "Previous month";
  const next = el("button", "mini-nav", "›"); next.type = "button"; next.title = "Next month";
  prev.addEventListener("click", () => { cal.cursor = new Date(c.getFullYear(), c.getMonth() - 1, 1); renderCalHeader(); loadEvents(); });
  next.addEventListener("click", () => { cal.cursor = new Date(c.getFullYear(), c.getMonth() + 1, 1); renderCalHeader(); loadEvents(); });
  head.append(prev, el("span", "mini-title", c.toLocaleDateString([], { month: "long", year: "numeric" })), next);
  mini.append(head);
  const grid = el("div", "mini-grid");
  for (let i = 0; i < 7; i++) grid.append(el("span", "mini-dow", addDays(start, i).toLocaleDateString([], { weekday: "narrow" })));
  for (let i = 0; i < 42; i++) {
    const d = addDays(start, i);
    const b = el("button", "mini-day" + (d.getMonth() !== c.getMonth() ? " other" : "") + (sameDay(d, today) ? " today" : "") + (d >= rs && d < re && cal.view !== "month" ? " inrange" : ""));
    b.type = "button";
    b.textContent = d.getDate();
    b.addEventListener("click", () => { cal.cursor = d; if (cal.view === "month") cal.view = "day"; renderCalHeader(); loadEvents(); });
    grid.append(b);
  }
  mini.append(grid);
}

// ---------- event editor ----------

function toLocalInput(d) { return `${isoDate(d)}T${pad2(d.getHours())}:${pad2(d.getMinutes())}`; }
function fromLocalInput(v) { const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(v); return m ? new Date(+m[1], +m[2] - 1, +m[3], +m[4], +m[5]) : new Date(NaN); }
function fromDateInput(v) { const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(v); return m ? new Date(+m[1], +m[2] - 1, +m[3]) : new Date(NaN); }

function buildEditor() {
  if ($("event-editor")) return;
  const d = el("div", "modal hidden");
  d.id = "event-editor";
  d.setAttribute("role", "dialog");
  d.setAttribute("aria-modal", "true");
  d.setAttribute("aria-labelledby", "ev-heading");
  d.innerHTML = `
    <form class="modal-card ev-card" id="ev-form">
      <h3 id="ev-heading">New Event</h3>
      <input id="ev-title" class="ev-title" type="text" placeholder="Title" aria-label="Title" autocomplete="off" />
      <input id="ev-location" type="text" placeholder="Location" aria-label="Location" autocomplete="off" />
      <label class="ev-row"><input id="ev-allday" type="checkbox" /> All day</label>
      <div class="ev-times">
        <label>Starts <input id="ev-start" type="datetime-local" /></label>
        <label>Ends <input id="ev-end" type="datetime-local" /></label>
      </div>
      <div class="ev-repeat muted small hidden" id="ev-repeat">This event repeats. You can change its title, place and notes here; its times are kept for every occurrence.</div>
      <label class="ev-row">Calendar <select id="ev-cal"></select></label>
      <textarea id="ev-notes" rows="4" placeholder="Notes" aria-label="Notes"></textarea>
      <div class="ev-people muted small hidden" id="ev-people"></div>
      <p id="ev-error" class="error hidden" role="alert"></p>
      <div class="modal-actions">
        <button type="button" class="btn danger-outline hidden" id="ev-delete">Delete</button>
        <span class="spacer"></span>
        <button type="button" class="btn" id="ev-cancel">Cancel</button>
        <button type="submit" class="btn primary" id="ev-save">Save</button>
      </div>
    </form>`;
  document.body.append(d);
  $("ev-allday").addEventListener("change", () => switchAllDay($("ev-allday").checked));
  $("ev-start").addEventListener("change", () => {
    // Keep the length when the start moves.
    const allDay = $("ev-allday").checked;
    const parse = allDay ? fromDateInput : fromLocalInput;
    const s = parse($("ev-start").value), e = parse($("ev-end").value);
    const len = editorState.len || (allDay ? 0 : 3600000);
    if (!isNaN(s) && (isNaN(e) || e < s || editorState.len)) {
      const ne = new Date(s.getTime() + len);
      $("ev-end").value = allDay ? isoDate(ne) : toLocalInput(ne);
    }
  });
  $("ev-end").addEventListener("change", () => {
    const allDay = $("ev-allday").checked;
    const parse = allDay ? fromDateInput : fromLocalInput;
    const s = parse($("ev-start").value), e = parse($("ev-end").value);
    if (!isNaN(s) && !isNaN(e)) editorState.len = Math.max(0, e - s);
  });
  $("ev-cancel").addEventListener("click", closeEventEditor);
  d.addEventListener("keydown", (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); closeEventEditor(); } });
  d.addEventListener("mousedown", (ev) => { if (ev.target === d) closeEventEditor(); });
  $("ev-form").addEventListener("submit", (ev) => { ev.preventDefault(); saveEvent(); });
  $("ev-delete").addEventListener("click", deleteEvent);
}

const editorState = { ev: null, len: 0 };

function switchAllDay(on) {
  const s = on ? fromLocalInput($("ev-start").value) : fromDateInput($("ev-start").value);
  const e = on ? fromLocalInput($("ev-end").value) : fromDateInput($("ev-end").value);
  for (const id of ["ev-start", "ev-end"]) $(id).type = on ? "date" : "datetime-local";
  if (on) {
    $("ev-start").value = isoDate(isNaN(s) ? new Date() : s);
    $("ev-end").value = isoDate(isNaN(e) ? (isNaN(s) ? new Date() : s) : e);
    editorState.len = 0;
  } else {
    const base = isNaN(s) ? new Date() : s;
    const start = new Date(base.getFullYear(), base.getMonth(), base.getDate(), 9, 0);
    $("ev-start").value = toLocalInput(start);
    $("ev-end").value = toLocalInput(new Date(start.getTime() + 3600000));
    editorState.len = 3600000;
  }
}

function openEventEditor(ev, opts = {}) {
  if (!cal.calendars.length) return toast(cal.error ? "Calendar isn't available: " + cal.error : "Add an account with a calendar in Settings › Accounts");
  const fixed = !!ev && !!calendarOf(ev)?.read_only;
  if (!ev && !writableCalendars().length) return toast("These calendars can only be viewed");
  buildEditor();
  editorState.ev = ev;
  const isNew = !ev;
  $("ev-heading").textContent = isNew ? "New Event" : "Event";
  $("ev-title").value = ev?.title || "";
  $("ev-location").value = ev?.location || "";
  $("ev-notes").value = ev?.notes || "";
  const sel = $("ev-cal");
  sel.replaceChildren(...cal.calendars.filter((c) => !c.read_only || c.href === ev?.calendar).map((c) => {
    const o = el("option", null, cal.calendars.some((x) => x.account !== c.account) ? `${c.name} (${accountLabel(c.account)})` : c.name);
    o.value = c.href;
    return o;
  }));
  sel.value = ev?.calendar || defaultCalendar()?.href || "";
  // An event can't move to another account's calendar, and Outlook's can't move at all.
  for (const o of sel.options) o.disabled = !!ev && o.value !== ev.calendar && (isOutlook(calendarOf(ev)?.account) || cal.calendars.find((c) => c.href === o.value)?.account !== calendarOf(ev)?.account);
  let allDay, s, e;
  if (ev) {
    [s, e] = eventSpan(ev);
    allDay = ev.all_day;
  } else if (opts.start) {
    s = opts.start; e = new Date(s.getTime() + 3600000); allDay = false;
  } else {
    const day = opts.day || cal.cursor;
    allDay = !!opts.allDay;
    const now = new Date();
    const hour = sameDay(day, now) ? Math.min(22, now.getHours() + 1) : 9;
    s = allDay ? startOfDay(day) : new Date(day.getFullYear(), day.getMonth(), day.getDate(), hour, 0);
    e = allDay ? addDays(startOfDay(day), 1) : new Date(s.getTime() + 3600000);
  }
  $("ev-allday").checked = allDay;
  for (const id of ["ev-start", "ev-end"]) $(id).type = allDay ? "date" : "datetime-local";
  $("ev-start").value = allDay ? isoDate(s) : toLocalInput(s);
  $("ev-end").value = allDay ? isoDate(addDays(e, -1)) : toLocalInput(e);
  editorState.len = allDay ? addDays(e, -1) - s : e - s;
  const repeating = !!ev?.recurring;
  $("ev-repeat").classList.toggle("hidden", !repeating);
  for (const id of ["ev-start", "ev-end", "ev-allday"]) $(id).disabled = repeating;
  const people = $("ev-people");
  const guests = ev?.attendees || [];
  people.classList.toggle("hidden", !guests.length && !ev?.organizer);
  if (guests.length || ev?.organizer) {
    const word = { ACCEPTED: "going", DECLINED: "not going", TENTATIVE: "maybe", "NEEDS-ACTION": "no answer yet" };
    people.textContent = [
      ev.organizer ? `Organizer: ${ev.organizer.name || ev.organizer.email}` : "",
      guests.length ? "Guests: " + guests.map((g) => `${g.name || g.email} (${word[g.status] || g.status.toLowerCase()})`).join(", ") : "",
    ].filter(Boolean).join(" · ");
  }
  $("ev-delete").classList.toggle("hidden", isNew || fixed);
  $("ev-save").classList.toggle("hidden", fixed);
  $("ev-delete").textContent = repeating ? "Delete Series" : "Delete";
  $("ev-error").classList.add("hidden");
  rememberFocus();
  $("event-editor").classList.remove("hidden");
  $("ev-title").focus();
}

function closeEventEditor() {
  const d = $("event-editor");
  if (!d || d.classList.contains("hidden")) return;
  d.classList.add("hidden");
  restoreFocus();
}

function editorError(text) {
  $("ev-error").textContent = text;
  $("ev-error").classList.remove("hidden");
}

async function saveEvent() {
  const ev = editorState.ev;
  const allDay = $("ev-allday").checked;
  let start, end;
  if (allDay) {
    const s = fromDateInput($("ev-start").value), e = fromDateInput($("ev-end").value);
    if (isNaN(s) || isNaN(e)) return editorError("Pick the days of the event.");
    if (e < s) return editorError("The event ends before it starts.");
    start = isoDate(s); end = isoDate(addDays(e, 1));
  } else {
    const s = fromLocalInput($("ev-start").value), e = fromLocalInput($("ev-end").value);
    if (isNaN(s) || isNaN(e)) return editorError("Pick when the event starts and ends.");
    if (e < s) return editorError("The event ends before it starts.");
    start = isoUtc(s); end = isoUtc(e);
  }
  const title = $("ev-title").value.trim();
  if (!title) return editorError("Give the event a title.");
  const target = cal.calendars.find((c) => c.href === $("ev-cal").value) || defaultCalendar();
  if (!target) return editorError("There's no calendar to save to.");
  const input = { title, start, end, all_day: allDay, location: $("ev-location").value.trim(), notes: $("ev-notes").value, keep_times: !!ev?.recurring };
  $("ev-save").disabled = true;
  try {
    if (ev) {
      const own = calendarOf(ev);
      await rawInvoke("calendar_save", { account: own?.account || target.account, calendar: ev.calendar, href: ev.href, input, moveTo: target.href !== ev.calendar ? target.href : null });
    } else {
      await rawInvoke("calendar_save", { account: target.account, calendar: target.href, href: null, input, moveTo: null });
      settings.defaultCalendar = target.href;
      saveSettings();
    }
    closeEventEditor();
    toast(ev ? "Event saved" : "Event added");
    loadEvents();
  } catch (e) {
    editorError(String(e));
  } finally {
    $("ev-save").disabled = false;
  }
}

async function deleteEvent() {
  const ev = editorState.ev;
  if (!ev) return;
  const body = ev.recurring ? "Every occurrence of this repeating event is removed from your calendar on all your devices." : "It's removed from your calendar on all your devices.";
  if (!(await askConfirm(`Delete “${ev.title || "this event"}”?`, body, ev.recurring ? "Delete Series" : "Delete"))) return;
  try {
    await rawInvoke("calendar_delete", { account: calendarOf(ev)?.account, href: ev.href, etag: ev.etag || "" });
    closeEventEditor();
    toast("Event deleted");
    cal.events = cal.events.filter((x) => x.href !== ev.href);
    renderCalendarBody();
    loadEvents();
  } catch (e) {
    editorError(String(e));
  }
}

// ---------- invitations in mail ----------

const ICON_CAL = '<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/>';

function inviteAnswers() { if (!settings.inviteAnswers || typeof settings.inviteAnswers !== "object") settings.inviteAnswers = {}; return settings.inviteAnswers; }

/** Parses just what the card needs from the iCalendar text (the full reading is done in Rust). */
function readInvite(text) {
  const lines = text.replace(/\r?\n[ \t]/g, "").split(/\r?\n/);
  const get = (name) => lines.find((l) => l.toUpperCase().startsWith(name + ":") || l.toUpperCase().startsWith(name + ";"));
  const valueOf = (line) => {
    if (!line) return "";
    let q = false;
    for (let i = 0; i < line.length; i++) { if (line[i] === '"') q = !q; else if (line[i] === ":" && !q) return line.slice(i + 1); }
    return "";
  };
  const unesc = (s) => s.replace(/\\n/gi, "\n").replace(/\\([,;\\])/g, "$1");
  const when = (line) => {
    const v = valueOf(line).trim();
    const m = /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})?(Z)?)?/.exec(v);
    if (!m) return null;
    return { iso: m[4] ? `${m[1]}-${m[2]}-${m[3]}T${m[4]}:${m[5]}:${m[6] || "00"}${m[7] || ""}` : `${m[1]}-${m[2]}-${m[3]}`, allDay: !m[4] };
  };
  const method = valueOf(get("METHOD")).trim().toUpperCase();
  const start = when(get("DTSTART"));
  let end = when(get("DTEND"));
  const dur = valueOf(get("DURATION")).trim();
  if (!end && start) {
    const secs = (/(\d+)W/.exec(dur)?.[1] || 0) * 604800 + (/(\d+)D/.exec(dur)?.[1] || 0) * 86400 + (/T.*?(\d+)H/.exec(dur)?.[1] || 0) * 3600 + (/T.*?(\d+)M/.exec(dur)?.[1] || 0) * 60;
    const s = parseWhen(start.iso);
    const e = new Date(s.getTime() + (secs || (start.allDay ? 86400 : 3600)) * 1000);
    end = { iso: start.allDay ? isoDate(e) : isoUtc(e), allDay: start.allDay };
  }
  const person = (line) => {
    if (!line) return null;
    const cn = /;CN=("([^"]*)"|[^;:]*)/i.exec(line);
    const ps = /;PARTSTAT=([^;:]*)/i.exec(line);
    return { name: cn ? (cn[2] ?? cn[1]) : "", email: valueOf(line).replace(/^mailto:/i, "").trim(), status: ps ? ps[1].toUpperCase() : "" };
  };
  return {
    method,
    uid: valueOf(get("UID")).trim(),
    title: unesc(valueOf(get("SUMMARY"))) || "(no title)",
    location: unesc(valueOf(get("LOCATION"))),
    start: start?.iso || "", end: end?.iso || "", all_day: !!start?.allDay,
    organizer: person(get("ORGANIZER")),
    attendees: lines.filter((l) => /^ATTENDEE[;:]/i.test(l)).map(person),
  };
}

function inviteCard(m) {
  const inv = readInvite(m.calendar);
  const card = el("div", "invite-card");
  const icon = el("div", "invite-icon");
  icon.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true">${ICON_CAL}</svg>`;
  const main = el("div", "invite-main");
  const when = inv.start ? eventWhenText({ start: inv.start, end: inv.end, all_day: inv.all_day }) : "";
  main.append(el("div", "invite-title", inv.title));
  if (when) main.append(el("div", "invite-when", when));
  if (inv.location) main.append(el("div", "invite-where muted small", inv.location));
  if (inv.organizer?.email) main.append(el("div", "muted small", "From " + (inv.organizer.name || inv.organizer.email)));
  card.append(icon, main);
  if (inv.method === "CANCEL") {
    card.classList.add("cancelled");
    main.append(el("div", "invite-state", "This event was canceled."));
    return card;
  }
  if (inv.method === "REPLY") {
    const a = inv.attendees[0];
    const word = { ACCEPTED: "accepted", DECLINED: "declined", TENTATIVE: "said maybe to" }[a?.status] || "answered";
    main.append(el("div", "invite-state", `${a?.name || a?.email || "Someone"} ${word} this invitation.`));
    return card;
  }
  const mine = myAddresses();
  const meAtt = inv.attendees.find((a) => mine.includes((a.email || "").toLowerCase()));
  const me = meAtt?.email || m.to?.map(emailOf).find((e) => mine.includes(e.toLowerCase())) || state.acct;
  const answered = inviteAnswers()[inv.uid];
  const actions = el("div", "invite-actions");
  const stateLine = el("div", "invite-state");
  const showState = (p) => {
    stateLine.textContent = p ? { ACCEPTED: "You're going.", TENTATIVE: "You said maybe.", DECLINED: "You declined." }[p] : "";
    for (const b of actions.querySelectorAll("button")) b.classList.toggle("chosen", b.dataset.p === p);
  };
  const tell = el("label", "invite-tell small");
  const tellBox = el("input");
  tellBox.type = "checkbox";
  tellBox.checked = true;
  tell.append(tellBox, document.createTextNode(" Let the organizer know"));
  for (const [p, label] of [["ACCEPTED", "Accept"], ["TENTATIVE", "Maybe"], ["DECLINED", "Decline"]]) {
    const b = el("button", "btn small-btn " + (p === "ACCEPTED" ? "primary" : "secondary"), label);
    b.type = "button";
    b.dataset.p = p;
    b.addEventListener("click", () => answerInvite(m, inv, me, p, tellBox.checked, actions, showState));
    actions.append(b);
  }
  main.append(actions, tell, stateLine);
  showState(answered);
  return card;
}

async function answerInvite(m, inv, me, partstat, tell, actions, showState) {
  if (!cal.loadedCalendars) await loadCalendars();
  // The calendar of the account the invitation came to, if it has one.
  const owner = m._acct || state.acct;
  const usual = defaultCalendar();
  const target = usual?.account === owner ? usual : writableCalendars().find((c) => c.account === owner) || usual;
  const btns = [...actions.querySelectorAll("button")];
  btns.forEach((b) => (b.disabled = true));
  try {
    const r = await rawInvoke("invite_respond", {
      account: m._acct || state.acct,
      answer: { ics: m.calendar, partstat, me, my_name: settings.fromName || state.account?.display_name || "", calendar: partstat === "DECLINED" ? null : target, send_reply: tell },
    });
    inviteAnswers()[inv.uid] = partstat;
    saveSettings();
    showState(partstat);
    const bits = [];
    if (r.stored) bits.push(`added to ${target?.name || "your calendar"}`);
    if (r.replied) bits.push("the organizer was told");
    toast((bits.length ? bits.join(", ").replace(/^./, (c) => c.toUpperCase()) : "Answer saved") + (r.note ? `. ${r.note}` : ""), 5000);
    if (r.stored && $("app").dataset.mode === "calendar") loadEvents();
  } catch (e) {
    toast("Couldn't answer: " + String(e), 6000);
  } finally {
    btns.forEach((b) => (b.disabled = false));
  }
}
