// Custom look for every <select> in the window. The real <select> stays in the page (hidden) and remains the
// source of truth: code keeps reading .value, setting .value / innerHTML and listening for "change". This file only
// draws a button that shows the chosen option and a menu to pick from, and forwards the pick as a "change" event.

const menu = document.createElement("div");
menu.className = "cmenu";
menu.hidden = true;
menu.setAttribute("role", "listbox");
document.body.append(menu);

const buttons = new WeakMap<HTMLSelectElement, HTMLButtonElement>();
let openFor: HTMLSelectElement | null = null;

function label(sel: HTMLSelectElement): string {
  const o = sel.selectedOptions[0] ?? sel.options[0];
  return o?.textContent?.trim() || "";
}

/** A little screen with a block where the popup goes (selects marked data-screens, e.g. popup position). */
const screen = (v: string) => `<b class="scr" data-p="${v}"><i></i></b>`;

/** Button text + disabled state follow the <select>. */
function sync(sel: HTMLSelectElement) {
  const b = buttons.get(sel);
  if (!b) return;
  const text = b.querySelector("span")!;
  text.toggleAttribute("data-no-tr", !!sel.selectedOptions[0]?.matches("[data-no-tr]")); // a name the user typed
  text.textContent = label(sel);
  if (sel.hasAttribute("data-screens")) b.querySelector(".scr")!.setAttribute("data-p", sel.value);
  b.disabled = sel.disabled;
  b.title = sel.title;
}

function enhance(sel: HTMLSelectElement) {
  if (buttons.has(sel)) return;
  const b = document.createElement("button");
  b.type = "button";
  b.className = "csel";
  b.innerHTML = sel.hasAttribute("data-screens") ? `${screen(sel.value)}<span></span><i>▾</i>` : `<span></span><i>▾</i>`;
  b.setAttribute("aria-haspopup", "listbox");
  if (sel.id) b.dataset.for = sel.id;
  sel.classList.add("csel-native");
  sel.tabIndex = -1;
  sel.after(b);
  buttons.set(sel, b);
  sync(sel);
  // options rebuilt, translated, or disabled toggled -> refresh the button
  new MutationObserver(() => sync(sel)).observe(sel, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["disabled", "title"] });
  b.addEventListener("click", (e) => {
    e.stopPropagation();
    if (openFor === sel) close();
    else open(sel);
  });
  b.addEventListener("keydown", (e) => {
    if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
      e.preventDefault();
      open(sel);
    }
  });
}

function open(sel: HTMLSelectElement) {
  close();
  const b = buttons.get(sel)!;
  const screens = sel.hasAttribute("data-screens");
  // one that can't be chosen but says why (title) stays pointable, so its tooltip can show
  const off = (o: HTMLOptionElement) => (!o.disabled ? "" : o.title ? `aria-disabled="true" data-tip="${o.title}"` : "disabled");
  const item = (o: HTMLOptionElement) =>
    `<button type="button" role="option" data-v="${encodeURIComponent(o.value)}" class="${o.selected ? "on" : ""}" ${off(o)} ${o.hidden ? "hidden" : ""}>${screens ? screen(o.value) : ""}<span ${o.matches("[data-no-tr]") ? "data-no-tr" : ""}>${o.innerHTML}</span></button>`;
  menu.classList.toggle("screens", screens);
  menu.innerHTML = [...sel.children]
    .map((c) =>
      c instanceof HTMLOptGroupElement
        ? `<h6>${c.label}</h6>${[...c.children].map((o) => item(o as HTMLOptionElement)).join("")}`
        : item(c as HTMLOptionElement),
    )
    .join("");
  menu.hidden = false;
  openFor = sel;
  b.classList.add("open");
  // under the button, at least as wide; flip up when there's no room below
  const r = b.getBoundingClientRect();
  menu.style.minWidth = `${r.width}px`;
  menu.style.maxHeight = `min(320px, ${Math.max(innerHeight - r.bottom, r.top) - 12}px)`; // a long list in a small window scrolls instead of covering its button
  const m = { width: menu.offsetWidth, height: menu.offsetHeight }; // not getBoundingClientRect: it opens at 96%, still growing
  const below = r.bottom + 4 + m.height <= innerHeight - 8;
  menu.classList.toggle("up", !below);
  menu.style.top = `${below ? r.bottom + 4 : Math.max(8, r.top - 4 - m.height)}px`;
  menu.style.left = `${Math.max(8, Math.min(r.left, innerWidth - m.width - 8))}px`;
  const on = menu.querySelector<HTMLButtonElement>("button.on");
  (on ?? menu.querySelector<HTMLButtonElement>("button:not(:disabled, [aria-disabled])"))?.focus({ preventScroll: true });
  if (on) menu.scrollTop = on.offsetTop - menu.clientHeight / 2; // chosen option in view (long lists)
}

