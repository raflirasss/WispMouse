import { invoke } from "./core/api";
// English for the window. The UI is written in Indonesian; with English on, every text node and title/placeholder
// is looked up in EN (exact text) or PATTERNS (texts with numbers/names in them). A MutationObserver keeps up with
// parts that re-render, and only runs while English is on. Switching back restores the original texts.

import { EN, PATTERNS } from "./i18n-en";

export type Lang = "id" | "en";
let lang: Lang = "id";
let observer: MutationObserver | null = null;
const original = new WeakMap<Node, string>();
const originalAttr = new WeakMap<Element, Record<string, string>>();
/** The Indonesian text a translated text node had (undefined when it was never translated). */
export const originalOf = (n: Node) => original.get(n);
const ATTRS = ["title", "placeholder", "aria-label"];

/** Translate one string (returns it unchanged if unknown or Indonesian is on). */
/** Number format of the chosen language: 1.234,5 in Indonesian, 1,234.5 in English. */
export const numLocale = () => (lang === "en" ? "en-US" : "id-ID");

export function tr(s: string): string {
  if (lang === "id" || !s) return s;
  const raw = s.trim();
  if (!raw) return s;
  const core = raw.replace(/\s+/g, " ");
  let out = EN[core];
  if (out == null) {
    for (const [re, rep] of PATTERNS) {
      if (re.test(core)) {
        out = typeof rep === "string" ? core.replace(re, rep) : core.replace(re, rep as (...m: string[]) => string);
        break;
      }
    }
  }
  if (out == null && (core.includes(" · ") || core.startsWith("Terkunci: "))) {
    // lists like "Terkunci: Kiri · Tombol DPI": translate each part
    const parts = core.split(" · ").map((p) => {
      const m = p.match(/^([^:]+): (.+)$/);
      return m ? `${tr(m[1] + ":").replace(/:$/, "") || m[1]}: ${tr(m[2])}` : tr(p);
    });
    const joined = parts.join(" · ");
    if (joined !== core) out = joined;
  }
  // "Kanan: Klik kanan": a button and what it does
  const pair = out == null && core.match(/^([^:]+): (.+)$/);
  if (pair && EN[pair[1]] && EN[pair[2]]) out = `${EN[pair[1]]}: ${EN[pair[2]]}`;
  if (out == null) {
    // multi-line texts (confirm dialogs): translate line by line
    if (raw.includes("\n")) out = raw.split("\n").map((l) => tr(l)).join("\n");
    else return s;
  }
  return s.replace(raw, out);
}

function translateNode(n: Node) {
  if (n.nodeType === Node.TEXT_NODE) {
    const p = n.parentElement;
    if (!p || p.closest("script, style, [data-no-tr], input, textarea")) return;
    const cur = n.nodeValue ?? "";
    const next = tr(cur);
    if (next !== cur) {
      original.set(n, cur);
      n.nodeValue = next;
    }
    return;
  }
  if (n.nodeType !== Node.ELEMENT_NODE) return;
  const el = n as Element;
  if (el.closest("[data-no-tr]")) return;
  for (const a of ATTRS) {
    const v = el.getAttribute(a);
    if (!v) continue;
    const next = tr(v);
    if (next !== v) {
      const o = originalAttr.get(el) ?? {};
      o[a] ??= v;
      originalAttr.set(el, o);
      el.setAttribute(a, next);
    }
  }
  el.childNodes.forEach(translateNode);
}

function restore(n: Node) {
  if (n.nodeType === Node.TEXT_NODE) {
    const o = original.get(n);
    if (o != null) n.nodeValue = o;
    return;
  }
  if (n.nodeType !== Node.ELEMENT_NODE) return;
  const el = n as Element;
  const o = originalAttr.get(el);
  if (o) for (const [a, v] of Object.entries(o)) el.setAttribute(a, v);
  el.childNodes.forEach(restore);
}

export function setLang(l: Lang) {
  lang = l;
  invoke("set_lang", { lang: l }).catch(() => {}); // tray menu + popups follow
  document.documentElement.lang = l;
  observer?.disconnect();
  observer = null;
  if (l === "id") {
    restore(document.body);
    return;
  }
  translateNode(document.body);
  observer = new MutationObserver((list) => {
    observer!.disconnect(); // our own edits must not re-trigger
    for (const m of list) {
      if (m.type === "characterData") translateNode(m.target);
      else if (m.type === "attributes") translateNode(m.target);
      else m.addedNodes.forEach(translateNode);
    }
    observer!.observe(document.body, OPTS);
  });
  observer.observe(document.body, OPTS);
}
const OPTS: MutationObserverInit = { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ATTRS };
