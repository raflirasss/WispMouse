// "Simpan permanen": into the mouse's own memory.
import { actionLabel, buttonName, sameButton } from "../buttons/actions";
import { invoke } from "../core/api";
import { $ } from "../core/dom";
import { follow, macroOn, rebaseDraft, saveDirty, stageList, stagesDirty, storedEdits, take } from "../core/draft";
import { buttonsOnSave, caps, rateOnSave, rates, stagesOnSave } from "../core/limits";
import { render } from "../core/render";
import { app, type Setup } from "../core/state";
import { run, say } from "../core/status";
import type { Button, DevState } from "../core/types";
import { tr } from "../i18n";
import { ask } from "../widgets/dialog";

/** Only from its button: the mouse keeps what it has now after it is switched off (not part of the history). */
export async function savePermanent() {
  if (stagesOnSave()) return saveStages();
  const lines = ["Setting dan tombol yang sekarang ada di mouse disimpan permanen, jadi tetap ada setelah mouse dimatikan. Fitur ini masih beta."];
  const profile = app.dev?.profile;
  if ((caps()?.profiles ?? 0) > 1 && profile) lines.push(`Disimpan ke profil ${profile}, yang sekarang dipakai.`);
  else if (caps()?.save_unknown_to_first) lines.push("Profil yang sekarang dipakai tidak dikenali, jadi disimpan ke profil 1. Isi lama profil 1 diganti.");
  if (!(await ask(lines.join("\n"), { title: "Simpan permanen di mouse?", ok: "Simpan" }))) return;
  const st = await run("Menyimpan permanen di mouse…", () => invoke<DevState>("save_to_mouse"));
  if (st) take(st), say("Tersimpan permanen di mouse.", "ok"), render();
}

/** caps.stages_on_save / buttons_on_save: writes exactly what the user said yes to; Rust refuses it when the mouse has another content by then. */
async function saveStages() {
  if (!app.dev?.settings || app.busy || !(saveDirty() || macroOn())) return;
  const c = caps();
  const now: Setup = structuredClone({ settings: app.dev.settings, buttons: app.dev.buttons, stored: app.dev.stored });
  const sent = structuredClone({ settings: app.draft?.settings ?? app.dev.settings, buttons: app.draft?.buttons ?? app.dev.buttons!, stored: app.draft?.stored ?? app.dev.stored });
  const stages = stagesDirty();
  const own = buttonsOnSave();
  const ch = storedEdits();
  const changed = (a: Button[], b: Button[]) => a.flatMap((x, i) => (sameButton(x, b[i]) ? [] : [`${tr(buttonName(c, i))} → ${tr(actionLabel(x))}`])).join(", ");
  const { settings: s, stored: p } = sent;
  const lines: string[] = [];
  const rate = rateOnSave() && s.rate_idx !== now.settings!.rate_idx;
  if (rate) lines.push(`Polling rate: ${rates()[s.rate_idx - 1] ?? "?"} Hz`);
  if (stages && (!rate || stageList({ ...s, rate_idx: now.settings!.rate_idx }, s.dpi_count) !== stageList(now.settings!, now.settings!.dpi_count))) lines.push(`Ditulis ke memori mouse: ${s.dpi.slice(0, s.dpi_count).join(", ")} DPI.`, `Stage bawaan ${s.extras?.default_stage ?? "?"}, stage shift ${s.extras?.shift_stage ?? "?"}.`);
  if (ch.buttons) lines.push(`${tr("Tombol")}: ${changed(sent.buttons, now.buttons!)}`);
  if (ch.gshift) lines.push(`G-Shift: ${changed(p!.gshift, now.stored!.gshift)}`);
  if (ch.name) lines.push(`${tr("Nama profil")}: ${p!.name.trim() || tr("kosong")}`);
  const macros = own && [...sent.buttons, ...p!.gshift].some((b) => b[0] === 0x70);
  if (macros) lines.push("Macro di tombol ikut ditulis kalau isinya berubah.");
  lines.push(own ? "Isi lama di mouse diganti, dan tetap begitu setelah mouse dimatikan. Isi lamanya dicadangkan dulu di PC. Fitur ini masih beta." : "Stage lama di mouse diganti, dan tetap begitu setelah mouse dimatikan. Isi lamanya dicadangkan dulu di PC. Fitur ini masih beta.");
  if (!(await ask(lines.join("\n"), { title: own ? "Simpan ke memori mouse?" : "Simpan stage DPI di mouse?", ok: "Simpan" }))) return;
  if (app.busy) return;
  app.sending = true;
  const before: Setup | null = app.dev && { settings: app.dev.settings, buttons: app.dev.buttons, stored: app.dev.stored };
  const st = await run("Menyimpan permanen di mouse…", () =>
    invoke<DevState>("save_to_mouse", {
      ...(stages ? { settings: s, base: now.settings } : {}),
      // with a macro on a button the buttons always go along: that is what makes Rust write a macro whose content changed
      ...(own ? { draft: { rev: now.stored!.rev, ...(ch.buttons || macros ? { buttons: sent.buttons } : {}), ...(ch.gshift ? { gshift: p!.gshift } : {}), ...(ch.name ? { name: p!.name.trim() } : {}) } } : {}),
    }),
  );
  app.sending = false;
  if (st) {
    app.dev = st;
    app.macrosNew = false;
    rebaseDraft(sent); // saved: what is left of the draft is only what was changed meanwhile
    say(own ? "Tersimpan di memori mouse." : "Stage DPI tersimpan di memori mouse.", "ok");
  } else {
    follow(before); // a list that changed meanwhile is shown as it is now
    // the reason can hold the path of the backup: too long for the title strip
    const m = $("msg");
    if (m.dataset.tip) ask(m.dataset.tip, { title: "Gagal menyimpan ke mouse", ok: "Tutup", notice: true, danger: true });
  }
  render();
}
