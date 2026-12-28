// Every button of the window that has no listener of its own.
import { invoke } from "../core/api";
import { $ } from "../core/dom";
import { edit } from "../core/draft";
import { render } from "../core/render";
import { app } from "../core/state";
import { run, say } from "../core/status";
import { openGroup, showTab } from "../core/tabs";
import type { DevState, Prefs } from "../core/types";
import { addStage, apply } from "../mouse/apply";
import { toMemory, toPcDpi } from "../mouse/modes";
import { exportProfile } from "../mouse/profile-file";
import { savePermanent } from "../mouse/save";
import { refresh, switchProfile } from "../mouse/switch";
import { renderDevices } from "../pages/devices";
import { loadUndo, restoreUndo } from "../pages/history";
import { loadApps, pastePreset, renderPresets, setRules, sharePreset } from "../pages/presets";
import { dangerZone } from "../pages/settings";
import { startTour } from "../pages/tour";
import { renderBatteryView, renderUsageView } from "../pages/usage";
import { ask } from "../widgets/dialog";
import { saveUi, ui } from "../widgets/sound";

// footer "more" menu: import, export, reset. Any click or Esc closes it.
const moreMenu = $("more-menu");

const showMore = (on: boolean) => ((moreMenu.hidden = !on), $("more-btn").setAttribute("aria-expanded", String(on)));

/** The numbers in the header lead to where they are set or explained; the footer's "more" menu closes on any click or Esc. */
export function initShortcuts() {
  // the numbers in the header lead to where they are set or explained
  $("readouts").addEventListener("click", (e) => {
    const go = (e.target as HTMLElement).closest<HTMLElement>("[data-go]")?.dataset.go;
    if (go) showTab(go);
  });
  document.addEventListener("click", (e) => showMore(moreMenu.hidden && !!(e.target as HTMLElement).closest("#more-btn")));
  document.addEventListener("keydown", (e) => e.key === "Escape" && showMore(false));
}

export function initClicks() {
  document.addEventListener("click", (e) => {
    const t = (e.target as HTMLElement).closest<HTMLElement>("button");
    if (!t || app.busy) return;
    if (t.dataset.tab) return showTab(t.dataset.tab);
    if (t.dataset.group) return openGroup(t.dataset.group);
    if (t.dataset.sd != null) { app.sdBrand = t.dataset.sd; return renderDevices(); }
    if (t.dataset.profile) return void switchProfile(Number(t.dataset.profile));
    if (t.dataset.presetApply) return applyPreset(t.dataset.presetApply);
    if (t.dataset.presetDel) return deletePreset(t.dataset.presetDel);
    if (t.dataset.presetShare) return void sharePreset(t.dataset.presetShare);
    if (t.id === "preset-paste") return void pastePreset();
    if (t.dataset.ruleDel) return void setRules(app.prefs!.rules.filter((_, i) => i !== Number(t.dataset.ruleDel)));
    if (t.dataset.range) return pickRange(t.dataset.for!, t.dataset.range);
    if (t.id === "tour-again" && !(t as HTMLButtonElement).disabled) return void startTour(showTab);
    if (t.id === "app-export") return exportApp();
    if (t.id === "app-import") return void $<HTMLInputElement>("app-import-file").click();
    if (t.id === "to-reset") return pointAtReset();
    if (t.dataset.danger) return void dangerZone(t.dataset.danger);
    if (t.id === "preset-save") return savePreset();
    if (t.id === "rule-reload") return void loadApps();
    if (t.dataset.undo) return void restoreUndo(Number(t.dataset.undo));
    if (t.id === "undo") return void restoreUndo(0);
    if (t.id === "rule-add") return addRule();
    settingClick(t);
  });
}

