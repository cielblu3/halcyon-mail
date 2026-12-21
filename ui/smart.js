// Halcyon Mail: smart actions in messages.
// - Highlight a tracking number, address, date or phone number for a quick action.
// - A sign-in code gets a Copy button at the top of the message.
// - Shipping mail gets a package card with a Track button.
// Loaded after app.js, extras.js, calendar.js and contacts.js; shares their globals.
"use strict";

// ---------- tracking numbers ----------

const CARRIERS = {
  ups: { name: "UPS", url: (n) => `https://www.ups.com/track?tracknum=${n}` },
  fedex: { name: "FedEx", url: (n) => `https://www.fedex.com/fedextrack/?trknbr=${n}` },
  usps: { name: "USPS", url: (n) => `https://tools.usps.com/go/TrackConfirmAction?tLabels=${n}` },
  dhl: { name: "DHL", url: (n) => `https://www.dhl.com/global-en/home/tracking/tracking-express.html?submit=1&tracking-id=${n}` },
};

/** The carrier of one tracking number, or null. `hint` is nearby text, used for the
 * formats that could also be some other kind of number (plain 10, 12 or 15 digits). */
function trackingCarrier(raw, hint = "") {
  const n = String(raw).replace(/[\s-]/g, "").toUpperCase();
  const h = hint.toLowerCase();
  if (/^1Z[0-9A-Z]{16}$/.test(n)) return "ups";
  if (/^(94|93|92|95|82)\d{18,20}$/.test(n) || /^[A-Z]{2}\d{9}US$/.test(n)) return "usps";
  if (/^96\d{20}$/.test(n) || /^(\d{12}|\d{15})$/.test(n) && (h.includes("fedex") || !hint)) return "fedex";
  if (/^JD\d{16,18}$/.test(n) || /^\d{10}$/.test(n) && (h.includes("dhl") || !hint)) return "dhl";
  if (/^\d{20}$/.test(n) && h.includes("fedex")) return "fedex";
  return null;
}

/** Tracking numbers written in a piece of text, with their carriers. */
function findTracking(text) {
  const out = [];
  const seen = new Set();
  const lower = text.toLowerCase();
  const re = /\b(1Z[0-9A-Z]{16}|[A-Z]{2}\d{9}US|JD\d{16,18}|\d{10,22})\b/gi;
  for (const m of text.matchAll(re)) {
    const n = m[1].toUpperCase();
    if (seen.has(n)) continue;
    // Plain numbers count only near the carrier's name or the word "tracking".
    const near = lower.slice(Math.max(0, m.index - 160), m.index + n.length + 40);
    const plain = /^\d+$/.test(n);
    if (plain && !/track|shipment|package|parcel|ups|fedex|usps|dhl/.test(near)) continue;
    const carrier = trackingCarrier(n, plain ? near : "");
    if (!carrier) continue;
    seen.add(n);
    out.push({ number: n, carrier });
  }
  return out;
}

// ---------- phone numbers, dates, addresses ----------

function looksLikePhone(t) {
  const s = t.trim();
  if (!/^\+?[\d\s().-]{7,22}$/.test(s)) return false;
  const digits = s.replace(/\D/g, "");
  return digits.length >= 7 && digits.length <= 15 && !/^(19|20)\d\d$/.test(digits);
}

const MONTHS = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const WEEKDAYS = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/** A date (and maybe a time) in a short piece of text, like "Saturday at 8 AM",
 * "Dec 21, 2026 3:30 pm", "21/12/2026" or "tomorrow 15:00". */
