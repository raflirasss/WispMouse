// The tabs, and what is hidden because this mouse can't do it.
import { $ } from "./dom";
import { caps, limits } from "./limits";
import { app } from "./state";
import { shownExtras } from "../mouse/modes";
import { showMode } from "../pages/autoclick";
import { loadCursors } from "../pages/cursor";
import { renderDevices } from "../pages/devices";
import { openScreen } from "../pages/screen";
import { loadUndo } from "../pages/history";
import { loadApps } from "../pages/presets";
import { renderSens } from "../pages/sens";
import { renderTests } from "../pages/tests";
import { setDebounceAdvice } from "../pages/tests/double";
import { loadBattery, loadUsage } from "../pages/usage";
import { clearSetSearch, hideSetSearch } from "../widgets/setsearch";
import { saveUi, ui } from "../widgets/sound";

/** Hide what the mouse cannot do. Before any mouse was seen everything stays visible (the blocker covers it). */
export function applyCaps() {
  const c = caps();
  const has: Record<string, boolean> = c
    ? {
        // limits.rates_hz [] = this mouse has no polling control (Logitech without the feature)
        rates: c.rates_hz.length > 0 && limits()?.rates_hz?.length !== 0, debounce: c.debounce_max > 0, scroll: c.scroll_reverse, buttons: c.buttons,
        onboard: c.onboard_autoclick, battery: c.battery && !app.dev?.battery_none, reset: c.reset, extras: shownExtras().length > 0,
        settings: c.settings,
        lighting: !!c.lighting, screen: !!c.screen, profiles: (c.profiles ?? 0) > 1,
        // battery saver drops 1000 Hz to 500 Hz: needs a battery, both rates and a rate that can be set at once
        saver: c.battery && !c.rate_on_save && !app.dev?.battery_none && c.rates_hz.includes(500) && c.rates_hz.includes(1000),
      }
    : {};
  // no mouse seen yet: show everything except what only some mice have (Sensor panel, lighting, screen, profiles)
  document
    .querySelectorAll<HTMLElement>("[data-cap]")
    .forEach((el) => el.classList.toggle("cap-off", c ? !has[el.dataset.cap!] : ["extras", "lighting", "screen", "profiles"].includes(el.dataset.cap!)));
  // tray number: "battery %" means nothing on a mouse without a battery reading
  const trayBat = document.querySelector<HTMLOptionElement>('#tray-shows option[value="battery"]')!;
  trayBat.disabled = !!c && !has.battery;
  trayBat.title = trayBat.disabled ? "Mouse ini tidak melaporkan baterai" : "";
  setDebounceAdvice(!c || c.debounce_max > 0);
  // the onboard clicker was picked on a mouse that had one: back to the software mode on a mouse without it
  if (c && !c.onboard_autoclick && document.querySelector('[data-ac-mode="onboard"].on')) showMode("soft");
  // a hidden page that is open (e.g. Lampu on a mouse without lights) goes to its neighbour, or back to the Mouse tab
  document.querySelectorAll<HTMLElement>("#tabs [data-group]").forEach((b) => b.classList.toggle("cap-off", !groupPages(b.dataset.group!).length));
  const tab = document.querySelector<HTMLElement>(`.nav button[data-tab="${document.body.dataset.tab}"]`);
  if (tab?.classList.contains("cap-off")) tab.dataset.in ? openGroup(tab.dataset.in) : showTab("mouse");
}

/** Pages of a main tab that has several (Tombol, Statistik, Alat), without those this mouse can't use. */
const groupPages = (group: string) => [...document.querySelectorAll<HTMLElement>(`#subtabs [data-in="${group}"]:not(.cap-off)`)].map((b) => b.dataset.tab!);

/** The main tab opens the page used last; the row under it switches. */
export function openGroup(group: string) {
  const pages = groupPages(group);
  const last = ui.sub?.[group];
  showTab(last && pages.includes(last) ? last : (pages[0] ?? "mouse"));
}

export function showTab(name: string) {
  if (name !== "settings") hideSetSearch(), clearSetSearch(); // the search belongs to Settings: leaving it starts fresh next time
  else $("set-search").classList.remove("out"); // back before the slide-out ended: slide in again
  if (document.body.dataset.tab !== name) $("main").scrollTop = 0; // a new page starts at its top
  document.body.dataset.tab = name;
  const group = document.querySelector<HTMLElement>(`#subtabs [data-tab="${name}"]`)?.dataset.in;
  if (group && ui.sub?.[group] !== name) (ui.sub = { ...ui.sub, [group]: name }), saveUi();
  document.querySelectorAll<HTMLElement>("#tabs button").forEach((b) => b.classList.toggle("on", group ? b.dataset.group === group : b.dataset.tab === (name === "devices" ? "settings" : name)));
  document.querySelectorAll<HTMLElement>("#subtabs button").forEach((b) => ((b.hidden = b.dataset.in !== group), b.classList.toggle("on", b.dataset.tab === name)));
  $("subtabs").hidden = !group;
  document.querySelectorAll<HTMLElement>(".page").forEach((p) => (p.hidden = p.dataset.page !== name));
  if (name === "battery") loadBattery();
  if (name === "presets") loadApps();
  if (name === "stats") loadUsage();
  if (name === "screen") openScreen();
  if (name === "settings") loadUndo();
  if (name === "devices") renderDevices(), $("sd-search").focus();
  if (name === "cursor") loadCursors();
  if (name === "clicktest") renderTests();
  if (name === "sens") renderSens(); // numbers in the language chosen now
}
