"use strict";

// Turns a received message into HTML that can be quoted in the editor: its look is kept
// (styles, lists, tables, pictures) but nothing in it can affect the app around it, and remote
// pictures stay unloaded unless they are allowed for that message.

/** Rough CSS specificity [ids, classes, elements], enough to order rules the way a browser does. */
function selectorWeight(sel) {
  const s = sel.replace(/:not\(([^)]*)\)/g, " $1").replace(/"[^"]*"|'[^']*'/g, "");
  const ids = (s.match(/#[\w-]+/g) || []).length;
  const classes = (s.match(/\.[\w-]+|\[[^\]]*\]|(?<!:):[\w-]+/g) || []).length;
  const tags = (s.match(/(^|[\s>+~])[a-z][\w-]*/gi) || []).length;
  return ids * 10000 + classes * 100 + tags;
}

/** Style rules that apply on a normal screen, in source order. */
function activeRules(rules, out = []) {
  for (const r of rules) {
    if (r instanceof CSSStyleRule) out.push(r);
    else if (r instanceof CSSMediaRule && !/prefers-|print/i.test(r.conditionText) && matchMedia(r.conditionText).matches) activeRules(r.cssRules, out);
  }
  return out;
}

/** Writes the rules of the document's <style> blocks into style attributes and drops the blocks. */
function inlineStyles(doc) {
  const blocks = [...doc.querySelectorAll("style")];
  const css = blocks.map((b) => b.textContent.replace(/<!--|-->/g, "")).join("\n");
  blocks.forEach((b) => b.remove());
  if (!css.trim()) return;
  const sheet = new CSSStyleSheet();
  try { sheet.replaceSync(css); } catch { return; }
  const hits = new Map(); // element -> [{ weight, order, style }]
  let order = 0;
  for (const rule of activeRules(sheet.cssRules)) {
    order++;
    for (const sel of rule.selectorText.split(/,(?![^(]*\))/)) {
      if (/::|:(hover|active|focus|visited|link)/i.test(sel)) continue;
      let els;
      try { els = doc.querySelectorAll(sel); } catch { continue; }
      const weight = selectorWeight(sel);
      for (const e of els) {
        if (!hits.has(e)) hits.set(e, []);
        hits.get(e).push({ weight, order, style: rule.style });
      }
    }
  }
  for (const [e, list] of hits) {
    if (!e.style) continue;
    list.sort((a, b) => a.weight - b.weight || a.order - b.order);
    const own = e.getAttribute("style") || "";
    const merged = document.createElement("div").style;
    const apply = (style) => {
      for (const p of style) {
        const important = style.getPropertyPriority(p);
        if (merged.getPropertyPriority(p) && !important) continue;
        merged.setProperty(p, style.getPropertyValue(p), important);
      }
    };
    for (const h of list) apply(h.style);
    const inline = document.createElement("div").style;
    inline.cssText = own;
    apply(inline);
    e.setAttribute("style", merged.cssText);
  }
}

const REMOTE_URL = /^\s*(https?:)?\/\//i;
const REMOTE_CSS = /url\(\s*["']?\s*(https?:)?\/\//i;
const HELD_IMAGE = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

/** Swaps remote pictures for a blank one, remembering the original for releaseRemote(). */
function holdRemote(root) {
  for (const e of root.querySelectorAll("[src]")) {
    if (!REMOTE_URL.test(e.getAttribute("src"))) continue;
    e.setAttribute("data-held-src", e.getAttribute("src"));
    e.setAttribute("src", HELD_IMAGE);
  }
  for (const e of root.querySelectorAll("[background]")) {
    if (!REMOTE_URL.test(e.getAttribute("background"))) continue;
    e.setAttribute("data-held-background", e.getAttribute("background"));
    e.removeAttribute("background");
  }
  for (const e of root.querySelectorAll("[style]")) {
    const css = e.getAttribute("style");
    if (!REMOTE_CSS.test(css)) continue;
    e.setAttribute("data-held-style", css);
    e.setAttribute("style", css.replace(/url\([^)]*\)/gi, "none"));
  }
}

/** The editor's HTML as it is sent or saved: held-back remote pictures point to their address again. */
function releaseRemote(html) {
  if (!html.includes("data-held-")) return html;
  const doc = new DOMParser().parseFromString(html, "text/html");
  for (const name of ["src", "background", "style"]) {
    for (const e of doc.querySelectorAll(`[data-held-${name}]`)) {
      e.setAttribute(name, e.getAttribute(`data-held-${name}`));
      e.removeAttribute(`data-held-${name}`);
    }
  }
  return doc.body.innerHTML;
}

/** Message HTML made safe to place inside the editor. */
function editorHtml(html, allowRemote) {
  const doc = new DOMParser().parseFromString(html, "text/html");
  inlineStyles(doc);
  doc.querySelectorAll("link, meta, title, script, base").forEach((e) => e.remove());
  for (const e of doc.body.querySelectorAll("*")) {
    // Class names and ids of the mail would pick up the app's own styles.
    if (!e.matches(".signature, .halcyon-quote")) e.removeAttribute("class");
    e.removeAttribute("id");
    e.removeAttribute("srcset");
  }
  if (!allowRemote) holdRemote(doc.body);
  const own = doc.body.getAttribute("style");
  if (!own) return doc.body.innerHTML;
  const wrap = document.implementation.createHTMLDocument("").createElement("div");
  wrap.setAttribute("style", own);
  wrap.innerHTML = doc.body.innerHTML;
  return wrap.outerHTML;
}

/** The original message as a quoted block for replies and forwards. */
function quotedBody(m) {
  const html = m.html
    ? editorHtml(settings.blockTrackers ? stripTrackers(m.html).html : m.html, remoteAllowed(m))
    : textToHtml(m.text);
  return `<blockquote type="cite" class="halcyon-quote" style="margin:0 0 0 .8ex;border-left:2px solid #c7c7cc;padding-left:1ex">${html}</blockquote>`;
}