/** The Mouse tab and the row at the bottom. */
function settingClick(t: HTMLElement) {
  if (t.id === "stage-more" || t.id === "stage-less") return addStage(t.id === "stage-more" ? 1 : -1);
  if (t.id === "to-pc-dpi") return toPcDpi();
  if (t.id === "to-memory") return toMemory();
  if (t.dataset.stage) edit((d) => (d.settings.active_stage = Number(t.dataset.stage)));
  else if (t.dataset.rate) edit((d) => (d.settings.rate_idx = Number(t.dataset.rate)));
  else if (t.dataset.scroll) edit((d) => (d.settings.scroll_reversed = t.dataset.scroll === "1"));
  else if (t.dataset.deb) edit((d) => (d.settings.debounce_ms = Number(t.dataset.deb)));
  else if (t.dataset.extra) edit((d) => (d.settings.extras = { ...d.settings.extras, [t.dataset.extra!]: Number(t.dataset.val) }));
  else if (t.dataset.layer) (app.layer = Number(t.dataset.layer)), render();
  else if (t.id === "apply") apply();
  else if (t.id === "revert") (app.draft = null), render(), say("");
  else if (t.id === "save-perm") savePermanent();
  else if (t.id === "retry") refresh();
  else if (t.id === "export") exportProfile();
  else if (t.id === "import") $<HTMLInputElement>("import-file").click();
}

function applyPreset(name: string) {
  run("Memasang preset…", () => invoke<DevState>("apply_preset", { name })).then((st) => {
    if (st) (app.dev = st), (app.draft = null), say(`Preset "${name}" terpasang.`, "ok"), render(), loadUndo();
  });
}

function deletePreset(name: string) {
  ask(`Hapus preset "${name}"? Aturan aplikasi yang memakainya ikut terhapus.`, { title: "Hapus preset", ok: "Hapus", danger: true }).then(
    (yes) => void (yes && invoke<Prefs>("delete_preset", { name }).then((p) => ((app.prefs = p), renderPresets()))),
  );
}

function savePreset() {
  const input = $<HTMLInputElement>("preset-name");
  const name = input.value.trim();
  if (!name) return say("Isi nama preset dulu.", "err");
  if (app.draft) say("Catatan: yang disimpan adalah setting di mouse, bukan perubahan yang belum diterapkan.", "info");
  invoke<Prefs>("save_preset", { name })
    .then((p) => ((app.prefs = p), (input.value = ""), renderPresets(), app.draft || say(`Preset "${name}" disimpan.`, "ok")))
    .catch((e) => say(String(e), "err"));
}

function addRule() {
  const exe = ($<HTMLInputElement>("rule-exe").value.trim() || $<HTMLSelectElement>("rule-app").value).trim();
  if (!exe) return say("Pilih aplikasi atau ketik nama exe-nya.", "err");
  if (app.prefs!.rules.some((r) => r.exe.toLowerCase() === exe.toLowerCase())) return say("Aplikasi itu sudah ada.", "err");
  $<HTMLInputElement>("rule-exe").value = "";
  return void setRules([...app.prefs!.rules, { exe, preset: app.prefs!.presets[0].name }]);
}

/** The range filter on the Stats / Battery tab (remembered). */
function pickRange(tab: string, range: string) {
  if (tab === "usage") (ui.statsRange = range), renderUsageView();
  else (ui.batRange = range), renderBatteryView();
  saveUi();
}

function exportApp() {
  invoke<string>("export_app_settings", { window: JSON.parse(localStorage.getItem("spirit-ui") ?? "{}") })
    .then((path) => say(`Pengaturan app disimpan: ${path}`, "ok"))
    .catch((err) => say(String(err), "err"));
}

/** Footer shortcut: open the Danger zone and point at the mouse reset. */
function pointAtReset() {
  showTab("settings");
  const row = $("dz-mouse");
  requestAnimationFrame(() => row.scrollIntoView({ behavior: ui.motion ? "smooth" : "auto", block: "center" }));
  row.classList.remove("flash");
  void row.offsetWidth;
  row.classList.add("flash");
}
