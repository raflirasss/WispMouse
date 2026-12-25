// The Settings tab.
import { setMacroNames } from "../buttons/actions";
import { invoke } from "../core/api";
import { $, pad2 } from "../core/dom";
import { render } from "../core/render";
import { app } from "../core/state";
import { run, say } from "../core/status";
import type { DevState, Prefs } from "../core/types";
import { tr } from "../i18n";
import { renderBody } from "../mouse/body";
import { linked } from "../mouse/link";
import { renderAutoclick, renderBadge } from "./autoclick";
import { loadUndo } from "./history";
import { renderMacro } from "./macro";
import { renderPresets } from "./presets";
import { ask } from "../widgets/dialog";
import { paintRange, ui } from "../widgets/sound";

/** Settings > Suara > Volume popup: shown only when the Rust side has a popup volume. */
export function syncOsdVolume() {
  const r = $<HTMLInputElement>("osd-volume");
  $("osd-vol-row").hidden = app.prefs?.osd_volume === undefined;
  // App sounds off silences the popups too: their switch and volume are greyed out
  $<HTMLInputElement>("osd-sound").disabled = !ui.sound;
  if (!app.prefs || app.prefs.osd_volume === undefined) return;
  r.value = String(app.prefs.osd_volume);
  r.disabled = !app.prefs.osd_sound || !ui.sound;
  paintRange(r);
  $("osd-volume-out").textContent = app.prefs.osd_volume ? `${app.prefs.osd_volume}%` : tr("Mati");
}

/** Settings > Suara > Suara aplikasi is the main switch: off also stops the popup sounds and their keep-awake tone
 * in Rust (osd_sound itself is kept, so they come back as they were). Older Rust without it: nothing to do. */
function syncSoundMaster() {
  syncOsdVolume();
  if (app.prefs?.sound_master !== undefined && app.prefs.sound_master !== ui.sound)
    invoke<Prefs>("set_sound_master", { enabled: ui.sound }).then((p) => ((app.prefs = p), syncOsdVolume()), () => {});
}

// ---- Settings > Popup / Battery notifications: all of it goes to Rust in one call (set_notify_cfg)
export const NOTIFY_CFG = ["osd-charge", "osd-link", "osd-pos", "osd-time", "osd-style", "osd-opacity", "low-hi", "low-lo", "crit-repeat", "full-at", "unplug-remind", "unplug-after", "weekly"];

export function saveNotifyCfg() {
  const num = (id: string) => Number($<HTMLInputElement>(id).value);
  let hi = Math.min(50, Math.max(5, Math.round(num("low-hi")) || 20));
  let lo = Math.max(0, Math.round(num("low-lo")) || 0);
  if (lo >= hi) lo = Math.max(0, hi - 5); // the second threshold stays below the first
  $<HTMLInputElement>("low-hi").value = String(hi);
  $<HTMLInputElement>("low-lo").value = String(lo);
  const cfg = {
    low_at: [hi, lo],
    full_at: num("full-at"),
    crit_repeat: num("crit-repeat"),
    osd_charge: $<HTMLInputElement>("osd-charge").checked,
    osd_link: $<HTMLInputElement>("osd-link").checked,
    osd_pos: $<HTMLSelectElement>("osd-pos").value,
    osd_time: $<HTMLSelectElement>("osd-time").value,
    osd_style: $<HTMLSelectElement>("osd-style").value,
    osd_opacity: num("osd-opacity"),
    unplug_remind: $<HTMLInputElement>("unplug-remind").checked,
    unplug_after_h: num("unplug-after"),
    weekly: $<HTMLInputElement>("weekly").checked,
  };
  invoke<Prefs>("set_notify_cfg", { cfg })
    .then((p) => ((app.prefs = p), renderBadge(p))) // the AUTO badge makes room for the popup
    .catch((err) => (say(String(err), "err"), loadPrefs()));
}

/** Threshold / level / hours fields only make sense while their alert is on. */
export function syncNotifyRows() {
  const low = $<HTMLInputElement>("notify-low").checked;
  ["low-hi", "low-lo", "crit-repeat"].forEach((id) => ($<HTMLInputElement>(id).disabled = !low));
  $<HTMLSelectElement>("full-at").disabled = !$<HTMLInputElement>("notify-full").checked;
  $<HTMLSelectElement>("unplug-after").disabled = !$<HTMLInputElement>("unplug-remind").checked;
}