function parseSmartDate(text, now = new Date()) {
  const t = text.toLowerCase().replace(/\s+/g, " ").trim();
  if (t.length > 60) return null;
  let day = null;
  let m;
  if (/\btoday\b|\btonight\b/.test(t)) day = new Date(now);
  else if (/\btomorrow\b/.test(t)) day = addDays(new Date(now), 1);
  if (!day && (m = t.match(/\b(jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec)[a-z]*\.? (\d{1,2})(?:st|nd|rd|th)?(?:,? (\d{4}))?/))) {
    day = new Date(m[3] ? +m[3] : now.getFullYear(), MONTHS.indexOf(m[1].slice(0, 3)), +m[2]);
    if (!m[3] && day < startOfDay(now)) day.setFullYear(day.getFullYear() + 1);
  }
  if (!day && (m = t.match(/\b(\d{1,2})(?:st|nd|rd|th)? (?:of )?(jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec)[a-z]*\.?(?:,? (\d{4}))?/))) {
    day = new Date(m[3] ? +m[3] : now.getFullYear(), MONTHS.indexOf(m[2].slice(0, 3)), +m[1]);
    if (!m[3] && day < startOfDay(now)) day.setFullYear(day.getFullYear() + 1);
  }
  if (!day && (m = t.match(/\b(\d{4})-(\d{2})-(\d{2})\b/))) day = new Date(+m[1], +m[2] - 1, +m[3]);
  if (!day && (m = t.match(/\b(\d{1,2})[/.](\d{1,2})[/.](\d{2,4})\b/))) {
    const y = +m[3] < 100 ? 2000 + +m[3] : +m[3];
    // Month first unless that can't be right (13/02/2026), or the PC's date format puts the day first.
    const dayFirst = +m[1] > 12 || (+m[2] <= 12 && new Date(2001, 1, 3).toLocaleDateString().startsWith("3"));
    day = dayFirst ? new Date(y, +m[2] - 1, +m[1]) : new Date(y, +m[1] - 1, +m[2]);
  }
  if (!day && (m = t.match(/\b(?:next |this )?(sun|mon|tue|wed|thu|fri|sat)[a-z]*\b/))) {
    const want = WEEKDAYS.indexOf(m[1]);
    let diff = (want - now.getDay() + 7) % 7;
    if (diff === 0 || t.includes("next ")) diff = diff || 7;
    day = addDays(startOfDay(now), diff);
  }
  // A time on its own ("3:30 pm") means today, or tomorrow if that time has passed.
  const tm = t.match(/\b(\d{1,2})(?::(\d{2}))? ?(am|pm|a\.m\.|p\.m\.)/) || t.match(/\b([01]?\d|2[0-3]):([0-5]\d)\b/);
  if (!day && !tm) return null;
  if (!day) day = new Date(now);
  if (isNaN(day)) return null;
  if (!tm) return { start: startOfDay(day), allDay: true };
  let h = +tm[1] % 24;
  const min = tm[2] ? +tm[2] : 0;
  const ap = tm[3] ? tm[3].replace(/\./g, "") : "";
  if (ap === "pm" && h < 12) h += 12;
  if (ap === "am" && h === 12) h = 0;
  const start = new Date(day.getFullYear(), day.getMonth(), day.getDate(), h, min);
  if (!/\btoday|tomorrow|tonight\b/.test(t) && start < now && start.toDateString() === now.toDateString() && !/\d/.test(t.replace(tm[0], ""))) start.setDate(start.getDate() + 1);
  return { start, allDay: false };
}

const STREET_RE = /\b(street|st|avenue|ave|road|rd|boulevard|blvd|drive|dr|lane|ln|way|court|ct|place|pl|highway|hwy|parkway|pkwy|terrace|ter|circle|cir|square|sq|crescent|close|row)\b\.?/i;
function looksLikeAddress(t) {
  const s = t.replace(/\s+/g, " ").trim();
  if (s.length < 8 || s.length > 160 || !/[a-z]/i.test(s)) return false;
  if (/^\d+[a-z]? [\w'.-]+( [\w'.-]+)*/i.test(s) && STREET_RE.test(s)) return true;
  if (/\b[A-Z]{2} \d{5}(-\d{4})?\b/.test(s)) return true; // "Boulder, CO 80302"
  if (/\b[A-Z]{1,2}\d[A-Z\d]? ?\d[A-Z]{2}\b/.test(s)) return true; // UK postcode
  return false;
}

