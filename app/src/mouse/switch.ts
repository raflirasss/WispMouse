// Another onboard profile, another mouse, or the same one read again.
import { invoke } from "../core/api";
import { invokeAsking } from "../core/consent";
import { buttonsDirty, live, settingsDirty, storedDirty, take } from "../core/draft";
import { buttonsOnSave, caps } from "../core/limits";
import { rebaseSettings } from "../core/rebase";
import { render } from "../core/render";
import { app } from "../core/state";
import { run, say } from "../core/status";
import type { ConnectedMouse, DevState } from "../core/types";
import { renderOnboardState } from "../pages/autoclick";
import { loadUndo } from "../pages/history";
import { holdLight, lightDirty } from "../pages/light";
import { holdMacro, macroDirty, setMacroDev } from "../pages/macro";
import { screenDirty } from "../pages/screen";
import { loadPrefs } from "../pages/settings";
import { loadBattery } from "../pages/usage";
import { ask } from "../widgets/dialog";

/** The edits that still hold on another onboard profile: the settings, on a mouse whose profiles hold only the buttons. */
export function carryDraft(st: DevState) {
  const s = caps()?.profiles_buttons_only && settingsDirty() && st.settings ? rebaseSettings(app.draft!.settings, app.dev!.settings!, st.settings) : null;
  return s && st.buttons ? { settings: s, buttons: structuredClone(st.buttons) } : null;
}

/** Use another onboard profile. Edits not saved yet belong to the current one, so ask before dropping them. */
export async function switchProfile(n: number) {
  if (app.busy || app.switching || !live() || n === app.dev?.profile) return;
  const sharedMacros = !!caps()?.profiles_buttons_only || buttonsOnSave(); // kept by the app, not per profile
  const lost = [(settingsDirty() && !caps()?.profiles_buttons_only) || buttonsDirty() || storedDirty() ? "Mouse" : "", lightDirty() ? "Lampu" : "", screenDirty() ? "Layar" : "", macroDirty() && !sharedMacros ? "Macro" : ""].filter(Boolean);
  if (lost.length) {
    app.switching = true;
    holdLight(true);
    holdMacro(true);
    render(); // cancels an auto apply that was about to go out
    const yes = await ask(`Perubahan di tab ${lost.join(" & ")} belum disimpan ke profil ini. Kalau pindah sekarang, perubahannya hilang.`, { title: `Pindah ke profil ${n}?`, ok: "Pindah", danger: true });
    app.switching = false;
    holdLight(false);
    holdMacro(false);
    if (!yes) return render();
  }
  const st = await run("Memindah profil…", () => invokeAsking<DevState>("set_profile", { profile: n }));
  if (!st) return;
  app.draft = carryDraft(st);
  app.draftProfile = st.profile ?? null;
  app.dev = st;
  holdMacro(false, !sharedMacros); // macros are shared where a profile holds only the buttons
  say(`Profil ${n} dipakai.`, "ok");
  render();
  if (app.prefs) renderOnboardState(app.prefs, app.dev);
  setMacroDev(app.dev);
  loadUndo();
}

/** Two mice can have the same driver, so its id alone does not tell. */
export const isOther = (a: DevState | null, b: DevState) => a?.caps?.id !== b.caps?.id || (a?.switches ?? 0) !== (b.switches ?? 0);

/** Another of the connected mice was picked in the title strip. */
export async function useMouse(m: ConnectedMouse) {
  if (app.busy || m.active) return;
  const lost = [settingsDirty() || buttonsDirty() || storedDirty() ? "Mouse" : "", lightDirty() ? "Lampu" : "", screenDirty() ? "Layar" : "", macroDirty() && app.dev?.caps?.id !== m.driver ? "Macro" : ""].filter(Boolean);
  if (lost.length) {
    app.switching = true; // no auto apply meanwhile
    holdLight(true);
    holdMacro(true);
    render();
    const yes = await ask(`Perubahan di tab ${lost.join(" & ")} belum disimpan ke mouse yang sekarang. Kalau ganti mouse, perubahannya hilang.`, { title: "Ganti mouse?", ok: "Ganti", danger: true });
    app.switching = false;
    holdLight(false);
    holdMacro(false, yes && lost.includes("Macro"));
    if (!yes) return render();
    app.draft = null;
  }
  const st = await run("Mengganti mouse…", () => invoke<DevState>("use_mouse", { id: m.id }));
  if (!st) return;
  if (isOther(app.dev, st)) app.draft = null;
  take(st);
  loadPrefs();
  loadBattery();
  loadUndo();
  setMacroDev(app.dev);
  say(st.responding ? `Sekarang mengatur ${st.firmware?.model || m.name}.` : "", "ok");
  render();
}

export async function refresh() {
  const st = await run("Membaca mouse…", () => invoke<DevState>("refresh"));
  if (st) {
    take(st);
    say("");
  }
}
