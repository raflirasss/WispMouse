// The small list in the panel: which mouse to add, or to put in the place of `forUnit`.
import { STABLE } from "../../data/brands";
import { go, label, mice, rowsOf } from "./catalog";
import { connect, main, moved, swap } from "./mice";
import { panel } from "./panel";
import { esc } from "../../core/dom";
import type { Unit } from "./types";

const picker = document.createElement("div");
let pickText!: HTMLInputElement;
let pickList!: HTMLElement;
let forUnit: Unit | null = null;
/** Places in the list of the mice people have tested. */
let tested: number[] = [];

export function initPicker() {
  picker.className = "dv-pick";
  picker.hidden = true;
  picker.innerHTML = `<b></b><input type="search" placeholder="Cari merek atau model" aria-label="Cari merek atau model" spellcheck="false"><div class="dv-list"></div>`;
  panel.append(picker);
  pickText = picker.querySelector("input")!;
  pickList = picker.querySelector<HTMLElement>(".dv-list")!;
  tested = [...STABLE].map((name) => mice.findIndex((m) => m.model === name)).filter((i) => i >= 0);
  pickText.addEventListener("input", drawPick);
  picker.addEventListener("keydown", (e) => {
    const rows = [...pickList.querySelectorAll<HTMLButtonElement>("[data-pick]")];
    const i = rows.indexOf(picker.ownerDocument.activeElement as HTMLButtonElement);
    if (e.key === "Escape") closePick();
    else if (e.key === "Enter" && e.target === pickText) rows[0]?.click();
    else if (e.key === "ArrowDown") rows[Math.min(rows.length - 1, i + 1)]?.focus();
    else if (e.key === "ArrowUp") i > 0 ? rows[i - 1].focus() : pickText.focus();
    else return;
    e.preventDefault();
    e.stopPropagation();
  });
  panel.addEventListener("pointerdown", (e) => !picker.contains(e.target as Node) && closePick(false), true);
  document.addEventListener("pointerdown", () => closePick(false), true); // the app next to it
}

function drawPick() {
  const row = (m: (typeof mice)[number], i: number) => `<button type="button" data-pick="${i}" class="${forUnit && forUnit.driver === m.id && forUnit.name === m.shown ? "on" : ""}" title="${esc(m.shown)}">${label(m)}</button>`;
  const own = pickText.value ? "" : `<h4>Sudah dites<i>${tested.length}</i></h4>${tested.map((i) => row(mice[i], i)).join("")}`;
  pickList.innerHTML = own + rowsOf(pickText.value, row);
  pickList.scrollTop = 0;
}
export function openPick(from: HTMLElement, x: Unit | null) {
  forUnit = x;
  picker.querySelector("b")!.textContent = x ? `Ganti ${x.name} dengan` : "Tambah mouse";
  pickText.value = "";
  drawPick();
  picker.hidden = false;
  // under what was clicked, or as low as the window allows
  picker.style.top = `${Math.max(8, Math.min((from.closest(".dv-unit") ?? from).getBoundingClientRect().bottom + 4, panel.clientHeight - picker.offsetHeight - 8))}px`;
  pickText.focus({ preventScroll: true });
}
function closePick(back = true) {
  if (picker.hidden) return;
  picker.hidden = true;
  if (back) panel.querySelector<HTMLElement>(forUnit ? `[data-unit="${forUnit.id}"][data-do="swap"]` : '[data-act="pick"]')?.focus({ preventScroll: true });
}
export function picked(i: number) {
  const [m, x] = [mice[i], forUnit];
  closePick();
  if (x === main) return go(i); // the first mouse is the one of the address
  if (x) return swap(x, m);
  connect(m.id, m.model);
  moved();
}
