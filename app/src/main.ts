import { initDrawing } from "./buttons/drawing";
import { initKeyCapture } from "./buttons/key-capture";
import { initMenu } from "./buttons/menu";
import { mouseNow } from "./buttons/report-guide";
import { invoke, listen } from "./core/api";
import { $ } from "./core/dom";
import { applyButtonsDirty, applyDirty, live, macroOn, setButton, take } from "./core/draft";
import { render } from "./core/render";
import { app } from "./core/state";
import { run, say } from "./core/status";
import { showTab } from "./core/tabs";
import type { DevState, Prefs, Supported } from "./core/types";
import { initChanges, initTyping } from "./events/change";
import { initClicks, initShortcuts } from "./events/click";
import { renderFooter } from "./mouse/footer";
import { listenToMouse } from "./mouse/link";
import { initMice } from "./mouse/mice";
import { savePermanent } from "./mouse/save";
import { initSliders } from "./mouse/sliders";
import { refresh, useMouse } from "./mouse/switch";
import { initAutoclick, renderAutoclick, setRunning, showMode } from "./pages/autoclick";
import { initCursor } from "./pages/cursor";
import { initDevices } from "./pages/devices";
import { initHistory, loadUndo } from "./pages/history";
import { initLight } from "./pages/light";
import { initUiSettings } from "./pages/look";
import { initMacro, setMacroDev } from "./pages/macro";
import { initReport } from "./pages/mousereport";
import { initScreen } from "./pages/screen";
import { initSens } from "./pages/sens";
import { initNotify, initVolume, loadPrefs, renderPrefsViews } from "./pages/settings";
import { initUpdate } from "./pages/update";
import { initTests } from "./pages/tests";
import { loadBattery, renderBatteryView, renderUsageView } from "./pages/usage";
import { initWorks } from "./pages/works";
import { initSmoothDetails } from "./widgets/details";
import { initSelects } from "./widgets/select";
import { initSetSearch } from "./widgets/setsearch";
import { initSmoothScroll } from "./widgets/smooth";
import { initSounds, ui } from "./widgets/sound";
import { initTimePickers } from "./widgets/timepick";
import { initTitlebar, watchMaximized } from "./widgets/titlebar";
import { initTooltips } from "./widgets/tooltip";

// The order matters: listeners of the same event run in the order they are added here.
initSounds();
initUiSettings();
initSelects();
initTimePickers();
initSmoothScroll();
initTooltips();
initSmoothDetails();
initTitlebar();
initUpdate((text, kind) => say(text, kind), invoke<Prefs>("get_prefs"));
initSetSearch();
watchMaximized();
initHistory();
initDevices();
initTests();
initVolume();
document.addEventListener("lang", () => (render(), renderPrefsViews(), renderBatteryView(), renderUsageView()));
initMice(useMouse, (n) => say(`${n} mouse nyambung. Klik nama mouse di kiri atas untuk memilih yang mau diatur.`, "info"));
initNotify();
initReport({ say, mouse: mouseNow, go: showTab });
initWorks();
initSens(say);
initShortcuts();
initClicks();
initChanges();
initSliders();
initTyping();
listenToMouse();
initDrawing();
initMenu();
initKeyCapture();

listen<boolean>("autoclick", (e) => setRunning(e.payload));

initCursor({ invoke, say, run });

// the Kursor tab shows only once Rust answers cursor_state (stage 1 is UI-only; see docs/cursor-api.md)
invoke("cursor_state").catch(() => document.querySelector<HTMLElement>('[data-tab="cursor"]')?.remove());

initMacro({
  auto: () => ui.autoApply,
  invoke,
  say,
  run,
  onPrefs: (p) => {
    if ((p.macros ?? []).some((m, i) => macroOn(i) && JSON.stringify(m) !== JSON.stringify(app.prefs?.macros?.[i] ?? null))) app.macrosNew = true;
    app.prefs = p;
    renderPrefsViews();
    renderFooter();
  },
  onDev: (st) => {
    take(st); // edits open in the Mouse tab stay
    render();
    setMacroDev(st);
  },
  onBind: (button, code) => setButton(button % 8, code, button >> 3),
});

initLight({
  auto: () => ui.autoApply,
  invoke,
  say,
  run,
  live,
  busy: () => app.busy,
  onDev: (st) => {
    take(st);
    render();
    loadUndo();
  },
});

initScreen({
  invoke,
  say,
  run,
  live,
  busy: () => app.busy,
  keep: savePermanent,
  keepIssue: () => (applyDirty() || applyButtonsDirty() ? "Terapkan dulu perubahan di tab Mouse, lalu simpan permanen" : ""),
  onDev: (st) => {
    take(st);
    render();
  },
});

initAutoclick({
  auto: () => ui.autoApply,
  invoke,
  say,
  run,
  live,
  onPrefs: (p, form = true) => {
    app.prefs = p;
    if (form) renderAutoclick(p, app.dev, p.autoclick_running);
  },
  onDev: (st) => {
    take(st); // edits open in the Mouse tab stay
    render();
    loadUndo();
  },
});

showMode("soft");

listen<number>("dpi-button", () => {
  const el = $("dpi-val");
  el.classList.remove("flash");
  void el.offsetWidth;
  el.classList.add("flash");
});

(async () => {
  app.dev = await invoke<DevState>("get_state");
  app.supported = await invoke<Supported[]>("supported_mice").catch(() => []);
  render();
  loadPrefs();
  loadBattery();
  loadUndo();
  if (live() && !app.dev.settings) refresh();
})();
