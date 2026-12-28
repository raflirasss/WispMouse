// The window's own title bar.
import { invoke, win } from "../core/api";
import { $ } from "../core/dom";
import { say } from "../core/status";
import { wispCover } from "./wisp";

// ---- own title bar: the header drags the window (double click = maximize), buttons top right
const MAX_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="0.5" width="9" height="9" /></svg>';

const RESTORE_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="2.5" width="7" height="7" /><path d="M2.5 2.5V0.5h7v7h-2" /></svg>';

const syncMax = async () => {
  const m = await win.isMaximized();
  $("wc-max").innerHTML = m ? RESTORE_ICON : MAX_ICON;
  $("wc-max").title = m ? "Pulihkan" : "Maksimalkan";
  document.body.classList.toggle("maximized", m);
};

export function initTitlebar() {
  document.querySelector("header.top")!.addEventListener("mousedown", (e) => {
    const ev = e as MouseEvent;
    if (ev.button !== 0 || (ev.target as HTMLElement).closest("button, input, select, a, [role=button]")) return;
    if (ev.detail === 2) win.toggleMaximize();
    else win.drag();
  });
  $("wisp-bg").innerHTML = wispCover();
  $("donate").addEventListener("click", () => invoke("open_donate").catch((e) => say(String(e), "err")));
  $("wc-min").addEventListener("click", () => win.minimize());
  $("wc-max").addEventListener("click", () => win.toggleMaximize());
  $("wc-close").addEventListener("click", () => win.close());
}

export function watchMaximized() {
  win.onResized(syncMax);
  syncMax();
}
