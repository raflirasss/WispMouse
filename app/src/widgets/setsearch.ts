// Settings search: a magnifier next to the gear, only while Settings is open. Hover or focus opens it into a field
// that grows with what is typed; it filters the Settings rows by their name and note (and whole sections by their
// heading). Matches are highlighted with the CSS Custom Highlight API, so the DOM (and its translation) is untouched.
import { $ } from "../core/dom";
import { originalOf, tr } from "../i18n";

const page = () => document.querySelector<HTMLElement>('.page[data-page="settings"]')!;
const norm = (s: string) => s.toLowerCase().replace(/\s+/g, " ").trim();

type Hl = { set(name: string, h: unknown): void; delete(name: string): void };
const highlights = (CSS as unknown as { highlights?: Hl }).highlights;
const Highlight = (window as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;

/** Mark every place a word appears in the text nodes under `el`. */
function mark(el: Element, words: string[], out: Range[]) {
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    const t = n.textContent!.toLowerCase();
    for (const w of words)
      for (let at = t.indexOf(w); at >= 0; at = t.indexOf(w, at + w.length)) {
        const r = new Range();
        r.setStart(n, at);
        r.setEnd(n, at + w.length);
        out.push(r);
      }
  }
}

/** What a row can be found by: its text as shown plus, in English, the Indonesian original (so both languages work). */
function textOf(el: Element) {
  let s = (el as HTMLElement).dataset?.find ?? ""; // words people look for that are not on screen
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) s += ` ${n.textContent} ${originalOf(n) ?? ""}`;
  return s;
}

function filter(q: string) {
  const words = norm(q).split(" ").filter(Boolean);
  const has = (s: string) => words.every((w) => norm(s).includes(w));
  const ranges: Range[] = [];
  let shown = 0;
  for (const sec of page().querySelectorAll<HTMLElement>("section.panel")) {
    const h2 = sec.querySelector("h2");
    const whole = words.length > 0 && !!h2 && has(textOf(h2));
    let any = false;
    for (const li of sec.querySelectorAll<HTMLElement>(":scope > ul > li")) {
      const label = li.querySelector("label") ?? li;
      const hit = !words.length || whole || has(textOf(label));
      li.classList.toggle("ss-miss", !hit);
      if (hit && words.length && !whole) mark(label, words, ranges);
      if (hit && li.offsetParent !== null) any = true;
    }
    if (whole && h2) mark(h2, words, ranges);
    // the history list has no option rows: it stays only when its heading matches
    const rowless = !sec.querySelector(":scope > ul > li");
    const keep = !words.length || whole || any;
    sec.classList.toggle("ss-miss", !keep && (!rowless || words.length > 0));
    if (keep && !sec.hidden) shown++;
  }
  page().classList.toggle("ss-on", words.length > 0);
  const empty = $("ss-empty");
  empty.hidden = !words.length || shown > 0;
  if (!empty.hidden) empty.textContent = `${tr("Tidak ada pengaturan yang cocok dengan")} “${q.trim()}”`;
  if (highlights && Highlight) {
    if (ranges.length) highlights.set("ss", new Highlight(...ranges));
    else highlights.delete("ss");
  }
}

/** The field fits what is typed: at least the open width, at most 320 px. */
function fit(input: HTMLInputElement) {
  const box = $("set-search");
  const probe = $("ss-probe");
  probe.textContent = input.value || input.placeholder;
  box.style.setProperty("--w", `${Math.min(320, Math.max(180, probe.offsetWidth + 58))}px`);
  box.classList.toggle("typed", !!input.value);
}

/** Leaving Settings: play the slide-out, then let it go (display: none comes back with the class). */
export function hideSetSearch() {
  const box = $("set-search");
  if (box.offsetParent === null || box.classList.contains("out")) return;
  box.classList.add("out");
  const done = () => box.classList.remove("out");
  box.addEventListener("animationend", done, { once: true });
  setTimeout(done, 400); // no animation (motion off): don't wait for an event that never comes
}

export function clearSetSearch() {
  const input = $<HTMLInputElement>("ss-input");
  if (!input.value) return;
  input.value = "";
  fit(input);
  filter("");
}

export function initSetSearch() {
  const box = $("set-search");
  const input = $<HTMLInputElement>("ss-input");
  input.addEventListener("input", () => {
    fit(input);
    filter(input.value);
    if (input.value) page().scrollTop = 0;
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      if (input.value) clearSetSearch();
      else input.blur();
    } else if (e.key === "Enter") {
      // jump to the first match
      const li = page().querySelector<HTMLElement>("section.panel:not(.ss-miss) li:not(.ss-miss):not([hidden])");
      li?.scrollIntoView({ block: "center", behavior: "smooth" });
      li?.classList.remove("ss-flash"), void li?.offsetWidth, li?.classList.add("ss-flash");
    }
  });
  // a click on the magnifier opens it for typing straight away
  box.addEventListener("mousedown", (e) => {
    if (e.target !== input) e.preventDefault(), input.focus();
  });
  // Ctrl+F on the Settings page goes to the search
  document.addEventListener("keydown", (e) => {
    if (e.ctrlKey && e.key.toLowerCase() === "f" && document.body.dataset.tab === "settings") e.preventDefault(), input.focus(), input.select();
  });
  fit(input);
  document.addEventListener("lang", () => fit(input)); // the hint has another length
}
