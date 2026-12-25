// Edits not yet sent to the mouse, and how they follow a mouse that changes by itself.
import { DEFAULT_BUTTONS, sameButton } from "../buttons/actions";
import { buttonsOnSave, MARKS, rateOnSave, stagesOnSave } from "./limits";
import { rebaseButtons, rebaseSettings } from "./rebase";
import { render } from "./render";
import { app, type Edit, type Setup } from "./state";
import { say } from "./status";
import type { Button, DevState, Settings, StoredProfile } from "./types";

export const view = () => app.draft ?? (app.dev?.settings && app.dev.buttons ? { settings: app.dev.settings, buttons: app.dev.buttons } : null);
export const live = () => !!app.dev && app.dev.connected && app.dev.responding && !app.dev.official_app;

export function edit(fn: (d: Edit) => void) {
  const v = view();
  if (!v) return;
  if (!app.draft) (app.draft = structuredClone(v)), (app.draftProfile = app.dev?.profile ?? null);
  fn(app.draft);
  render();
}

/** The profile as edited, else as on the mouse. */
export const storedView = () => (buttonsOnSave() ? (app.draft?.stored ?? app.dev!.stored!) : null);

export const editStored = (fn: (s: StoredProfile) => void) => edit((d) => fn((d.stored ??= structuredClone(app.dev!.stored!))));
export const layerOn = () => (buttonsOnSave() ? app.layer : 0);
export const setButton = (slot: number, code: Button, at = layerOn()) => (at ? editStored((s) => (s.gshift[slot] = code)) : edit((d) => (d.buttons[slot] = code)));

/** The part of the settings that only "Simpan permanen" writes. */
export const stageList = (s: Settings, n = s.dpi.length) => JSON.stringify([s.dpi_count, s.dpi.slice(0, n), MARKS.map((k) => s.extras?.[k]), rateOnSave() && s.rate_idx]);

/** `s` with the stage list of `own`: what Apply may send. A stage picked while the list is edited goes along with the save. */
export function withStagesOf(s: Settings, own: Settings): Settings {
  const extras = { ...s.extras };
  for (const k of MARKS) {
    if (own.extras?.[k] === undefined) delete extras[k];
    else extras[k] = own.extras[k];
  }
  return { ...s, ...(rateOnSave() ? { rate_idx: own.rate_idx } : {}), dpi: [...own.dpi], dpi_count: own.dpi_count, active_stage: s.dpi_count === own.dpi_count ? s.active_stage : own.active_stage, ...(s.extras ? { extras } : {}) };
}

export const stagesDirty = () => stagesOnSave() && !!app.draft && !!app.dev?.settings && stageList(app.draft.settings, app.draft.settings.dpi_count) !== stageList(app.dev.settings, app.dev.settings.dpi_count);

/** Something Apply can send (settingsDirty also counts stages that wait for "Simpan permanen"). */
export const applyDirty = () => (stagesOnSave() && app.draft && app.dev?.settings ? JSON.stringify(withStagesOf(app.draft.settings, app.dev.settings)) !== JSON.stringify(withStagesOf(app.dev.settings, app.dev.settings)) : settingsDirty());

/** The open edit, moved from what the mouse had to what it has now; null when nothing is left of it.
 * Returns what to tell the user when edits were dropped: the mouse has another stage list now (mixing the two would save
 * one nobody chose), or no profile to save into any more. */
export function follow(from: Setup | null): string {
  if (!app.draft || !app.dev) return "";
  const now = app.dev.settings;
  const drop = !!from?.settings && !!now && (stagesOnSave() || from.settings.extras?.default_stage !== undefined)
    && stageList(from.settings) !== stageList(now) && stageList(app.draft.settings) !== stageList(from.settings);
  const gone = !!from?.stored && !app.dev.stored;
  const lost = gone && (!!app.draft.stored || (!!from.buttons && app.draft.buttons.some((b, i) => !sameButton(b, from.buttons![i]))));
  rebaseDraft(from);
  if (drop && app.draft) app.draft.settings = { ...withStagesOf(app.draft.settings, now), active_stage: now.active_stage };
  if (gone && app.draft && app.dev.buttons) app.draft.buttons = structuredClone(app.dev.buttons);
  if (from && !!from.stored !== !!app.dev.stored) app.draftProfile = app.dev.profile ?? null; // "Dari PC" on or off, not another profile
  if (!anyDirty()) app.draft = null;
  return lost ? PROFILE_DROPPED : drop ? STAGES_DROPPED : "";
}

