// The key or mouse button that starts a macro this PC plays itself (Macro tab, "Lewat PC"; Rust pcmacro.rs).
import { caps } from "../core/limits";
import type { DevState } from "../core/types";
import { vkName } from "./autoclick";

/** Slots, events and longest wait of these macros (pcmacro.rs). */
export const PC = { slots: 10, events: 500, delay: 60_000 };

const MODIFIERS = [16, 17, 18, 91, 92];
/** virtual-key code -> action of the mouse's own button that Windows sees as it */
const MOUSE: Record<number, { bit: number; name: string }> = { 4: { bit: 4, name: "Klik tengah" }, 5: { bit: 8, name: "Back" }, 6: { bit: 16, name: "Forward" } };

/** Waits for the next key or mouse button. `done(null)`: nothing was picked (Esc, a left click, another window). */
export function pickTrigger(done: (vk: number | null) => void) {
  const end = (vk: number | null) => {
    window.removeEventListener("keydown", key, true);
    window.removeEventListener("pointerdown", press, true);
    window.removeEventListener("blur", away);
    done(vk);
  };
  const away = () => end(null);
  const key = (e: KeyboardEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") end(null);
    else if (!MODIFIERS.includes(e.keyCode)) end(e.keyCode);
  };
  const press = (e: PointerEvent) => {
    const vk = { 1: 4, 3: 5, 4: 6 }[e.button];
    if (vk) e.preventDefault();
    end(vk ?? null);
  };
  window.addEventListener("keydown", key, true);
  window.addEventListener("pointerdown", press, true);
  window.addEventListener("blur", away);
}

/** What to know about this trigger. `warn`: it will not work as it is. */
export function triggerNote(vk: number, d: DevState | null): { text: string; warn: boolean } {
  if (!vk) return { text: "Pilih tombol tengah, tombol samping, atau tombol keyboard untuk memulai macro ini.", warn: false };
  const m = MOUSE[vk];
  if (!m) return { text: "Tombol keyboard ini tetap menjalankan fungsi aslinya juga, jadi pilih yang jarang dipakai.", warn: false };
  // only when every button is known: a button given another job in the mouse never reaches Windows as itself
  const b = caps()?.buttons && d?.connected ? d.buttons : null;
  const plain = b?.every((c) => [0, 0x10, 0x20, 0x21, 0x30, 0x70, 0xf0].includes(c[0]));
  if (plain && !b!.some((c) => c[0] === 0x20 && c[1] === m.bit)) return { text: `Belum ada tombol mouse yang berfungsi sebagai ${m.name}. Pasang dulu di Fungsi tombol.`, warn: true };
  return { text: "Fungsi asli tombol ini diganti macro selama macro lewat PC menyala.", warn: false };
}

export const triggerName = (vk: number) => (vk ? vkName(vk) : "Pilih tombol…");