// ---------- the highlight pop-up ----------

let smartPop = null;

function hideSmartPop() {
  smartPop?.remove();
  smartPop = null;
}

function smartActions(text, m) {
  const t = text.trim();
  const acts = [];
  const compact = t.replace(/[\s-]/g, "");
  const hint = (m?.subject || "") + " " + (m?.text || "").slice(0, 2000) + " " + (m?.from || "");
  const carrier = compact.length >= 10 && compact.length <= 34 ? trackingCarrier(compact, /^\d+$/.test(compact) ? hint : "") || (/^\d{12}$|^\d{15}$|^\d{10}$/.test(compact) ? null : null) : null;
  if (carrier) {
    const c = CARRIERS[carrier];
    acts.push({ label: `Track shipment (${c.name})`, icon: '<path d="M3 7l9-4 9 4v10l-9 4-9-4z"/><path d="M3 7l9 4 9-4M12 11v10"/>', run: () => openExternal(c.url(compact.toUpperCase())) });
  }
  if (!carrier && looksLikePhone(t)) {
    const tel = t.replace(/[^\d+]/g, "");
    acts.push({ label: "Call", icon: '<path d="M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2"/>', run: () => openExternal("tel:" + tel) });
  }
  const when = !carrier && !looksLikePhone(t) ? parseSmartDate(t) : null;
  if (when && typeof openEventEditor === "function") {
    acts.push({ label: "Add to Calendar", icon: '<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4M12 13v5M9.5 15.5h5"/>', run: () => addToCalendar(when, m) });
  }
  if (!carrier && looksLikeAddress(t)) {
    acts.push({ label: "Open in Maps", icon: '<path d="M12 21s-7-6.2-7-11a7 7 0 0 1 14 0c0 4.8-7 11-7 11z"/><circle cx="12" cy="10" r="2.5"/>', run: () => openExternal("https://www.google.com/maps/search/?api=1&query=" + encodeURIComponent(t.replace(/\s+/g, " "))) });
  }
  if (acts.length) acts.push({ label: "Copy", icon: '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3"/>', run: () => copyToClipboard(t) });
  return acts;
}

async function addToCalendar(when, m) {
  if (typeof loadCalendars === "function" && !cal.loadedCalendars) await loadCalendars();
  if (!cal.calendars.length) return toast(cal.error ? "Calendar isn't available: " + cal.error : "Add an iCloud account to use Calendar");
  const opts = when.allDay ? { day: when.start, allDay: true } : { start: when.start };
  openEventEditor(null, opts);
  if (m?.subject) $("ev-title").value = m.subject.replace(/^(re|fwd?|aw|sv):\s*/i, "");
}

function copyToClipboard(t) {
  navigator.clipboard?.writeText(t).then(() => toast("Copied"), () => toast("Couldn't copy"));
}

function showSmartPop(frame, range, text, m) {
  hideSmartPop();
  const acts = smartActions(text, m);
  if (!acts.length) return;
  const pop = el("div", "smart-pop");
  pop.setAttribute("role", "toolbar");
  pop.setAttribute("aria-label", "Actions for the selected text");
  for (const a of acts) {
    const b = el("button", "smart-btn" + (a.label === "Copy" ? " icon-only" : ""));
    b.type = "button";
    b.title = a.label;
    b.innerHTML = `<svg viewBox="0 0 24 24">${a.icon}</svg>`;
    if (a.label !== "Copy") b.append(el("span", null, a.label));
    else b.setAttribute("aria-label", "Copy");
    b.addEventListener("mousedown", (ev) => ev.preventDefault());
    b.addEventListener("click", () => { hideSmartPop(); a.run(); });
    pop.append(b);
  }
  document.body.append(pop);
  const fr = frame.getBoundingClientRect();
  const r = range.getBoundingClientRect();
  const w = pop.offsetWidth, h = pop.offsetHeight;
  let x = fr.left + r.left + r.width / 2 - w / 2;
  let y = fr.top + r.top - h - 8;
  if (y < 8) y = fr.top + r.bottom + 8;
  x = Math.max(8, Math.min(innerWidth - w - 8, x));
  pop.style.left = x + "px";
  pop.style.top = y + "px";
  smartPop = pop;
}