function close() {
  if (!openFor) return;
  buttons.get(openFor)?.classList.remove("open");
  menu.hidden = true;
  openFor = null;
}

function pick(v: string) {
  const sel = openFor;
  if (!sel) return;
  const changed = sel.value !== v;
  sel.value = v;
  close();
  buttons.get(sel)?.focus({ preventScroll: true });
  sync(sel);
  if (changed) {
    sel.dispatchEvent(new Event("input", { bubbles: true }));
    sel.dispatchEvent(new Event("change", { bubbles: true }));
  }
}

menu.addEventListener("click", (e) => {
  e.stopPropagation();
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-v]");
  if (b && !b.disabled && b.ariaDisabled !== "true") pick(decodeURIComponent(b.dataset.v!));
});
menu.addEventListener("keydown", (e) => {
  const items = [...menu.querySelectorAll<HTMLButtonElement>("button:not(:disabled, [aria-disabled])")];
  const i = items.indexOf(document.activeElement as HTMLButtonElement);
  // in the screens grid (3 across) up/down jump a row, left/right move one
  const row = menu.classList.contains("screens") ? 3 : 1;
  if (e.key === "ArrowDown") items[Math.min(items.length - 1, i + row)]?.focus();
  else if (e.key === "ArrowUp") items[Math.max(0, i - row)]?.focus();
  else if (row > 1 && e.key === "ArrowRight") items[Math.min(items.length - 1, i + 1)]?.focus();
  else if (row > 1 && e.key === "ArrowLeft") items[Math.max(0, i - 1)]?.focus();
  else if (e.key === "Escape" || e.key === "Tab") {
    const sel = openFor;
    close();
    if (sel) buttons.get(sel)?.focus();
  } else return;
  e.preventDefault();
});
// any press outside closes it, caught early so a handler that stops the click (mouse-button menu, macro pad, ...)
// can't leave it hanging open; a press on its own button is left to the button, which toggles it
document.addEventListener(
  "pointerdown",
  (e) => {
    if (!openFor) return;
    const t = e.target as Node;
    if (menu.contains(t) || buttons.get(openFor)?.contains(t)) return;
    close();
  },
  true,
);
document.addEventListener("click", close);
window.addEventListener("blur", close); // switching to another window
window.addEventListener("resize", close);
// scrolling the page closes it (the button moved away), scrolling inside the menu doesn't
document.addEventListener("scroll", (e) => e.target !== menu && close(), true);

// code that sets .value directly must also update the button
const desc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!;
Object.defineProperty(HTMLSelectElement.prototype, "value", {
  configurable: true,
  get() {
    return desc.get!.call(this);
  },
  set(v: string) {
    desc.set!.call(this, v);
    sync(this);
  },
});

/** Enhance every <select> now and any that appear later (lists that re-render). */
export function initSelects() {
  document.querySelectorAll("select").forEach((s) => enhance(s));
  new MutationObserver((list) => {
    for (const m of list)
      m.addedNodes.forEach((n) => {
        if (n instanceof HTMLSelectElement) enhance(n);
        else if (n instanceof HTMLElement) n.querySelectorAll("select").forEach((s) => enhance(s));
      });
  }).observe(document.body, { childList: true, subtree: true });
}
