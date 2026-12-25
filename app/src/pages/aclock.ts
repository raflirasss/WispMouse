// While the software autoclicker runs, the whole window is blurred and locked, on every tab and over every dialog:
// no click and no key reaches a setting. Always on, there is no switch for it. Only the window buttons and dragging
// the title strip still work. Rust skips its own clicks over this window too (autoclick.rs), so the ones sent before
// this cover is up do nothing either.
import { win } from "../core/api";

let box: HTMLElement | null = null;

/** `key`: name of the hotkey (null = not known yet), `hold`: clicks only while it is held. */
export function setLock(on: boolean, key: string | null, hold: boolean) {
  document.body.classList.toggle("ac-locked", on);
  if (!on) {
    if (!box) return;
    const old = box;
    box = null;
    old.classList.add("out");
    setTimeout(() => old.remove(), 180);
    return;
  }
  if (!box) {
    box = document.createElement("div");
    box.className = "aclock";
    box.setAttribute("role", "alert");
    box.innerHTML = `<div class="modal aclock-card">
      <svg viewBox="0 0 64 64" aria-hidden="true"><circle class="ring" cx="25" cy="22" r="15" /><circle class="ring" cx="25" cy="22" r="15" />
        <rect class="body" x="17" y="12" width="30" height="42" rx="15" /><path class="btn" d="M31 12v16H17v-1a15 15 0 0 1 14-15Z" /><path class="line" d="M17 28h30M32 12v16" /></svg>
      <h3>Autoclicker menyala</h3>
      <div class="aclock-key"><span></span><kbd></kbd><span>untuk mematikannya</span></div>
      <p>Wispmouse dikunci dulu supaya tidak ada setting yang ikut terpencet.</p>
      <small>Hotkey tidak mempan? <kbd>Ctrl</kbd> <kbd>Alt</kbd> <kbd>Esc</kbd></small>
    </div>`;
    box.addEventListener("contextmenu", (e) => e.preventDefault());
    box.addEventListener("mousedown", (e) => e.button === 0 && e.clientY < 32 && win.drag());
    document.body.append(box);
  }
  const row = box.querySelector<HTMLElement>(".aclock-key")!;
  row.hidden = key == null;
  row.querySelector("span")!.textContent = hold ? "Lepas" : "Tekan";
  row.querySelector("kbd")!.textContent = key ?? "";
}

// first in line for every key: this file is loaded before the ones that listen for keys. Alt+F4 still closes the window
for (const type of ["keydown", "keypress", "keyup"] as const)
  window.addEventListener(type, (e) => {
    if (!box || (e.altKey && e.key === "F4")) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
