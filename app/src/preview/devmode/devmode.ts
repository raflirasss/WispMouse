// Dev panel of the browser preview: pick any mouse, then plug, charge, drain or break it and watch the app.
// Only mock.ts imports this file, and the mock is only loaded in dev outside Tauri (core/api.ts): it never gets into a build.
import "./devmode.css";
import "./frame"; // first: with the panel open, the app only runs inside the frame
import { acBadge, initBadge } from "./badge";
import { initCatalog } from "./catalog";
import { initMice, restore, settle, use } from "./mice";
import { drawPanel, initPanel, mount } from "./panel";
import { sample } from "./popup";
import type { Ctl } from "./types";

export { badgeSpot } from "./badge";
export { isUnknown } from "./types";

export function initDev(ctl: Ctl) {
  initMice(ctl);
  initBadge();
  initCatalog();
  initPanel();
  restore();
  // the mock loads behind a top-level await, so the page may already be parsed
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", mount);
  else mount();
  return {
    sample, draw: drawPanel, use, badge: acBadge,
    /** find_mice: the app looks at the others again */
    look: () => settle(),
  };
}
