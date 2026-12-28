// The dropdown of a button: normal actions on the left, saved onboard macros on the right.
import { $, esc } from "../core/dom";
import { edit, layerOn, live, setButton, storedView, view } from "../core/draft";
import { caps } from "../core/limits";
import { app } from "../core/state";
import type { Button } from "../core/types";
import { ONBOARD_SLOT, showMode } from "../pages/autoclick";
import { selectMacroSlot, userSlots } from "../pages/macro";
import { ask } from "../widgets/dialog";
import { actionLabel, actionsFor, refused, sameButton } from "./actions";
import { captureKey } from "./key-capture";
import { comboName } from "./keys";

export const G_SHIFT: Button = [0xc0, 0x90, 0x0b, 0];

// ---- button action menu: normal actions on the left, saved onboard macros on the right
const menu = document.createElement("div");

menu.className = "bmenu";
menu.hidden = true;
let menuFor: HTMLButtonElement | null = null;

export function openMenu(anchor: HTMLButtonElement) {
  const slot = Number(anchor.dataset.btn);
  const cur = layerOn() ? storedView()?.gshift[slot] : (app.draft ?? app.dev)?.buttons?.[slot];
  if (!cur || !live()) return;
  const item = (val: string, label: string, on: boolean) => `<button data-pick="${val}" class="${on ? "on" : ""}">${label}</button>`;
  // an action the list doesn't have (set in the official app) shows on top: it stays until something else is picked
  const listed = cur[0] === 0x10 || cur[0] === 0x70 || actionsFor(caps()).some((a) => sameButton(a.code, cur));
  const custom = listed ? "" : `<button class="on" disabled>${esc(actionLabel(cur))}</button><span class="bm-sep"></span>`;
  const actions = custom + actionsFor(caps())
    .map((a, k) => ({ ...a, k })) // the number stays the place in the full list
    .filter((a) => !refused(caps(), slot, a.code))
    .map((a, at, all) => `${a.group && a.group !== all[at - 1]?.group ? `<h6>${esc(a.group)}</h6>` : ""}${item(`a${a.k}`, esc(a.label), sameButton(a.code, cur))}`)
    .join("");
  const bound = (s: number) => cur[0] === 0x70 && cur[1] === s;
  const mode = (s: number) => (bound(s) ? ` <small>${actionLabel(cur).replace(/^.*\(/, "(")}</small>` : "");
  // autoclicker (slot 10, no number; right, middle and side buttons only) first, then every macro slot; an empty slot opens the Macro tab to fill it
  const ac = caps()?.onboard_autoclick === false || slot > 4 ? "" : app.prefs?.onboard
    ? item("ac", `<span class="bm-ac">⟳</span>Autoclicker${mode(ONBOARD_SLOT)}`, bound(ONBOARD_SLOT))
    : item("goto-ac", `<span class="bm-ac">⟳</span>Autoclicker <small>atur dulu →</small>`, false).replace("<button", '<button class="empty"');
  const slots = Array.from({ length: userSlots(app.dev) }, (_, s) => {
    if (caps()?.macro_slot_is_button && s !== slot) return ""; // each button has its own slot
    const m = app.prefs?.macros?.[s];
    return m
      ? item(`m${s}`, `<i class="tag">${s + 1}</i><span data-no-tr>${esc(m.name)}</span>${mode(s)}`, bound(s))
      : `<button data-pick="goto-m${s}" class="empty"><i class="tag">${s + 1}</i>kosong <small>buat →</small></button>`;
  }).join("");
  // a keyboard key / shortcut: press it in the small capture box that opens next
  const kb = item("kb", `<span class="bm-ac">⌨</span>Tombol keyboard…${cur[0] === 0x10 ? ` <small>${esc(comboName(cur[1], cur[2]))}</small>` : ""}`, cur[0] === 0x10);
  menu.innerHTML = `<div class="bm-col ${actionsFor(caps()).length > 20 ? "wide" : ""}">${actionsFor(caps())[0]?.group ? "" : "<h6>Fungsi tombol</h6>"}${actions}${caps()?.no_key_combos ? "" : `<span class="bm-sep"></span>${kb}`}</div>
    ${caps()?.macros === false ? "" : `<div class="bm-col bm-macro"><h6>Macro onboard</h6>${ac && `${ac}<span class="bm-sep"></span>`}${slots}</div>`}`;
  menu.hidden = false;
  menu.querySelector(".bm-col button.on")?.scrollIntoView({ block: "nearest" });
  menuFor = anchor;
  anchor.classList.add("open");
  // under the button, right edges aligned; flip above when there's no room below
  const r = anchor.getBoundingClientRect();
  const [mw, mh] = [menu.offsetWidth, menu.offsetHeight]; // not getBoundingClientRect: it opens at 96%, still growing
  const top = r.bottom + 4 + mh > innerHeight - 8 ? Math.max(8, r.top - 4 - mh) : r.bottom + 4;
  menu.style.top = `${top}px`;
  menu.style.left = `${Math.max(8, Math.min(r.right - mw, innerWidth - mw - 8))}px`;
}

