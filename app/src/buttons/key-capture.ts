// "Tombol keyboard…": press a key or a shortcut, it becomes [0x10, mods, usage, 0] (official Hub format).
import { comboName, HID, isModifier, modsOf, usageOf } from "./keys";
import { $ } from "../core/dom";
import { caps } from "../core/limits";
import { play } from "../widgets/sound";

// ---- "Tombol keyboard…": press a key or a shortcut, it becomes [0x10, mods, usage, 0] (official Hub format)
const kbBox = document.createElement("div");

kbBox.className = "kbcap";
kbBox.hidden = true;
let kbDone: ((mods: number, usage: number) => void) | null = null;
let kbSolo = ""; // a modifier pressed alone (released without another key) becomes the key itself

 // a modifier pressed alone (released without another key) becomes the key itself

/** Keys in one shortcut, modifiers included; a driver that does not say refuses what it can't take. */
const comboMax = () => caps()?.combo_max_keys || 9;

export function captureKey(anchor: HTMLElement, done: (mods: number, usage: number) => void) {
  kbDone = done;
  kbSolo = "";
  const one = comboMax() === 1;
  kbBox.innerHTML = `<b>${one ? "Tekan satu tombol" : "Tekan tombol atau shortcut"}</b><span class="kb-keys" id="kb-keys">…</span>
    <small>${one ? "Mouse ini hanya bisa satu tombol, misalnya F5 atau Ctrl. Esc untuk batal." : "Contoh: F5, Ctrl+C, Alt+Tab. Esc untuk batal."}</small><button id="kb-cancel">Batal</button>`;
  kbBox.hidden = false;
  const r = anchor.getBoundingClientRect();
  const [bw, bh] = [kbBox.offsetWidth, kbBox.offsetHeight];
  kbBox.style.top = `${Math.min(r.bottom + 4, innerHeight - bh - 8)}px`;
  kbBox.style.left = `${Math.max(8, Math.min(r.right - bw, innerWidth - bw - 8))}px`;
  $("kb-cancel").onclick = () => endCapture();
}

function endCapture() {
  kbBox.hidden = true;
  kbDone = null;
}

export function initKeyCapture() {
  document.body.append(kbBox);
  window.addEventListener(
    "keydown",
    (e) => {
      if (!kbDone) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat) return;
      if (e.code === "Escape" && !modsOf(e)) return endCapture();
      if (isModifier(e.code)) {
        kbSolo = e.code;
        $("kb-keys").textContent = comboName(modsOf(e), 0) + (comboMax() > 1 ? "+…" : "");
        return;
      }
      kbSolo = "";
      const usage = usageOf(e);
      if (!usage) {
        $("kb-keys").textContent = "Tombol ini tidak didukung";
        return play("err");
      }
      const max = comboMax();
      if ([1, 2, 4, 8].filter((m) => modsOf(e) & m).length + 1 > max) {
        // stay open: the next try counts
        $("kb-keys").textContent = max === 1 ? "Bukan kombinasi, satu tombol saja" : `Maksimal ${max} tombol`;
        return play("err");
      }
      const done = kbDone;
      endCapture();
      done(modsOf(e), usage);
    },
    true,
  );
  window.addEventListener(
    "keyup",
    (e) => {
      if (!kbDone) return;
      e.preventDefault();
      if (kbSolo && e.code === kbSolo) {
        // e.g. just "Shift": the modifier key itself, with no extra modifier bits
        const done = kbDone;
        endCapture();
        done(0, HID[kbSolo]);
      }
    },
    true,
  );
  kbBox.addEventListener("click", (e) => e.stopPropagation());
  document.addEventListener("click", () => kbDone && endCapture());
}
