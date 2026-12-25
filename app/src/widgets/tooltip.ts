// Info boxes near the cursor, in the app's own style (replaces the browser's title tooltips).
// Point at a setting's name to read what it does: the description that used to sit under it lives in the box now.
// Sources, first match wins:
//   - a description that sits inside the element (TIP_SOURCES below; the CSS hides it so pages stay clean)
//   - data-tip-from="#id": the text of another (hidden) element, e.g. a longer note under a list
//   - data-tip="…" on any element
//   - title="…" on any element (moved to data-tip on first hover, so the browser's own tooltip never shows)
// Texts go through tr(), so they follow the language. One box for the whole window; nothing runs until a hover.

import { tr } from "../i18n";

/**
 * [host element, its description child, the text you point at (null = the host's own text)].
 * Only the text itself opens the box, never the empty space of a wide row or heading.
 * Children with an id are live values and stay visible.
 */
const TIP_SOURCES: [string, string, string | null][] = [
  [".opts li > label", ":scope > small:not([id])", null], // setting rows on every tab
  ["h2", ":scope > small:not([id])", null], // panel headings
  [".mode", ".mode-head > small", ".mode-head > b"], // Software / Onboard cards
  [".facts li", ":scope > span", ":scope > b"], // "Detected ways of charging" on the Battery tab
];

/** The pointable text of a host: its own text nodes wrapped once in <span class="tip-hot"> (underlined by CSS). */
function hotOf(host: HTMLElement, hot: string | null): HTMLElement[] {
  if (hot) {
    const el = host.querySelector<HTMLElement>(hot);
    el?.classList.add("tip-hot");
    return el ? [el] : [];
  }
  for (const n of [...host.childNodes]) {
    if (n.nodeType !== Node.TEXT_NODE || !n.textContent?.trim()) continue;
    const span = document.createElement("span");
    span.className = "tip-hot";
    n.replaceWith(span);
    span.append(n);
  }
  return [...host.querySelectorAll<HTMLElement>(":scope > .tip-hot")];
}

/** Hosts present at startup get their text wrapped up front, so the dotted underline shows before the first hover. */
function wrapAll() {
  for (const [sel, child, hot] of TIP_SOURCES) {
    for (const host of document.querySelectorAll<HTMLElement>(sel)) if (host.querySelector(child)?.textContent?.trim()) hotOf(host, hot);
  }
  for (const host of document.querySelectorAll<HTMLElement>("[data-tip-from]")) hotOf(host, null);
}

const DELAY_MS = 380; // short enough to feel quick, long enough not to flash while just passing over
const GAP = 14; // px between the cursor and the box

let box: HTMLDivElement | null = null;
let target: HTMLElement | null = null;
let timer = 0;
let mx = 0;
let my = 0;

/** The info text for an element under the cursor, and the element it belongs to. */
function tipFor(el: Element | null): { el: HTMLElement; text: string } | null {
  for (let e = el as HTMLElement | null; e && e !== document.body; e = e.parentElement) {
    for (const [sel, child, hot] of TIP_SOURCES) {
      if (!e.matches(sel)) continue;
      const t = e.querySelector(child)?.textContent?.trim();
      if (!t) continue;
      const spot = hotOf(e, hot).find((h) => h.contains(el));
      return spot ? { el: spot, text: t } : null; // empty part of the row / heading: no box
    }
    if (e.dataset.tipFrom) {
      const t = document.querySelector(e.dataset.tipFrom)?.textContent?.replace(/\s+/g, " ").trim();
      const spot = hotOf(e, null).find((h) => h.contains(el));
      return t && spot ? { el: spot, text: t } : null;
    }
    if (e.title) {
      e.dataset.tip = e.title;
      e.removeAttribute("title");
    }
    if (e.dataset.tip) return { el: e, text: e.dataset.tip };
  }
  return null;
}

function place() {
  if (!box) return;
  const r = box.getBoundingClientRect();
  const vw = innerWidth;
  const vh = innerHeight;
  let x = mx + GAP;
  let y = my + GAP + 4;
  if (x + r.width > vw - 8) x = Math.max(8, mx - GAP - r.width); // flip left near the right edge
  if (y + r.height > vh - 8) y = Math.max(8, my - GAP - r.height); // flip up near the bottom
  box.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
}

function show(text: string) {
  box ??= Object.assign(document.createElement("div"), { className: "tipbox", role: "tooltip" });
  if (!box.isConnected) document.body.append(box);
  box.textContent = text.split("\n").map((l) => tr(l)).join("\n"); // lines are translated one by one
  box.classList.remove("on");
  place();
  void box.offsetWidth;
  box.classList.add("on");
}

function hide() {
  clearTimeout(timer);
  target = null;
  box?.classList.remove("on");
}

export function initTooltips() {
  wrapAll();
  document.addEventListener(
    "pointerover",
    (e) => {
      const hit = tipFor(e.target as Element);
      if (hit?.el === target) return;
      hide();
      if (!hit) return;
      target = hit.el;
      timer = window.setTimeout(() => target === hit.el && show(hit.text), DELAY_MS);
    },
    { passive: true },
  );
  document.addEventListener(
    "pointermove",
    (e) => {
      mx = e.clientX;
      my = e.clientY;
      if (box?.classList.contains("on")) place();
    },
    { passive: true },
  );
  document.addEventListener("pointerout", (e) => {
    if (target && !target.contains(e.relatedTarget as Node)) hide();
  });
  // clicking, typing, scrolling or leaving the window closes it
  for (const ev of ["pointerdown", "keydown", "wheel"]) document.addEventListener(ev, hide, { passive: true, capture: true });
  window.addEventListener("blur", hide);
}
