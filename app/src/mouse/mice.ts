// More than one mouse connected: the name in the title strip becomes a button with the list to choose from.
// The list itself comes from Rust (DevState.mice, device/mice.rs); nothing here runs while there is only one mouse.
import { invoke } from "../core/api";
import { tr } from "../i18n";
import type { ConnectedMouse, DevState } from "../core/types";

const btn = document.getElementById("mice-btn")!;
const count = document.getElementById("mice-n")!;
const menu = document.createElement("div");
menu.className = "cmenu mice";
menu.hidden = true;
menu.setAttribute("role", "listbox");
document.body.append(menu);

let mice: ConnectedMouse[] = [];
let last = "";
let blocked = false;
let told = 0;
let pick: (m: ConnectedMouse) => void = () => {};
let tell: (n: number) => void = () => {};

/** Two of the same model get a number, in the order of the list. */
function title(m: ConnectedMouse): string {
  const same = mice.filter((o) => o.name === m.name);
  return same.length > 1 ? `${tr(m.name)} #${same.indexOf(m) + 1}` : tr(m.name);
}

function draw() {
  const at = document.activeElement?.closest<HTMLElement>(".cmenu.mice button")?.dataset.id;
  menu.replaceChildren(
    ...mice.map((m) => {
      const b = document.createElement("button");
      b.type = "button";
      b.dataset.id = m.id;
      b.className = `${m.active ? "on" : ""} ${m.answers ? "" : "off"}`;
      b.setAttribute("role", "option");
      b.setAttribute("aria-selected", String(m.active));
      b.disabled = blocked && !m.active;
      const name = document.createElement("b");
      name.textContent = title(m);
      const sub = document.createElement("small");
      sub.textContent = m.answers ? tr(m.mode ?? "Terhubung") : tr("Tidak merespon, nyalakan mouse-nya");
      const lvl = document.createElement("span");
      lvl.className = "lvl";
      lvl.textContent = m.answers && m.battery != null ? `${m.battery}%` : "";
      b.append(name, lvl, sub);
      return b;
    }),
  );
  if (at) menu.querySelector<HTMLButtonElement>(`button[data-id="${at}"]`)?.focus({ preventScroll: true });
}

function open() {
  invoke("find_mice", { opened: true }).catch(() => {}); // the rows follow with the next state
  draw();
  menu.hidden = false;
  btn.classList.add("open");
  btn.setAttribute("aria-expanded", "true");
  const r = btn.getBoundingClientRect();
  menu.style.top = `${r.bottom + 5}px`;
  menu.style.left = `${Math.max(8, r.left)}px`;
  (menu.querySelector<HTMLButtonElement>("button.on") ?? menu.querySelector("button"))?.focus({ preventScroll: true });
}

function close(back = false) {
  if (menu.hidden) return;
  menu.hidden = true;
  btn.classList.remove("open");
  btn.setAttribute("aria-expanded", "false");
  if (back) btn.focus({ preventScroll: true });
}

/** `busy`: the mouse is being written or switched, so nothing can be picked. */
export function renderMice(dev: DevState | null, busy: boolean) {
  // the mouse in use has fresher values than the last look at the list
  mice = (dev?.mice ?? []).map((m) => (m.active ? { ...m, mode: dev!.mode ?? m.mode, battery: dev!.battery?.percent ?? m.battery, answers: dev!.connected && dev!.responding } : m));
  blocked = busy;
  const many = mice.length > 1;
  const now = JSON.stringify([mice, busy]);
  if (now === last) return;
  last = now;
  count.hidden = !many;
  count.textContent = many ? String(mice.length) : "";
  if (many) {
    btn.setAttribute("role", "button");
    btn.tabIndex = 0;
    btn.setAttribute("aria-haspopup", "listbox");
    count.dataset.tip = "Pilih mouse yang mau diatur";
    if (mice.length > told) tell(mice.length);
  } else {
    close();
    for (const a of ["role", "tabindex", "aria-haspopup", "aria-expanded"]) btn.removeAttribute(a);
  }
  told = many ? Math.max(told, mice.length) : told;
  if (!menu.hidden) draw();
}

/** `onPick`: a row was clicked; `onMore`: a second mouse showed up (once per start). */
export function initMice(onPick: (m: ConnectedMouse) => void, onMore: (n: number) => void) {
  [pick, tell] = [onPick, onMore];
}

btn.addEventListener("click", () => mice.length > 1 && (menu.hidden ? open() : close()));
btn.addEventListener("keydown", (e) => {
  if (mice.length > 1 && ["Enter", " ", "ArrowDown"].includes(e.key)) e.preventDefault(), open();
});
menu.addEventListener("click", (e) => {
  const id = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-id]")?.dataset.id;
  const m = mice.find((x) => x.id === id);
  close(true);
  if (m) pick(m);
});
menu.addEventListener("keydown", (e) => {
  const items = [...menu.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  const i = items.indexOf(document.activeElement as HTMLButtonElement);
  if (e.key === "ArrowDown") items[Math.min(items.length - 1, i + 1)]?.focus();
  else if (e.key === "ArrowUp") items[Math.max(0, i - 1)]?.focus();
  else if (e.key === "Escape" || e.key === "Tab") close(true);
  else return;
  e.preventDefault();
});
document.addEventListener("pointerdown", (e) => !menu.contains(e.target as Node) && !btn.contains(e.target as Node) && close(), true);
window.addEventListener("blur", () => close());
window.addEventListener("resize", () => close());
// a mouse that was switched on meanwhile
window.addEventListener("focus", () => mice.length > 1 && invoke("find_mice", { opened: false }).catch(() => {}));
