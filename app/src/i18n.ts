import { invoke } from "./core/api";
// English for the window. The UI is written in Indonesian; with English on, every text node and title/placeholder
// is looked up in EN (exact text) or PATTERNS (texts with numbers/names in them). A MutationObserver keeps up with
// parts that re-render, and only runs while English is on. Switching back restores the original texts.

import DRIVERS from "./i18n-drivers.json"; // Rust reads it too, for the tray (i18n.rs)
import { EN, PATTERNS } from "./i18n-en";
import { ID } from "./i18n-id";

export type Lang = "id" | "en";
let lang: Lang = "id";
let observer: MutationObserver | null = null;
const original = new WeakMap<Node, string>();
const originalAttr = new WeakMap<Element, Record<string, string>>();
/** The Indonesian text a translated text node had (undefined when it was never translated). */
export const originalOf = (n: Node) => original.get(n);
const ATTRS = ["title", "placeholder", "aria-label"];

/** The "{}" in a key of DRIVERS is anything: a number, a name, or another message, which is translated as well. */
let messages: [RegExp, string][] | null = null;
const known = new Map<string, string | undefined>(); // what was looked up already, found or not
function fromDriver(s: string): string | undefined {
  const exact = (DRIVERS as Record<string, string>)[s];
  if (exact != null || !s.includes(" ") || s.length > 1000) return exact;
  if (known.has(s)) return known.get(s);
  if (known.size > 2000) known.clear();
  known.set(s, undefined);
  const out = compose(s);
  known.set(s, out);
  return out;
}
function compose(s: string): string | undefined {
  messages ??= Object.entries(DRIVERS)
    .filter(([k]) => k.includes("{}"))
    .sort(([a], [b]) => b.length - a.length) // the one that says most first
    .map(([k, v]) => [new RegExp(`^${k.split("{}").map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("(.*?)")}$`), v]);
  for (const [re, to] of messages) {
    const m = re.exec(s);
    let i = 0;
    if (m) return to.replace(/("?)\{\}/g, (_, q) => q + (q ? m[++i] : tr(m[++i]))); // in quotes: a name the user gave
  }
  // "first; second", "First. Second.", "what: why"
  for (const cut of ["; ", ". ", ": ", ", "]) {
    const parts = s.split(cut);
    if (parts.length < 2) continue;
    const out = parts.map(tr);
    if (out.some((p, i) => p !== parts[i])) return out.join(cut);
  }
  const bare = s.endsWith(".") ? fromDriver(s.slice(0, -1)) : undefined;
  return bare && `${bare}.`;
}

/** Number format of the chosen language: 1.234,5 in Indonesian, 1,234.5 in English. */
export const numLocale = () => (lang === "en" ? "en-US" : "id-ID");

/** Indonesian: only the names that come in English change, alone or in "Kiri: Back · Kanan: Forward". */
function toIndonesian(s: string): string {
  const raw = s.trim();
  const out = ID[raw] ?? raw.split(/( · |: | → )/).map((p) => ID[p] ?? p.replace(/^Fire key(?= \()/, ID["Fire key"])).join("");
  return out === raw ? s : s.replace(raw, () => out);
}

/** One text in the chosen language (unchanged when it is not known). */
export function tr(s: string): string {
  if (lang === "id") return toIndonesian(s);
  const raw = s.trim();
  if (!raw) return s;
  const core = raw.replace(/\s+/g, " ");
  let out: string | undefined = EN[core];
  if (out == null) {
    const hit = PATTERNS.find(([re]) => re.test(core));
    // what "$1" stands for may be a text of its own ("Kiri", a reason), but not what is in quotes: a name the user gave
    if (hit) out = core.replace(hit[0], (...m: string[]) => (typeof hit[1] === "string" ? hit[1].replace(/("?)\$(\d)/g, (_, q, i) => q + (q ? m[i] : tr(m[i] ?? ""))) : hit[1](...m)));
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
  // multi-line texts (confirm dialogs): line by line
  if (out == null && raw.includes("\n")) out = raw.split("\n").map((l) => tr(l)).join("\n");
  out ??= fromDriver(core);
  if (out == null) return s;
  return s.replace(raw, () => out);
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
      o[a] = v;
      originalAttr.set(el, o);
      el.setAttribute(a, next);
    }
  }
  el.childNodes.forEach(translateNode);
}

function restore(n: Node) {
  if (n.nodeType === Node.TEXT_NODE) {
    const o = original.get(n);
    if (o != null && tr(o) === n.nodeValue) n.nodeValue = o; // not when the code has put another text there since
    return;
  }
  if (n.nodeType !== Node.ELEMENT_NODE) return;
  const el = n as Element;
  const o = originalAttr.get(el);
  if (o) for (const [a, v] of Object.entries(o)) if (tr(v) === el.getAttribute(a)) el.setAttribute(a, v);
  el.childNodes.forEach(restore);
}

export function setLang(l: Lang) {
  restore(document.body); // while tr() still gives the other language to compare with
  lang = l;
  invoke("set_lang", { lang: l }).catch(() => {}); // tray menu + popups follow
  document.documentElement.lang = l;
  observer?.disconnect();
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
