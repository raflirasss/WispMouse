// The drawing of the mouse next to the button list.
import { openMenu } from "./menu";
import { mouseSvg, type Part, shapeFor, type Tag } from "./mouseshape";
import { $, esc } from "../core/dom";
import { caps } from "../core/limits";
import { app } from "../core/state";

/** The drawing: which part each button slot is (by slot, or by its label when the driver names the buttons itself).
 *  A button without a place here is only in the list. */
const PARTS: [part: Part, slot: number, label: RegExp][] = [
  ["left", 0, /^(klik )?kiri$/i],
  ["right", 1, /^(klik )?kanan$/i],
  ["middle", 2, /tengah/i],
  ["front", 4, /depan|forward/i],
  ["back", 3, /belakang|^back/i],
  ["dpi", 5, /dpi/i],
  ["paddle", -1, /paddle/i],
  ["up", 6, /scroll atas/i],
  ["down", 7, /scroll bawah/i],
];

let drawn = "";

export function drawMouse(names: string[], slots: number[], own: boolean) {
  const c = caps();
  const key = JSON.stringify([c?.id, app.dev?.firmware?.model, names, slots]);
  if (key === drawn) return; // unchanged: keep the hover highlight
  drawn = key;
  const slotOf = partSlots(names, own);
  const tags: Tag[] = Object.entries(slotOf).filter(([, at]) => slots.includes(at)).map(([part, at]) => ({ part: part as Part, slot: at, n: slots.indexOf(at) + 1 }));
  const name = (c?.name ?? "").toUpperCase();
  $("mouse-svg").innerHTML = mouseSvg(shapeNow(), slotOf, tags, name.length <= 10 ? esc(name) : "");
}

export function partSlots(names: string[], own: boolean) {
  const out: Partial<Record<Part, number>> = {};
  for (const [part, slot, label] of PARTS) {
    const at = own ? names.findIndex((n) => label.test(n)) : names[slot] ? slot : -1;
    if (at >= 0) out[part] = at;
  }
  return out;
}

export const shapeNow = (c = caps()) => shapeFor([app.dev?.firmware?.model, c?.models?.length === 1 ? c.models[0] : null, c?.name]);

// button map: hovering a row lights its part of the mouse drawing and the other way round;
// clicking a part opens its dropdown
function highlight(slot: string | null) {
  document.querySelectorAll<Element>("#mouse-svg [data-slot], #buttons li[data-slot]").forEach((el) =>
    el.classList.toggle("hl", slot != null && el.getAttribute("data-slot") === slot),
  );
}

/** Hovering a row lights its part of the drawing and the other way round; clicking a part opens its dropdown. */
export function initDrawing() {
  document.querySelector(".btnmap")!.addEventListener("mouseover", (e) => {
    const el = (e.target as Element).closest("[data-slot]");
    highlight(el?.getAttribute("data-slot") ?? null);
  });
  document.querySelector(".btnmap")!.addEventListener("mouseleave", () => highlight(null));
  $("mouse-svg").addEventListener("click", (e) => {
    e.stopPropagation();
    const slot = (e.target as Element).closest("[data-slot]")?.getAttribute("data-slot");
    const btn = slot && document.querySelector<HTMLButtonElement>(`#buttons .bsel[data-btn="${slot}"]`);
    if (btn) openMenu(btn);
  });
}
