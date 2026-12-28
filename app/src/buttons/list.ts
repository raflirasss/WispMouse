// The list of the mouse's buttons, next to the drawing.
import { $, esc } from "../core/dom";
import { layerOn, storedView } from "../core/draft";
import { buttonsOnSave, caps, limits } from "../core/limits";
import { type Edit, app } from "../core/state";
import type { Button } from "../core/types";
import { BUTTON_NAMES, actionLabel, remappable, sameButton, unreadable } from "./actions";
import { drawMouse } from "./drawing";
import { G_SHIFT } from "./menu";

export function renderButtons(v: Edit) {
  // listed front side button first: 3 = Depan (forward), 4 = Belakang (back), as numbered on the drawing
  // driver labels per button slot (button_labels[i] is v.buttons[i]; "" = the mouse has no such button); none = Spirit's
  const own = caps()?.button_labels ?? [];
  const names = own.length ? own : BUTTON_NAMES;
  const slots = remappable(caps(), limits()).filter((i) => names[i]);
  const shown = layerOn() ? storedView()!.gshift : v.buttons;
  $("layer-row").hidden = $("layer-note").hidden = !buttonsOnSave();
  if (buttonsOnSave()) {
    document.querySelectorAll<HTMLElement>("#layer button").forEach((b) => b.classList.toggle("on", Number(b.dataset.layer) === app.layer));
    const hasShift = v.buttons.some((b) => sameButton(b, G_SHIFT));
    const text = !app.layer ? "Perubahan tombol masuk ke mouse setelah Simpan permanen" : hasShift ? "Fungsi ini berlaku selama tombol G-Shift ditahan" : "Belum ada tombol G-Shift. Pasang fungsi G-Shift ke satu tombol di lapis Utama.";
    if ($("layer-note").dataset.for !== text) $("layer-note").textContent = $("layer-note").dataset.for = text;
  }
  $("buttons").innerHTML = slots
    .map((i, n) => {
      const b = shown[i];
      // short names here: the drawing next to the list shows which ones sit on the side
      const what = unreadable(b) ? "Fungsi tombol ini tidak bisa dibaca; dibiarkan seperti di mouse sampai kamu memilih yang lain" : actionLabel(b);
      const short = own.length ? own[i] : ["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "DPI"][i] ?? names[i];
      const name = `<span class="bname" title="${esc(names[i])}"><i class="tag">${n + 1}</i>${esc(short)}</span>`;
      return `<li data-slot="${i}">${name}<button class="bsel" data-btn="${i}" title="${esc(what)}"><span>${esc(actionLabel(b))}</span><i>▾</i></button></li>`;
    })
    .join("");

  // keys the mouse presses itself, while Windows does not run its keyboard
  const types = (b: Button) => b[0] === 0x10 || (b[0] === 0x70 && !!app.prefs?.macros?.[b[1]]?.events.some((e) => e.kind === "key"));
  $("bt-blocked").hidden = !app.dev?.keys_blocked || !!caps()?.buttons_on_pc || !slots.some((i) => types(shown[i]));

  const locked = v.buttons.map((b, i) => [i, b] as const).filter(([i]) => !slots.includes(i) && names[i] && !(i > 5 && caps()?.button_actions?.length)); // there the wheel slots are only filler
  drawMouse(names, slots, own.length > 0);
  $("pc-note").hidden = !caps()?.buttons_on_pc; // kept by the app, not in the mouse
  const lockedEl = $("locked");
  lockedEl.hidden = !locked.length;
  lockedEl.textContent = `Terkunci: ${locked.map(([i]) => names[i]).join(" · ")}`;
  lockedEl.title = locked.map(([i, b]) => `${names[i]}: ${actionLabel(b)}`).join("\n");
}