function closeMenu() {
  menu.hidden = true;
  menuFor?.classList.remove("open");
  menuFor = null;
}

export function initMenu() {
  document.body.append(menu);
  $("buttons").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>(".bsel");
    if (!b) return;
    e.stopPropagation();
    if (menuFor === b) closeMenu();
    else (closeMenu(), openMenu(b));
  });
  menu.addEventListener("click", (e) => {
    e.stopPropagation();
    const pick = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-pick]")?.dataset.pick;
    if (!pick || !menuFor) return;
    const slot = Number(menuFor.dataset.btn);
    const anchor = menuFor;
    const at = layerOn();
    closeMenu();
    choose(pick, slot, anchor, at);
  });
  document.addEventListener("click", () => menuFor && closeMenu());
  document.addEventListener("keydown", (e) => e.key === "Escape" && menuFor && closeMenu());
  window.addEventListener("resize", () => menuFor && closeMenu());
  document.querySelector("main")!.addEventListener("scroll", () => menuFor && closeMenu());
}

/** `at`: the G-Shift layer was shown when the menu was used. */
function choose(pick: string, slot: number, anchor: HTMLButtonElement, at: number) {
  if (pick === "kb") {
    captureKey(anchor, (mods, usage) => {
      setButton(slot, [0x10, mods, usage, 0], at);
    });
  } else if (pick.startsWith("goto-m")) {
    document.querySelector<HTMLButtonElement>('[data-tab="macro"]')?.click();
    selectMacroSlot(Number(pick.slice(6)));
  } else if (pick === "goto-ac") {
    document.querySelector<HTMLButtonElement>('[data-tab="autoclick"]')?.click();
    showMode("onboard");
  } else if (pick === "ac") {
    const hold = app.prefs?.onboard?.hold ?? true;
    edit((d) => (d.buttons[slot] = [0x70, ONBOARD_SLOT, 1, hold ? 2 : 3])); // same mode as saved in the Autoclicker tab
  } else if (pick.startsWith("m")) {
    const modes = caps()?.macro_modes;
    const mode = !modes?.length || modes.includes(0) ? 0 : modes[0];
    // where the play mode belongs to the macro, it plays the way the other button already plays it
    const n = Number(pick.slice(1));
    const twin = caps()?.macro_one_mode ? view()?.buttons.find((b, i) => i !== slot && b[0] === 0x70 && b[1] === n) : undefined;
    setButton(slot, twin ? [...twin] : [0x70, n, 1, mode]); // macro, once per press where the mouse can
  } else {
    const a = actionsFor(caps())[Number(pick.slice(1))];
    // easy to press by accident: ask once, when it is picked
    if (a && /^(Matikan|Tidurkan) PC$/.test(a.label)) {
      const off = a.label === "Matikan PC";
      const text = off ? "Sekali tombol ini ditekan, PC langsung mati. Pekerjaan yang belum disimpan bisa hilang." : "Sekali tombol ini ditekan, PC langsung tidur.";
      return void ask(text, { title: off ? "Pasang Matikan PC?" : "Pasang Tidurkan PC?", ok: "Pasang", danger: true }).then((yes) => yes && live() && edit((d) => (d.buttons[slot] = [...a.code] as Button)));
    }
    if (a) setButton(slot, [...a.code] as Button);
  }
}
