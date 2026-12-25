// What the mouse reports by itself.
import { listen } from "../core/api";
import { buttonsDirty, settingsDirty, storedDirty, take } from "../core/draft";
import { render } from "../core/render";
import { app } from "../core/state";
import { say } from "../core/status";
import type { DevState } from "../core/types";
import { carryDraft, isOther } from "./switch";
import { renderOnboardState } from "../pages/autoclick";
import { loadUndo } from "../pages/history";
import { lightDirty } from "../pages/light";
import { setMacroDev } from "../pages/macro";
import { screenDirty } from "../pages/screen";
import { loadPrefs } from "../pages/settings";
import { loadBattery } from "../pages/usage";

// a short animation when the dongle / cable is pulled out or plugged in (Windows already plays its own sound)
let linkT = 0;

function linkAnim(on: boolean) {
  const b = document.body;
  b.classList.remove("link-in", "link-out");
  void b.offsetWidth; // restart the animation if it is already running
  b.classList.add(on ? "link-in" : "link-out");
  clearTimeout(linkT);
  linkT = window.setTimeout(() => b.classList.remove("link-in", "link-out"), 1400);
}

export const linked = (d: DevState | null) => !!d && d.connected && !d.official_app;

/** New state from Rust: plugged in or out, another profile, a write from the tray. */
export function listenToMouse() {
  listen<DevState>("state", (e) => {
    const wasLinked = app.dev ? linked(app.dev) : null;
    if (wasLinked !== null && wasLinked !== linked(e.payload)) linkAnim(linked(e.payload));
    const before = JSON.stringify(app.dev?.battery);
    const cfgBefore = JSON.stringify([app.dev?.settings, app.dev?.buttons, app.dev?.light, app.dev?.stored]);
    const moved = app.dev?.caps?.id === e.payload.caps?.id && app.dev?.profile !== e.payload.profile;
    const newMouse = isOther(app.dev, e.payload);
    const kept = moved && !newMouse && e.payload.settings ? carryDraft(e.payload) : null;
    const hadEdits = (settingsDirty() && !kept) || buttonsDirty() || storedDirty();
    // an unapplied edit belongs to the mouse it was made on: drop it when another mouse (or none) takes over
    if (app.draft && (newMouse || (app.dev?.profile !== e.payload.profile && !!app.dev?.stored === !!e.payload.stored && !app.sending) || !e.payload.settings)) app.draft = null;
    if (kept) (app.draft = kept), (app.draftProfile = e.payload.profile ?? null);
    // the profile button on the mouse itself was pressed while something was being edited
    if (!app.busy && !newMouse && app.dev?.profile && e.payload.profile && app.dev.profile !== e.payload.profile && (hadEdits || lightDirty() || screenDirty()))
      say(`Mouse pindah ke profil ${e.payload.profile}. Perubahan yang belum disimpan dibatalkan.`, "info");
    take(e.payload);
    if (newMouse) loadPrefs(); // macros are kept per mouse
    if (JSON.stringify(e.payload.battery) !== before) loadBattery();
    // any write (here, from the tray, a preset, the battery saver) adds a history entry
    if (JSON.stringify([e.payload.settings, e.payload.buttons, e.payload.light, e.payload.stored]) !== cfgBefore) {
      loadUndo();
      if (app.prefs) renderOnboardState(app.prefs, app.dev);
      setMacroDev(app.dev);
    }
    render();
  });
}