/** Watches text selection inside one message body. */
function attachSmartSelection(frame, m) {
  const doc = frame.contentDocument;
  if (!doc) return;
  const check = () => setTimeout(() => {
    const sel = doc.getSelection();
    const text = sel && !sel.isCollapsed ? sel.toString() : "";
    if (!text.trim() || text.length > 160) return hideSmartPop();
    showSmartPop(frame, sel.getRangeAt(0), text, m);
  }, 0);
  doc.addEventListener("mouseup", (ev) => { if (ev.button === 0) check(); });
  doc.addEventListener("keyup", (ev) => { if (ev.shiftKey || ev.key === "Shift") check(); });
  doc.addEventListener("mousedown", hideSmartPop);
  doc.addEventListener("scroll", hideSmartPop, true);
  doc.addEventListener("keydown", (ev) => { if (ev.key === "Escape") hideSmartPop(); });
}
document.addEventListener("mousedown", (ev) => { if (smartPop && !smartPop.contains(ev.target)) hideSmartPop(); });
document.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && smartPop) hideSmartPop(); }, true);
document.addEventListener("scroll", hideSmartPop, true);
window.addEventListener("resize", hideSmartPop);

// ---------- one-time codes (same rules as mail-core's otp.rs) ----------

const OTP_WORDS = ["verification code", "security code", "login code", "sign-in code", "signin code", "confirmation code", "one-time", "one time", "passcode", "otp", "2fa", "two-factor", "authentication code", "verify", "verification", "code", "pin"];

function messageText(m) {
  if (m.text && m.text.trim()) return m.text;
  if (!m.html) return "";
  const doc = new DOMParser().parseFromString(m.html, "text/html");
  doc.querySelectorAll("style,script").forEach((e) => e.remove());
  return (doc.body?.textContent || "").replace(/\s+/g, " ");
}

