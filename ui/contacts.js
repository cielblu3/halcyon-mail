// Halcyon Mail: Contacts (every account that has them): browse, search, add, change and delete.
// Loaded after app.js, extras.js and calendar.js and shares their globals.
"use strict";

const people = {
  cards: [],
  loaded: false,
  selected: null,   // href
  query: "",
  editing: null,    // card being edited (copy), or {} for a new one
  error: null,
  unavailable: false,
};

const LABELS = {
  email: [["home", "Home"], ["work", "Work"], ["other", "Other"]],
  phone: [["mobile", "Mobile"], ["home", "Home"], ["work", "Work"], ["main", "Main"], ["other", "Other"]],
  address: [["home", "Home"], ["work", "Work"], ["other", "Other"]],
};

function labelText(kind, l) {
  const known = LABELS[kind].find(([k]) => k === l);
  return known ? known[1] : l ? l.charAt(0).toUpperCase() + l.slice(1) : kind === "phone" ? "Phone" : kind === "email" ? "Email" : "Address";
}

function cardName(c) { return c.name || [c.first, c.last].filter(Boolean).join(" ") || c.company || c.emails?.[0]?.value || "No Name"; }
function sortKey(c) { return (c.last || c.name || c.company || "").trim().toLowerCase(); }

async function showContactsView() {
  closeMenus();
  setAppMode("contacts");
  buildContactsShell();
  if (!people.loaded) await loadCards(false);
  renderPeople();
}

async function loadCards(refresh) {
  if ($("ct-status")) $("ct-status").textContent = refresh ? "Updating…" : "";
  try {
    const r = await rawInvoke("contact_cards", { refresh });
    people.cards = r.cards || [];
    people.error = r.error || null;
    people.unavailable = !!r.unavailable;
    people.loaded = true;
    // A first look shows the saved copy; fetch the latest in the background.
    if (!refresh && !people.refreshed) { people.refreshed = true; setTimeout(() => loadCards(true), 50); }
  } catch (e) {
    people.error = String(e);
  }
  if ($("ct-status")) {
    $("ct-status").textContent = people.error ? (/Sign In Again/.test(people.error) ? people.error : "Some contacts couldn't be updated. Showing saved contacts.") : "";
    $("ct-status").title = people.error || "";
  }
  if ($("app").dataset.mode === "contacts") renderPeople();
}

window.__TAURI__.event.listen("contacts-changed", () => { if (people.loaded && $("app").dataset.mode !== "contacts") loadCards(false); });

function buildContactsShell() {
  const view = $("contacts-view");
  if (view.dataset.built) return;
  view.dataset.built = "1";
  view.innerHTML = `
    <div class="ct-list-pane">
      <header class="ct-head">
        <div class="search-box ct-search"><svg viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"/><path d="M20 20l-4-4"/></svg><input id="ct-search" type="search" placeholder="Search contacts" aria-label="Search contacts" /></div>
        <button type="button" class="icon-btn" id="ct-refresh" title="Refresh" aria-label="Refresh"><svg viewBox="0 0 24 24"><path d="M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5"/></svg></button>
      </header>
      <div id="ct-status" class="muted small ct-status" role="status"></div>
      <div id="ct-list" class="ct-list" role="listbox" aria-label="Contacts" tabindex="0"></div>
      <div id="ct-count" class="muted small ct-count"></div>
    </div>
    <div id="ct-detail" class="ct-detail"></div>`;
  $("ct-search").addEventListener("input", () => { people.query = $("ct-search").value.trim().toLowerCase(); renderPeopleList(); });
  $("ct-search").addEventListener("keydown", (ev) => {
    if (ev.key === "ArrowDown") { ev.preventDefault(); $("ct-list").focus(); moveSelection(1); }
    if (ev.key === "Escape" && $("ct-search").value) { ev.stopPropagation(); $("ct-search").value = ""; people.query = ""; renderPeopleList(); }
  });
  $("ct-refresh").addEventListener("click", () => loadCards(true));
  $("ct-list").addEventListener("keydown", (ev) => {
    if (ev.key === "ArrowDown") { ev.preventDefault(); moveSelection(1); }
    else if (ev.key === "ArrowUp") { ev.preventDefault(); moveSelection(-1); }
    else if (ev.key === "Enter" && people.selected) { const c = currentCard(); if (c) editCard(c); }
    else if (ev.key === "Delete" && people.selected) { const c = currentCard(); if (c) deleteCard(c); }
  });
  view.addEventListener("keydown", (ev) => {
    if (ev.target.matches("input, textarea, select")) return;
    if (ev.key === "n") { ev.preventDefault(); newCard(); }
    else if (ev.key === "/" || (ev.ctrlKey && (ev.key === "f" || ev.key === "F"))) { ev.preventDefault(); $("ct-search").focus(); }
  });
}

