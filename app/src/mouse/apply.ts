// Sending the edits to the mouse.
import { invoke } from "../core/api";
import { invokeAsking } from "../core/consent";
import { applyButtonsDirty, applyDirty, buttonsDirty, edit, follow, stagesDirty, storedDirty, withStagesOf } from "../core/draft";
import { buttonsOnSave, caps, dpiValid, MARKS, rateOnSave, snapDpi, stagesOnSave } from "../core/limits";
import { rebaseButtons } from "../core/rebase";
import { render } from "../core/render";
import { app, type Setup } from "../core/state";
import { run, say } from "../core/status";
import type { DevState } from "../core/types";
import { memoryMouse } from "./modes";
import { loadUndo } from "../pages/history";
import { ui } from "../widgets/sound";

/** JSON of the last draft whose apply failed */
export let failedDraft = "";

export async function apply() {
  if (!app.draft || app.busy) return;
  const d = structuredClone(app.draft);
  // stages kept in the mouse's memory wait for "Simpan permanen": they stay in the draft
  if (stagesOnSave() && app.dev?.settings) d.settings = withStagesOf(d.settings, app.dev.settings);
  if (buttonsOnSave()) (d.buttons = app.dev!.buttons!), (d.stored = app.dev!.stored!);
  const profile = app.draftProfile;
  const before: Setup | null = app.dev && { settings: app.dev.settings, buttons: app.dev.buttons, stored: app.dev.stored };
  const sendButtons = applyButtonsDirty();
  app.sending = true;
  const ok = await run("Menyimpan ke mouse…", async () => {
    // base: what the edit started from, so only the edited fields are written
    if (applyDirty()) app.dev = await invoke<DevState>("apply_settings", { settings: d.settings, base: before?.settings, profile });
    if (sendButtons && buttonsDirty()) {
      const buttons = before?.buttons && app.dev?.buttons ? rebaseButtons(d.buttons, before.buttons, app.dev.buttons) : d.buttons;
      app.dev = await invokeAsking<DevState>("apply_buttons", { buttons, base: before?.buttons, profile });
    }
    return true;
  });
  app.sending = false;
  // changes made while it was sending stay in the draft (auto apply sends them next)
  const dropped = follow(ok ? { ...d, stored: before?.stored } : before);
  failedDraft = ok ? "" : JSON.stringify(app.draft);
  if (!ok) render(); // run()'s last render queued an auto retry before failedDraft was set; this cancels it
  if (ok) {
    say(dropped || (storedDirty() || (rateOnSave() && stagesDirty()) ? "Diterapkan. Perubahan untuk memori mouse belum disimpan: tekan Simpan permanen." : stagesDirty() ? "Diterapkan. Stage DPI belum disimpan: tekan Simpan permanen." : ui.autoApply ? "Diterapkan otomatis." : caps()?.settings_volatile && !memoryMouse() ? "Diterapkan. Mungkin kembali ke awal setelah mouse dimatikan." : "Diterapkan ke mouse."), "ok");
    render();
    loadUndo();
  }
}

/** One DPI stage more or less. A stage taken away keeps its DPI in case it comes back; a new one starts like its neighbour. */
export function addStage(by: number) {
  edit(({ settings: s }) => {
    const n = s.dpi_count + by;
    if (n < 1 || n > (caps()?.max_stages ?? 6)) return;
    if (by > 0 && !(s.dpi[n - 1] > 0 && dpiValid(s.dpi[n - 1]))) s.dpi[n - 1] = s.dpi[n - 2] > 0 ? s.dpi[n - 2] : snapDpi(800);
    // the default / shift stage follow a list that gets shorter, and go back when it grows again
    if (stagesOnSave())
      for (const k of MARKS) {
        const v = s.extras?.[k];
        const own = app.dev?.settings?.extras?.[k];
        if (v === undefined) continue;
        if (v > n) s.extras![k] = n;
        else if (by > 0 && v === s.dpi_count && own !== undefined && own > v) s.extras![k] = Math.min(own, n);
      }
    s.dpi_count = n;
    if (s.active_stage > n) s.active_stage = n;
  });
}