function findOtp(subject, text) {
  const all = `${subject}\n${text.slice(0, 4000)}`;
  const lower = all.toLowerCase();
  const marks = [];
  for (const k of OTP_WORDS) {
    let from = 0, p;
    while ((p = lower.indexOf(k, from)) >= 0) {
      const end = p + k.length;
      const before = p === 0 || !/[\p{L}\p{N}]/u.test(lower[p - 1]);
      const after = end >= lower.length || !/\p{L}/u.test(lower[end]) || k.length > 4;
      if (before && after) marks.push(end);
      from = end;
    }
  }
  if (!marks.length) return null;
  let best = null;
  const re = /(\d{3,8})(?:[ -](\d{3,4}))?/g;
  let mm;
  while ((mm = re.exec(all))) {
    const start = mm.index;
    let digits = mm[1], end = start + mm[1].length;
    if (mm[2] && (mm[1].length === 3 || mm[1].length === 4) && mm[2].length === mm[1].length) { digits += mm[2]; end = start + mm[0].length; }
    else re.lastIndex = end;
    const prev = all[start - 1] || "", prev2 = all[start - 2] || "", prev3 = all[start - 3] || "";
    const letterPrefix = prev === "-" && /[A-Z]/.test(prev2) && !/[A-Za-z0-9]/.test(prev3);
    if (start > 0 && !letterPrefix && (/[A-Za-z0-9$#+/.:,-]/.test(prev) || /[€£¥₹$]\s*$/.test(all.slice(Math.max(0, start - 3), start)))) continue;
    const next = all[end] || "", next2 = all[end + 1] || "";
    if (/[A-Za-z0-9%]/.test(next) || (/[.,:/-]/.test(next) && /\d/.test(next2))) continue;
    if (digits.length < 4 || digits.length > 8) continue;
    if (digits.length === 4 && /^(19|20)/.test(digits)) continue;
    const before = marks.filter((x) => x <= start).map((x) => start - x);
    const after = marks.filter((x) => x > end).map((x) => x - end);
    let dist;
    if (before.length && Math.min(...before) <= 120) dist = Math.min(...before);
    else if (after.length && Math.min(...after) <= 40) dist = Math.min(...after) + 20;
    else if (start < subject.length) dist = 200;
    else continue;
    if (!best || dist < best.dist) best = { dist, code: digits };
  }
  return best?.code || null;
}

// ---------- cards at the top of a message ----------

const SHIP_WORDS = /shipped|shipping|on (its|the) way|out for delivery|delivered|tracking|package|parcel|shipment|dispatched|in transit/i;

function packageStatus(text) {
  const t = text.toLowerCase();
  if (/\bdelivered\b/.test(t) && !/will be delivered|to be delivered|be delivered/.test(t)) return "Delivered";
  if (/out for delivery/.test(t)) return "Out for delivery";
  if (/in transit|on (its|the) way/.test(t)) return "On the way";
  if (/shipped|dispatched|has shipped/.test(t)) return "Shipped";
  return "Shipping update";
}

/** Code and package cards for one message (none for most mail). */
function smartCards(m) {
  const cards = [];
  const text = messageText(m);
  const code = findOtp(m.subject || "", text);
  if (code) {
    const card = el("div", "smart-card otp-card");
    card.innerHTML = `<svg viewBox="0 0 24 24"><rect x="5" y="10" width="14" height="10" rx="2"/><path d="M8 10V7a4 4 0 0 1 8 0v3"/></svg>`;
    const body = el("div", "smart-body");
    body.append(el("div", "smart-label", "Verification code"), el("div", "otp-code", code.length > 4 && code.length % 2 === 0 ? code.slice(0, code.length / 2) + " " + code.slice(code.length / 2) : code));
    const copy = el("button", "btn primary small-btn", "Copy code");
    copy.type = "button";
    copy.addEventListener("click", () => {
      navigator.clipboard?.writeText(code).then(() => { copy.textContent = "Copied"; setTimeout(() => (copy.textContent = "Copy code"), 1600); }, () => toast("Couldn't copy"));
    });
    card.append(body, copy);
    cards.push(card);
  }
  const all = `${m.subject || ""}\n${text}`;
  if (SHIP_WORDS.test(all)) {
    const found = findTracking(all).slice(0, 3);
    if (found.length) {
      const card = el("div", "smart-card package-card");
      card.innerHTML = `<svg viewBox="0 0 24 24"><path d="M3 7l9-4 9 4v10l-9 4-9-4z"/><path d="M3 7l9 4 9-4M12 11v10"/></svg>`;
      const body = el("div", "smart-body");
      const sender = displayName(m.from) || "";
      body.append(el("div", "smart-label", `${packageStatus(all)}${sender ? " · " + sender : ""}`));
      const list = el("div", "pkg-list");
      for (const f of found) {
        const c = CARRIERS[f.carrier];
        const row = el("div", "pkg-row");
        row.append(el("span", "pkg-carrier", c.name), el("span", "pkg-number", f.number));
        const b = el("button", "btn primary small-btn", "Track");
        b.type = "button";
        b.title = `Open ${c.name} tracking`;
        b.addEventListener("click", () => openExternal(c.url(f.number)));
        row.append(b);
        list.append(row);
      }
      body.append(list);
      card.append(body);
      cards.push(card);
    }
  }
  return cards;
}