function filteredCards() {
  const q = people.query;
  const list = q
    ? people.cards.filter((c) => [cardName(c), c.company, c.job_title, ...(c.emails || []).map((e) => e.value), ...(c.phones || []).map((p) => p.value)].some((f) => (f || "").toLowerCase().includes(q)))
    : people.cards.slice();
  return list.sort((a, b) => sortKey(a).localeCompare(sortKey(b), undefined, { sensitivity: "base" }) || cardName(a).localeCompare(cardName(b)));
}

function currentCard() { return people.cards.find((c) => c.href === people.selected) || null; }

function moveSelection(step) {
  const list = filteredCards();
  if (!list.length) return;
  const i = list.findIndex((c) => c.href === people.selected);
  const next = list[Math.max(0, Math.min(list.length - 1, i < 0 ? 0 : i + step))];
  selectCard(next.href);
}

function selectCard(href) {
  if (people.editing) return; // finish or cancel the edit first
  people.selected = href;
  renderPeopleList();
  renderCardDetail();
  document.getElementById("ct-" + cssId(href))?.scrollIntoView({ block: "nearest" });
}

const cssId = (s) => btoa(unescape(encodeURIComponent(s))).replace(/[^a-zA-Z0-9]/g, "");

function renderPeople() {
  renderPeopleSide();
  renderPeopleList();
  renderCardDetail();
}

function renderPeopleSide() {
  const side = $("contacts-side");
  if (!side) return;
  side.replaceChildren();
  const all = el("div", "folder active");
  all.innerHTML = `<svg viewBox="0 0 24 24"><circle cx="12" cy="9" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/></svg>`;
  all.append(el("span", "name", "All Contacts"), el("span", "badge", people.cards.length ? String(people.cards.length) : ""));
  side.append(all);
  const accts = [...new Set(people.cards.map((c) => c.account))];
  if (accts.length > 1) side.append(el("div", "muted small cal-side-note", "From " + accts.map(accountLabel).join(", ")));
  side.append(el("div", "muted small cal-side-note", "Changes sync with your other devices."));
}

function renderPeopleList() {
  const box = $("ct-list");
  if (!box) return;
  if (people.unavailable) {
    box.replaceChildren(el("div", "cal-empty", "None of your accounts has contacts here yet. iCloud, Outlook / Microsoft 365, Yahoo, Fastmail and CardDAV servers work: add one in Settings › Accounts."));
    $("ct-count").textContent = "";
    return;
  }
  const list = filteredCards();
  const frag = document.createDocumentFragment();
  let letter = null;
  for (const c of list) {
    const first = (sortKey(c).charAt(0) || "#").toUpperCase();
    const l = /[A-Z]/.test(first) ? first : "#";
    if (l !== letter && !people.query) { letter = l; frag.append(el("div", "ct-letter", l)); }
    const row = el("div", "ct-row" + (c.href === people.selected ? " selected" : ""));
    row.id = "ct-" + cssId(c.href);
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(c.href === people.selected));
    const name = el("span", "ct-name");
    if (c.first || c.last) {
      if (c.first) name.append(document.createTextNode(c.first + " "));
      name.append(el("strong", null, c.last || ""));
    } else {
      name.append(el("strong", null, cardName(c)));
    }
    row.append(name);
    if (c.company && (c.first || c.last)) row.append(el("span", "ct-sub muted small", c.company));
    row.addEventListener("click", () => selectCard(c.href));
    row.addEventListener("dblclick", () => editCard(c));
    row.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      selectCard(c.href);
      showMenu([
        ...(c.emails?.length ? [{ label: "Send Email", action: () => mailTo(c, c.emails[0].value) }] : []),
        { label: "Edit", action: () => editCard(c) },
        { sep: true },
        { label: "Delete Contact", danger: true, action: () => deleteCard(c) },
      ], ev.clientX, ev.clientY);
    });
    frag.append(row);
  }
  if (!list.length) frag.append(el("div", "more", people.query ? "No matching contacts" : people.loaded ? "No contacts yet" : "Loading…"));
  box.replaceChildren(frag);
  box.setAttribute("aria-activedescendant", people.selected ? "ct-" + cssId(people.selected) : "");
  $("ct-count").textContent = people.cards.length ? `${list.length === people.cards.length ? "" : list.length + " of "}${people.cards.length} contact${people.cards.length === 1 ? "" : "s"}` : "";
}