// ---- Settings > Danger zone (every action asks first)
export async function dangerZone(what: string) {
  if (what === "mouse") {
    if (!app.dev || !linked(app.dev)) return say("Mouse tidak terhubung.", "err");
    const yes = await ask(
      "Semua setting mouse kembali ke bawaan pabrik: polling, DPI, debounce, scroll, dan fungsi semua tombol (macro & autoclicker onboard dilepas dari tombol).\n\nSetting sekarang disimpan di Riwayat, jadi bisa dikembalikan.",
      { title: "Reset mouse ke bawaan pabrik", ok: "Reset mouse", danger: true },
    );
    if (!yes) return;
    const st = await run("Mereset mouse…", () => invoke<DevState>("reset_mouse"));
    if (st) (app.dev = st), (app.draft = null), render(), loadUndo(), loadPrefs(), say("Mouse kembali ke bawaan pabrik.", "ok");
  } else if (what === "app") {
    const yes = await ask("Semua pengaturan app kembali ke bawaan: popup, notifikasi, suara, tema, bahasa dan lainnya. Preset, macro dan isi mouse tidak disentuh.", {
      title: "Reset pengaturan app", ok: "Reset app", danger: true,
    });
    if (!yes) return;
    await invoke("reset_app");
    localStorage.removeItem("spirit-ui"); // theme, sounds, language, ... of this window
    location.reload();
  } else if (what === "presets") {
    const n = app.prefs?.presets.length ?? 0;
    const yes = await ask(`Hapus ${n} preset dan semua aturan aplikasi? Tidak bisa dikembalikan.`, { title: "Hapus semua preset", ok: "Hapus", danger: true });
    if (!yes) return;
    app.prefs = await invoke<Prefs>("delete_presets");
    renderPresets();
    say("Semua preset & aturan aplikasi dihapus.", "ok");
  } else if (what === "data") {
    const yes = await ask("Hapus jumlah klik, jarak dan riwayat baterai yang tersimpan di PC ini? Tidak bisa dikembalikan.", { title: "Hapus statistik & riwayat", ok: "Hapus", danger: true });
    if (!yes) return;
    await invoke("clear_data");
    say("Statistik & riwayat baterai dihapus.", "ok");
  }
}

export async function loadPrefs() {
  app.prefs = await invoke<Prefs>("get_prefs");
  $<HTMLInputElement>("autostart").checked = app.prefs.autostart;
  $<HTMLInputElement>("osd").checked = app.prefs.osd;
  $<HTMLInputElement>("osd-sound").checked = app.prefs.osd_sound;
  syncSoundMaster();
  $<HTMLInputElement>("notify-full").checked = app.prefs.notify_full;
  $<HTMLInputElement>("notify-low").checked = app.prefs.notify_low;
  $<HTMLInputElement>("osd-charge").checked = app.prefs.osd_charge;
  $<HTMLInputElement>("osd-link").checked = app.prefs.osd_link;
  $<HTMLSelectElement>("osd-pos").value = app.prefs.osd_pos;
  $<HTMLSelectElement>("osd-time").value = app.prefs.osd_time;
  $<HTMLSelectElement>("osd-style").value = app.prefs.osd_style;
  $<HTMLInputElement>("osd-opacity").value = String(app.prefs.osd_opacity);
  paintRange($("osd-opacity")); // the coloured part of the slider starts at the saved value
  $("osd-opacity-out").textContent = `${app.prefs.osd_opacity}%`;
  $<HTMLInputElement>("low-hi").value = String(app.prefs.low_at[0]);
  $<HTMLInputElement>("low-lo").value = String(app.prefs.low_at[1]);
  $<HTMLSelectElement>("crit-repeat").value = String(app.prefs.crit_repeat);
  $<HTMLSelectElement>("full-at").value = String(app.prefs.full_at);
  $<HTMLInputElement>("unplug-remind").checked = app.prefs.unplug_remind;
  $<HTMLSelectElement>("unplug-after").value = String(app.prefs.unplug_after_h);
  $<HTMLInputElement>("weekly").checked = app.prefs.weekly;
  syncNotifyRows();
  $<HTMLSelectElement>("tray-shows").value = app.prefs.tray_shows;
  $<HTMLInputElement>("saver").checked = app.prefs.saver;
  $<HTMLInputElement>("remind").checked = app.prefs.remind;
  $<HTMLInputElement>("remind-at").value = `${pad2(Math.floor(app.prefs.remind_at / 60))}:${pad2(app.prefs.remind_at % 60)}`;
  $<HTMLInputElement>("stats-on").checked = app.prefs.stats;
  renderPrefsViews();
}

/** Everything that shows saved prefs (presets, autoclicker, macros). */
export function renderPrefsViews() {
  if (!app.prefs) return;
  setMacroNames((app.prefs.macros ?? []).map((m) => m?.name ?? ""));
  renderPresets();
  renderAutoclick(app.prefs, app.dev, app.prefs.autoclick_running);
  renderMacro(app.prefs, app.dev);
  renderBody();
}

/** Settings > App > back up: replace the app settings with a file from "Export", after asking. */
export async function importAppSettings(file: File) {
  const yes = await ask(`Ganti pengaturan app dengan isi "${file.name}"? Setting mouse dan macro tidak berubah.`, { title: "Impor pengaturan app", ok: "Impor" });
  if (!yes) return;
  try {
    const win = await invoke<Record<string, unknown> | null>("import_app_settings", { json: await file.text() });
    if (win && typeof win === "object") {
      if (!win.look) Object.assign(win, { theme: ui.theme, mode: ui.mode, look: ui.look }); // a file from before 1.0.9: keep the look in use
      localStorage.setItem("spirit-ui", JSON.stringify(win)); // theme, sounds, language, ...
    }
    location.reload();
  } catch (err) {
    say(String(err), "err");
  }
}

export function initVolume() {
  window.addEventListener("app-sound", syncSoundMaster);
  $("osd-volume").addEventListener("input", (e) => {
    const v = (e.target as HTMLInputElement).value;
    $("osd-volume-out").textContent = Number(v) ? `${v}%` : tr("Mati");
  });
}

/** Popup / battery notifications: all of it goes to Rust in one call (set_notify_cfg). */
export function initNotify() {
  // popup opacity: the number follows the slider while dragging; it is saved on release (change)
  document.addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id === "osd-opacity") $("osd-opacity-out").textContent = `${t.value}%`;
  });
  document.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-preview]");
    if (b) invoke("preview_popup", { kind: b.dataset.preview });
  });
}