/** What the user changed since `from` stays, everything else becomes what the mouse has now. */
export function rebaseDraft(from: Setup | null) {
  if (!app.draft || !app.dev) return;
  if (from?.settings && app.dev.settings) app.draft.settings = rebaseSettings(app.draft.settings, from.settings, app.dev.settings);
  if (from?.buttons && app.dev.buttons) app.draft.buttons = rebaseButtons(app.draft.buttons, from.buttons, app.dev.buttons);
  const [d, was, now] = [app.draft.stored, from?.stored, app.dev.stored];
  if (!now) delete app.draft.stored;
  else if (d && was)
    app.draft.stored = {
      rev: now.rev,
      name: d.name === was.name ? now.name : d.name,
      enabled: now.enabled, // only shown
      gshift: rebaseButtons(d.gshift, was.gshift, now.gshift),
    };
  if (!anyDirty()) app.draft = null;
}

const PROFILE_DROPPED = "Profil di mouse tidak dipakai lagi, jadi editan yang belum disimpan ke mouse dibatalkan.";
const STAGES_DROPPED = "Stage DPI di mouse sudah berubah, jadi editan stage tadi dibatalkan.";

/** New state from the mouse while an edit may be open. */
export function take(st: DevState) {
  const from = app.dev;
  app.dev = st;
  const dropped = app.sending ? "" : follow(from);
  if (dropped) say(dropped, "info");
}

export function settingsDirty(): boolean {
  if (!app.draft || !app.dev?.settings) return false;
  // slots past dpi_count are filler: only the stages in use count
  const used = (s: Settings) => JSON.stringify({ ...s, dpi: s.dpi.slice(0, s.dpi_count) });
  return used(app.draft.settings) !== used(app.dev.settings);
}

export function buttonsDirty(): boolean {
  if (!app.draft || !app.dev?.buttons) return false;
  return app.draft.buttons.some((b, i) => !sameButton(b, app.dev!.buttons![i]));
}

/** Changed parts of the mouse's stored profile (all wait for "Simpan permanen"). */
export function storedEdits() {
  const [d, now] = [app.draft?.stored, app.dev?.stored];
  const on = buttonsOnSave();
  return {
    buttons: on && buttonsDirty(),
    gshift: on && !!d && !!now && d.gshift.some((b, i) => !sameButton(b, now.gshift[i])),
    name: on && !!d && !!now && d.name.trim() !== now.name,
  };
}

export const storedDirty = () => Object.values(storedEdits()).some(Boolean);

/** Buttons Apply can send. */
export const applyButtonsDirty = () => !buttonsOnSave() && buttonsDirty();

export const anyDirty = () => settingsDirty() || buttonsDirty() || storedDirty();

/** Something is waiting for "Simpan permanen". */
export const saveDirty = () => stagesDirty() || storedDirty();

export const macroOn = (s = Number.NaN) => buttonsOnSave() && [...app.dev!.buttons!, ...app.dev!.stored!.gshift].some((b) => b[0] === 0x70 && (Number.isNaN(s) || b[1] === s));

/** Why the edited profile can't be saved yet. */
export function storedIssue(): string {
  const p = app.draft?.stored;
  if (p && [...p.name].some((c) => c.codePointAt(0)! > 0xffff)) return "Nama profil tidak boleh berisi emoji";
  if (buttonsOnSave() && buttonsDirty() && !app.draft!.buttons.some((b) => sameButton(b, DEFAULT_BUTTONS[0]))) return "Minimal satu tombol harus tetap Klik kiri";
  return "";
}

/** Settings can be written to the connected mouse right now (not detected-only, settings read). */
export const writable = () => live() && !app.busy && !!app.dev?.caps?.settings && !!app.dev?.settings;