function mailTo(c, addr) {
  showMail();
  const to = /[",<>]/.test(cardName(c)) || !cardName(c) ? addr : `${cardName(c)} <${addr}>`;
  openCompose({ to, html: "<div><br></div>" + signatureBlock() });
}

function copyText(t) {
  navigator.clipboard?.writeText(t).then(() => toast("Copied"), () => toast("Couldn't copy"));
}

function renderCardDetail() {
  const box = $("ct-detail");
  if (!box) return;
  if (people.editing) return renderCardEditor(box);
  const c = currentCard();
  if (!c) {
    box.replaceChildren(el("div", "cal-empty", people.cards.length ? "Select a contact" : ""));
    return;
  }
  const wrap = el("div", "ct-card");
  const head = el("div", "ct-card-head");
  head.append(avatar(cardName(c) + (c.emails?.[0] ? ` <${c.emails[0].value}>` : "")));
  const names = el("div", "ct-card-names");
  names.append(el("h2", null, cardName(c)));
  const sub = [c.job_title, c.company].filter(Boolean).join(" · ");
  if (sub && (c.first || c.last)) names.append(el("div", "muted", sub));
  head.append(names);
  const actions = el("div", "ct-actions");
  const act = (label, fn, cls = "secondary") => { const b = el("button", "btn small-btn " + cls, label); b.type = "button"; b.addEventListener("click", fn); actions.append(b); };
  if (c.emails?.length) act("Send Email", () => mailTo(c, c.emails[0].value), "primary");
  act("Edit", () => editCard(c));
  act("Delete", () => deleteCard(c), "danger-outline");
  wrap.append(head, actions);
  const field = (kind, label, value, extra) => {
    const r = el("div", "ct-field");
    r.append(el("div", "ct-label", label));
    const v = el("div", "ct-value", value);
    if (extra) extra(v);
    r.append(v);
    wrap.append(r);
  };
  for (const e of c.emails || []) field("email", labelText("email", e.label), "", (v) => {
    const a = el("button", "link-btn", e.value);
    a.type = "button";
    a.title = "Write to " + e.value;
    a.addEventListener("click", () => mailTo(c, e.value));
    v.append(a);
  });
  for (const p of c.phones || []) field("phone", labelText("phone", p.label), "", (v) => {
    const a = el("button", "link-btn", p.value);
    a.type = "button";
    a.title = "Copy";
    a.addEventListener("click", () => copyText(p.value));
    v.append(a);
  });
  for (const a of c.addresses || []) field("address", labelText("address", a.label), a.value);
  if (c.birthday) {
    const d = new Date(+c.birthday.slice(0, 4), +c.birthday.slice(5, 7) - 1, +c.birthday.slice(8, 10));
    field("bday", "Birthday", isNaN(d) ? c.birthday : d.toLocaleDateString([], { month: "long", day: "numeric", year: +c.birthday.slice(0, 4) > 1604 ? "numeric" : undefined }));
  }
  if (c.notes) field("notes", "Notes", c.notes);
  if (c.account && people.cards.some((x) => x.account !== c.account)) field("acct", "Account", c.account);
  box.replaceChildren(wrap);
}

// ---------- editing ----------

function newCard() {
  if (people.unavailable) return toast("Add an account with contacts in Settings › Accounts");
  const able = state.accounts.filter((a) => a.contacts).map((a) => a.email);
  const acct = able.includes(settings.contactsAccount) ? settings.contactsAccount : able.includes(state.acct) ? state.acct : able[0] || state.acct;
  people.editing = { first: "", last: "", company: "", job_title: "", emails: [{ label: "home", value: "" }], phones: [{ label: "mobile", value: "" }], addresses: [], birthday: "", notes: "", account: acct, book: people.cards.find((c) => c.account === acct)?.book || "", href: "" };
  renderCardDetail();
  $("ct-first")?.focus();
}

function editCard(c) {
  people.editing = JSON.parse(JSON.stringify(c));
  for (const k of ["emails", "phones", "addresses"]) if (!Array.isArray(people.editing[k])) people.editing[k] = [];
  renderCardDetail();
  $("ct-first")?.focus();
}

function renderCardEditor(box) {
  const c = people.editing;
  const form = el("form", "ct-card ct-edit");
  form.autocomplete = "off";
  const input = (id, value, placeholder, cls = "") => {
    const i = el("input", cls);
    i.type = "text";
    i.id = id;
    i.value = value || "";
    i.placeholder = placeholder;
    i.setAttribute("aria-label", placeholder);
    return i;
  };
  const head = el("div", "ct-edit-names");
  head.append(input("ct-first", c.first, "First name"), input("ct-last", c.last, "Last name"), input("ct-company", c.company, "Company"), input("ct-title", c.job_title, "Job title"));
  form.append(el("h2", null, c.href ? "Edit Contact" : "New Contact"), head);
  const able = state.accounts.filter((a) => a.contacts);
  if (!c.href && able.length > 1) {
    const sel = el("select");
    sel.id = "ct-account";
    for (const a of able) { const o = el("option", null, accountLabel(a.email)); o.value = a.email; sel.append(o); }
    sel.value = c.account;
    const sec = el("div", "ct-edit-sec");
    const label = el("label", "ct-label", "Account");
    label.htmlFor = sel.id;
    sec.append(label, sel);
    form.append(sec);
  }
  const section = (kind, key, title, multiline) => {
    const one = { email: "Email", phone: "Phone", address: "Address" }[kind];
    const sec = el("div", "ct-edit-sec");
    sec.dataset.kind = kind;
    sec.append(el("div", "ct-label", title));
    const rows = el("div", "ct-edit-rows");
    const addRow = (item) => {
      const row = el("div", "ct-edit-row");
      const sel = el("select");
      const opts = LABELS[kind].slice();
      if (item.label && !opts.some(([k]) => k === item.label)) opts.push([item.label, labelText(kind, item.label)]);
      for (const [k, t] of opts) { const o = el("option", null, t); o.value = k; sel.append(o); }
      sel.value = item.label || opts[0][0];
      sel.setAttribute("aria-label", "Label");
      const val = multiline ? el("textarea") : el("input");
      if (!multiline) val.type = kind === "email" ? "email" : kind === "phone" ? "tel" : "text";
      if (multiline) val.rows = 3;
      val.value = item.value || "";
      val.placeholder = one;
      val.setAttribute("aria-label", one);
      const rm = el("button", "icon-btn ct-rm");
      rm.type = "button";
      rm.title = "Remove";
      rm.setAttribute("aria-label", "Remove");
      rm.innerHTML = '<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>';
      rm.addEventListener("click", () => row.remove());
      row.append(sel, val, rm);
      rows.append(row);
      return val;
    };
    for (const item of c[key]) addRow(item);
    const add = el("button", "link-btn small", "+ Add " + one.toLowerCase());
    add.type = "button";
    add.addEventListener("click", () => addRow({ label: LABELS[kind][0][0], value: "" }).focus());
    sec.append(rows, add);
    form.append(sec);
  };
  section("email", "emails", "Emails");
  section("phone", "phones", "Phones");
  section("address", "addresses", "Addresses", true);
  const bd = el("div", "ct-edit-sec");
  const bdi = el("input");
  bdi.type = "date";
  bdi.id = "ct-bday";
  bdi.value = c.birthday || "";
  bd.append(el("label", "ct-label", "Birthday"), bdi);
  form.append(bd);
  const notes = el("textarea");
  notes.id = "ct-notes";
  notes.rows = 3;
  notes.value = c.notes || "";
  notes.placeholder = "Notes";
  notes.setAttribute("aria-label", "Notes");
  const ns = el("div", "ct-edit-sec");
  ns.append(el("div", "ct-label", "Notes"), notes);
  form.append(ns);
  const err = el("p", "error hidden");
  err.id = "ct-error";
  err.setAttribute("role", "alert");
  const actions = el("div", "ct-actions");
  const cancel = el("button", "btn small-btn secondary", "Cancel");
  cancel.type = "button";
  cancel.addEventListener("click", cancelEdit);
  const save = el("button", "btn small-btn primary", "Save");
  save.type = "submit";
  save.id = "ct-save";
  actions.append(cancel, save);
  form.append(err, actions);
  form.addEventListener("submit", (ev) => { ev.preventDefault(); saveCard(); });
  form.addEventListener("keydown", (ev) => { if (ev.key === "Escape") { ev.stopPropagation(); cancelEdit(); } });
  box.replaceChildren(form);
}

function readEditor() {
  const c = { ...people.editing };
  const to = $("ct-account")?.value;
  if (to && to !== c.account) { c.account = to; c.book = people.cards.find((x) => x.account === to)?.book || ""; }
  c.first = $("ct-first").value.trim();
  c.last = $("ct-last").value.trim();
  c.company = $("ct-company").value.trim();
  c.job_title = $("ct-title").value.trim();
  const rows = (kind) => [...document.querySelectorAll(`.ct-edit-sec[data-kind="${kind}"] .ct-edit-row`)]
    .map((r) => ({ label: r.querySelector("select").value, value: r.querySelector("input, textarea").value.trim() }))
    .filter((x) => x.value);
  c.emails = rows("email");
  c.phones = rows("phone");
  c.addresses = rows("address");
  c.birthday = $("ct-bday").value;
  c.notes = $("ct-notes").value;
  return c;
}

function cancelEdit() {
  people.editing = null;
  renderCardDetail();
  $("ct-list")?.focus();
}

async function saveCard() {
  const c = readEditor();
  const bad = c.emails.find((e) => !/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(e.value));
  if (bad) { $("ct-error").textContent = `“${bad.value}” isn't an email address.`; $("ct-error").classList.remove("hidden"); return; }
  $("ct-save").disabled = true;
  try {
    const saved = await rawInvoke("contact_save", { account: c.account, book: c.book || null, href: c.href || null, card: c });
    people.cards = people.cards.filter((x) => x.href !== saved.href).concat([saved]);
    if (!c.href) { settings.contactsAccount = c.account; saveSettings(); }
    people.editing = null;
    people.selected = saved.href;
    renderPeople();
    toast(c.href ? "Contact saved" : "Contact added");
    if (typeof loadContacts === "function") loadContacts(); // address suggestions
  } catch (e) {
    $("ct-error").textContent = String(e);
    $("ct-error").classList.remove("hidden");
    $("ct-save").disabled = false;
  }
}

async function deleteCard(c) {
  if (!(await askConfirm(`Delete ${cardName(c)}?`, "The contact is removed from your contacts on all your devices.", "Delete"))) return;
  try {
    await rawInvoke("contact_delete", { account: c.account, href: c.href, etag: c.etag || "" });
    const list = filteredCards();
    const i = list.findIndex((x) => x.href === c.href);
    people.cards = people.cards.filter((x) => x.href !== c.href);
    people.selected = (list[i + 1] || list[i - 1])?.href || null;
    renderPeople();
    toast("Contact deleted");
    if (typeof loadContacts === "function") loadContacts();
  } catch (e) {
    toast(String(e), 6000);
  }
}

// The compose button makes a contact in this view.
$("btn-compose").addEventListener("click", (ev) => {
  if ($("app").dataset.mode === "contacts") { ev.stopImmediatePropagation(); newCard(); }
}, true);

// "Add to Contacts" for a sender, from the reader.
function addSenderToContacts(addr) {
  const email = emailOf(addr);
  const name = displayName(addr);
  const [first, ...rest] = name && name !== email ? name.split(/\s+/) : [""];
  showContactsView().then(() => {
    const existing = people.cards.find((c) => (c.emails || []).some((e) => e.value.toLowerCase() === email.toLowerCase()));
    if (existing) { selectCard(existing.href); return toast("Already in your contacts"); }
    newCard();
    if (!people.editing) return;
    $("ct-first").value = first || "";
    $("ct-last").value = rest.join(" ");
    const emailInput = document.querySelector('.ct-edit-sec[data-kind="email"] .ct-edit-row input');
    if (emailInput) emailInput.value = email;
  });
}
