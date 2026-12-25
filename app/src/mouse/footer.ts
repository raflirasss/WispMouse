// The row at the bottom: apply, undo, save permanently.
import { $ } from "../core/dom";
import { applyButtonsDirty, applyDirty, live, macroOn, saveDirty, storedIssue, view, withStagesOf } from "../core/draft";
import { buttonsOnSave, caps, dpiBad, rateOnSave, stagesOnSave } from "../core/limits";
import { app } from "../core/state";
import { snapIssue, snapText, timeText } from "../core/stored";
import { ui } from "../widgets/sound";
import { apply, failedDraft } from "./apply";

export function renderFooter() {
  const onSave = stagesOnSave();
  const dirty = applyDirty() || applyButtonsDirty();
  const badDpi = !!app.draft && app.draft.settings.dpi.slice(0, app.draft.settings.dpi_count).some((d, i) => dpiBad(d, i) || (onSave && d === 0));
  const anyBad = badDpi && !onSave; // Apply does not send those stages
  $<HTMLButtonElement>("apply").disabled = !dirty || anyBad || app.busy || !live();
  $<HTMLButtonElement>("revert").disabled = !app.draft || app.busy;
  renderUndoButton();
  renderSaveButton(dirty, badDpi);
  $<HTMLButtonElement>("export").disabled = app.busy || !app.dev?.settings;
  $<HTMLButtonElement>("import").disabled = app.busy || !live() || !app.dev?.caps?.settings || !!app.dev.caps.read_only || !view();
  // nothing to apply on a mouse that is only detected
  $<HTMLInputElement>("auto-apply").disabled = !!app.dev?.caps && (!app.dev.caps.settings || !!app.dev.caps.read_only);
  document.body.classList.toggle("dirty", dirty);
  document.body.classList.toggle("busy", app.busy);
  document.body.classList.toggle("auto-apply", ui.autoApply);
  $<HTMLInputElement>("auto-apply").checked = ui.autoApply;
  document.querySelectorAll<HTMLInputElement>(".auto-toggle").forEach((x) => (x.checked = ui.autoApply));
  // auto apply: send a short moment after the last change (so typing a DPI or dragging the slider sends once)
  clearTimeout(autoTimer);
  // a draft the mouse rejected is not re-sent on its own (that would loop); the next edit or a manual Apply tries again
  if (ui.autoApply && !app.switching && dirty && !anyBad && !app.busy && live() && app.dpiDrag == null && JSON.stringify(app.draft) !== failedDraft)
    autoTimer = window.setTimeout(apply, 700);
}

function renderUndoButton() {
  const u = $<HTMLButtonElement>("undo");
  const lastIssue = app.undo.length ? snapIssue(app.undo[0]) : null;
  u.disabled = !app.undo.length || app.busy || !live() || !app.dev?.caps?.settings || !app.dev.settings || !!lastIssue;
  u.title = !app.undo.length
    ? "Belum ada perubahan untuk diurungkan"
    : lastIssue
      ? `Perubahan terakhir tidak bisa dikembalikan di mouse ini: ${lastIssue}`
      : `Kembalikan ke: ${snapText(app.undo[0])} (${timeText(app.undo[0].t)})`;
}

/** "Simpan permanen", only on a mouse whose driver offers it; it saves what is on the mouse now, so unapplied edits must go first. */
function renderSaveButton(dirty: boolean, badDpi: boolean) {
  const perm = $<HTMLButtonElement>("save-perm");
  perm.hidden = !caps()?.save_permanent;
  const onSave = stagesOnSave();
  if (onSave) {
    const staged = saveDirty();
    const again = !staged && macroOn(); // a macro changed in the app: the same buttons, another content
    const issue = badDpi ? "Ada angka DPI yang tidak didukung mouse ini" : storedIssue();
    const own = buttonsOnSave();
    // the active stage goes along with the save, anything else has to be applied first
    const others = dirty && !!app.draft && !!app.dev?.settings && (applyButtonsDirty() || JSON.stringify({ ...withStagesOf(app.draft.settings, app.dev.settings), active_stage: 0 }) !== JSON.stringify({ ...withStagesOf(app.dev.settings, app.dev.settings), active_stage: 0 }));
    perm.disabled = app.busy || !live() || !(staged || again) || others || !!issue;
    perm.title = others
      ? "Terapkan dulu perubahan lain, lalu simpan permanen"
      : issue || (again ? "Tulis ulang macro di tombol kalau isinya berubah" : !staged ? (rateOnSave() ? "Ubah polling, stage, tombol atau profil dulu, lalu simpan di sini" : own ? "Ubah stage, tombol atau profil dulu, lalu simpan di sini" : "Ubah stage DPI dulu, lalu simpan di sini") : own ? "Tulis perubahan ini ke memori mouse" : "Tulis stage DPI ini ke memori mouse");
  } else {
    perm.disabled = app.busy || !live() || dirty;
    perm.title = dirty ? "Terapkan dulu perubahannya, lalu simpan permanen" : "Simpan setting yang sekarang ada di mouse supaya tetap ada setelah mouse dimatikan";
  }
  perm.classList.toggle("ready", onSave && !perm.disabled && (saveDirty() || app.macrosNew));
}

let autoTimer = 0;
