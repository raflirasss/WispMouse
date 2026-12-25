// Every switch, list and box that has no listener of its own.
import { invoke } from "../core/api";
import { $ } from "../core/dom";
import { edit, editStored } from "../core/draft";
import { caps, debSnap, snapDpi } from "../core/limits";
import { app } from "../core/state";
import { say } from "../core/status";
import type { Prefs } from "../core/types";
import { apply } from "../mouse/apply";
import { renderFooter } from "../mouse/footer";
import { importProfile } from "../mouse/profile-file";
import { scaleOf } from "../mouse/settings";
import { refreshMacroAuto } from "../pages/macro";
import { setRules } from "../pages/presets";
import { importAppSettings, loadPrefs, NOTIFY_CFG, saveNotifyCfg, syncNotifyRows, syncOsdVolume } from "../pages/settings";
import { loadUsage } from "../pages/usage";
import { saveUi, ui } from "../widgets/sound";

type Field = HTMLInputElement & HTMLSelectElement;

export function initChanges() {
  document.addEventListener("change", (e) => {
    const t = e.target as Field;
    if (!mouseField(t)) appField(t);
  });
}

/** A setting of the mouse: goes into the draft. False = it is something else. */
function mouseField(t: Field): boolean {
  if (t.dataset.extraOpt) {
    const key = t.dataset.extraOpt;
    const step = scaleOf(caps()?.extras.find((x) => x.key === key))?.[Number(t.value)];
    if (step) edit((d) => (d.settings.extras = { ...d.settings.extras, [key]: step[0] }));
  } else if (t.dataset.extraRng) {
    const key = t.dataset.extraRng;
    edit((d) => (d.settings.extras = { ...d.settings.extras, [key]: Number(t.value) }));
  } else if (t.dataset.extraSel) {
    const key = t.dataset.extraSel;
    edit((d) => (d.settings.extras = { ...d.settings.extras, [key]: Number(t.value) }));
  } else if (t.dataset.dpi) {
    const raw = Number(t.value);
    edit((d) => (d.settings.dpi[Number(t.dataset.dpi)] = Number.isFinite(raw) && raw > 0 ? snapDpi(raw) : 0));
  } else if (t.id === "debounce") {
    const ms = debSnap(Number(t.value));
    t.value = String(ms);
    edit((d) => (d.settings.debounce_ms = ms));
  } else return false;
  return true;
}

/** Settings of the app itself, files and rules. */
function appField(t: Field) {
  if (t.id === "auto-apply" || t.classList.contains("auto-toggle")) {
    ui.autoApply = t.checked;
    saveUi();
    say(t.checked ? "Simpan otomatis aktif: perubahan langsung disimpan." : "Simpan otomatis mati: tekan Terapkan / Simpan untuk menyimpan.", "info");
    renderFooter();
    refreshMacroAuto();
  } else if (t.id === "app-import-file" && t.files?.[0]) {
    importAppSettings(t.files[0]);
    t.value = "";
  } else if (t.id === "import-file" && t.files?.[0]) {
    importProfile(t.files[0]);
    t.value = "";
  } else if (t.id === "autostart") {
    invoke<Prefs>("set_autostart", { enabled: t.checked }).catch((err) => (say(String(err), "err"), loadPrefs()));
  } else if (t.id === "tray-shows") {
    invoke<Prefs>("set_tray_shows", { value: t.value });
  } else if (t.id === "osd") {
    invoke<Prefs>("set_osd", { enabled: t.checked });
  } else if (t.id === "osd-sound") {
    invoke<Prefs>("set_osd_sound", { enabled: t.checked }).then((p) => ((app.prefs = p), syncOsdVolume()));
  } else if (t.id === "osd-volume") {
    invoke<Prefs>("set_osd_volume", { volume: Number(t.value) }).then((p) => ((app.prefs = p), syncOsdVolume(), invoke("test_osd_sound")));
  } else if (NOTIFY_CFG.includes(t.id)) {
    saveNotifyCfg();
    syncNotifyRows();
  } else if (t.id === "notify-full" || t.id === "notify-low") {
    syncNotifyRows();
    invoke<Prefs>("set_notify", { which: t.id === "notify-full" ? "full" : "low", enabled: t.checked })
      .then((p) => (app.prefs = p))
      .catch((err) => say(String(err), "err"));
  } else if (t.id === "saver" || t.id === "remind" || t.id === "stats-on") {
    const which = t.id === "stats-on" ? "stats" : t.id;
    invoke<Prefs>("set_feature", { which, enabled: t.checked })
      .then((p) => {
        app.prefs = p;
        if (which === "stats") loadUsage();
      })
      .catch((err) => say(String(err), "err"));
  } else if (t.id === "remind-at" && t.value) {
    const [h, m] = t.value.split(":").map(Number);
    invoke<Prefs>("set_remind_at", { minutes: h * 60 + m }).then((p) => (app.prefs = p)).catch((err) => say(String(err), "err"));
  } else if (t.dataset.rulePreset) {
    const i = Number(t.dataset.rulePreset);
    setRules(app.prefs!.rules.map((r, k) => (k === i ? { ...r, preset: t.value } : r)));
  }
}

export function initTyping() {
  $("profile-name").addEventListener("input", (e) => editStored((s) => (s.name = (e.target as HTMLInputElement).value)));
  window.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !$<HTMLButtonElement>("apply").disabled) apply();
  });
}
