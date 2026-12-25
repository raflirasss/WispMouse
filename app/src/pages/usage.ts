// The battery and statistics tabs: loading, and the chosen range.
import { invoke } from "../core/api";
import { $ } from "../core/dom";
import { app } from "../core/state";
import type { BatteryInfo, Usage } from "../core/types";
import { numLocale } from "../i18n";
import { OLD_LEVEL, renderHeader } from "../mouse/header";
import { agoText, batteryStats, calibText, chargeBy, hoursText, renderBattery } from "./battery";
import { initTester, type Range, RANGE_SECS, rangeLabel, rangeSeg, renderUsage } from "./stats";
import { ui } from "../widgets/sound";

export async function loadBattery() {
  app.battery = await invoke<BatteryInfo>("battery_info");
  renderBatteryView();
}

/** Battery tab for the chosen range (the data covers 30 days; the filter only changes what is shown). */
export function renderBatteryView() {
  if (!app.battery) return;
  const range = ui.batRange as Range;
  $("bat-range").innerHTML = rangeSeg("battery", range);
  const span = RANGE_SECS[range];
  renderBattery($("chart"), app.battery, span);
  const estEl = $("est");
  const cal = calibText(app.battery.calib);
  const old = app.dev?.battery?.percent != null && !!app.dev.battery.stale;
  estEl.textContent = old ? "angka terakhir, belum ada yang baru" :
    app.battery.estimate_hours != null ? `perkiraan sisa ${hoursText(app.battery.estimate_hours)}` : cal ? cal.line : "perkiraan muncul lagi setelah dicabut";
  if (old) estEl.dataset.tip = OLD_LEVEL;
  else if (cal && app.battery.estimate_hours == null) estEl.dataset.tip = cal.tip;
  else delete estEl.dataset.tip;
  const since = Date.now() / 1000 - span;
  const b = batteryStats(app.battery.samples.filter((v) => v.t >= since));
  const short = span <= 24 * 3600;
  const lastCharge = batteryStats(app.battery.samples).lastCharge; // from the whole history, not just the chosen range
  const use = short ? b.perHour : b.perDay;
  $("bat-stats").innerHTML = [
    [
      "Pemakaian rata-rata",
      use != null ? (short ? `${use.toLocaleString(numLocale(), { maximumFractionDigits: 1 })}% / jam` : `${Math.round(use)}% / hari`) : "–",
      use != null ? "termasuk saat laptop mati" : short ? "muncul setelah 1 jam data" : "muncul setelah 1 hari data",
    ],
    ["Dicas", `${b.charges}×`, `dalam ${rangeLabel[range]}`],
    ["Terakhir dicas", lastCharge != null ? agoText(lastCharge) : "–", ""],
    ...(() => {
      if (old) return [["Perlu dicas", "–", "menunggu angka baterai baru"]];
      const pct = app.dev?.battery?.charging ? null : (app.dev?.battery?.percent ?? null);
      const by = pct != null ? chargeBy(app.battery.samples, pct, app.prefs?.low_at[0] ?? 20) : null;
      return [["Perlu dicas", by ? by.when : "–", by ? by.sub : app.dev?.battery?.charging ? "sedang dicas" : "muncul setelah 1 hari data"]];
    })(),
  ]
    .map(([l, v, s]) => `<div class="tile"><span>${l}</span><b>${v}</b><small>${s}</small></div>`)
    .join("");
  renderHeader();
}

let usage: Usage | null = null;

export async function loadUsage() {
  usage = await invoke<Usage>("usage_stats");
  renderUsageView();
}

export function renderUsageView() {
  if (!usage) return;
  $("usage-range").innerHTML = rangeSeg("usage", ui.statsRange);
  renderUsage($("usage-tiles"), $("usage-bars"), usage, !!app.prefs?.stats, ui.statsRange as Range);
}

export const resetTest = initTester($("pad"), $("test-tiles"), $("verdict"));

export function initClickTest() {
  resetTest();
}
