// The numbers at the top: battery, DPI, polling rate.
import { $ } from "../core/dom";
import { caps, dpiText, rates } from "../core/limits";
import { app } from "../core/state";
import { stageText } from "../core/stored";
import { type Settings } from "../core/types";
import { numLocale, tr } from "../i18n";
import { calibText, chargeBy, hoursText } from "../pages/battery";
import { setSensDpi } from "../pages/sens";
import { renderMice } from "./mice";

/** Header number; a real change (not the first fill) plays a small bump. */
function setVal(id: string, text: string) {
  const el = $(id);
  if (el.textContent === text) return;
  const had = el.textContent && el.textContent !== "–";
  el.textContent = text;
  if (had && text !== "–") {
    el.classList.remove("bump");
    void el.offsetWidth; // restart the animation
    el.classList.add("bump");
  }
}

export function renderHeader() {
  const model = app.dev?.firmware?.model || caps()?.name || "Wispmouse";
  $("model").textContent = tr(model); // tr: names like "ATK (model belum dikenal)" follow the language
  $("model").classList.toggle("long", model.length > 28); // smaller letters, so it fits in two lines
  $("model").title = model; // the full name when it ends in "…"
  $("unk-badge").hidden = !app.dev?.unknown_model;
  renderMice(app.dev, app.busy);
  const state = showLink();
  // not connected: the last values are stale, so hide them; asleep: keep them, dimmed
  const gone = !app.dev?.connected || app.dev.official_app;
  $("readouts").dataset.state = gone ? "off" : state;
  renderLevel(gone);
  renderNumbers(gone ? null : app.dev?.settings);
}

/** How the mouse is connected, in words; returns the state behind the colour of its dot. */
function showLink(): string {
  const link = $("link");
  let state = "off";
  if (app.dev?.official_app) link.textContent = "app resmi terbuka";
  else if (!app.dev?.connected) link.textContent = "tidak terhubung";
  else if (app.dev.caps && !app.dev.caps.settings) (link.textContent = app.dev.mode ? `${app.dev.mode} · terdeteksi` : "terdeteksi"), (state = "on");
  else if (!app.dev.responding) (link.textContent = app.dev.mode ? `${app.dev.mode} · Nyalakan mouse-mu` : "Nyalakan mouse-mu"), (state = "sleep");
  else (link.textContent = app.dev.mode ?? ""), (state = "on");
  link.dataset.state = state;
  return state;
}

/** The battery: percent, cells and the line below it. */
function renderLevel(gone: boolean) {
  const pct = gone ? null : app.dev?.battery?.percent ?? null;
  // same rule as Rust's State::charging(): the mouse says so, or it runs on the cable and has a battery to fill
  const charging = !gone && !!app.dev && (!!app.dev.battery?.charging || (app.dev.cable && !!app.dev.battery && !app.dev.battery_none));
  setVal("bat-val", charging ? (pct == null ? "⚡" : `⚡${pct}%`) : pct == null ? "–" : `${pct}%`);
  const cells = $("bat-cells");
  cells.dataset.level = charging ? "charge" : pct == null ? "none" : pct <= 20 ? "low" : pct <= 40 ? "mid" : "ok";
  $("bat-val").dataset.level = cells.dataset.level; // same colours as the tray icon
  // while charging over the cable the level is unknown: show all cells, animated
  cells.innerHTML = Array.from({ length: 10 }, (_, i) => `<i class="${charging || (pct != null && pct > i * 10) ? "on" : ""}" style="--i:${i}"></i>`).join("");
  // the last known level, not a fresh one: say so, and give no estimate that is based on it
  const old = pct != null && !!app.dev?.battery?.stale;
  cells.classList.toggle("old", old);
  const est = app.battery?.estimate_hours ?? null;
  const cal = est == null && !charging && pct != null ? calibText(app.battery?.calib ?? null) : null;
  const note = $("bat-note");
  note.classList.toggle("old", old);
  note.textContent = charging ? "mengisi daya" : old ? "angka terakhir" : est != null && pct != null ? `${hoursText(est)} lagi` : cal ? "menghitung…" : "";
  const by = !charging && pct != null && app.battery ? chargeBy(app.battery.samples, pct, app.prefs?.low_at[0] ?? 20) : null;
  if (old) $("bat-val").dataset.tip = OLD_LEVEL;
  else delete $("bat-val").dataset.tip;
  if (old) note.dataset.tip = OLD_LEVEL;
  else if (cal) note.dataset.tip = `${cal.line}\n${cal.tip}`; // two lines, each translated on its own
  else if (by) note.dataset.tip = `${by.label}: ${by.when}\n${by.sub}`;
  else delete note.dataset.tip;
}

/** DPI and polling rate. */
function renderNumbers(shown: Settings | null | undefined) {
  const v = shown ? shown.dpi[shown.active_stage - 1] ?? 0 : null; // stage 0 (unknown) → "?"
  setVal("dpi-val", v == null ? "–" : dpiText(v));
  setSensDpi(v || 0, shown ? shown.dpi.slice(0, shown.dpi_count) : []);
  $("dpi-sub").textContent = shown && shown.dpi_count > 1 ? `stage ${stageText(shown)}/${shown.dpi_count}` : "";
  setVal("hz-val", shown ? String(rates()[shown.rate_idx - 1] ?? "?") : "–");
  // what the numbers mean, in the info box
  const hz = shown ? rates()[shown.rate_idx - 1] : null;
  if (v) $("dpi-val").dataset.tip = dpiTip(v);
  else delete $("dpi-val").dataset.tip;
  if (hz) $("hz-val").dataset.tip = hzTip(hz);
  else delete $("hz-val").dataset.tip;
}

export const OLD_LEVEL = "Mouse tidak mengirim angka baterai yang baru.\nIni angka terakhir yang diketahui, jadi isi sebenarnya bisa sudah berubah.";

/** "1600 DPI = ±630 px per 1 cm" (DPI = dots per inch; 1 inch = 2.54 cm). */
const dpiTip = (dpi: number) => `${dpi} DPI = kursor gerak ±${Math.round(dpi / 2.54)} piksel per 1 cm geseran mouse`;

export const hzTip = (hz: number) => `${hz} Hz = melapor ke PC tiap ${(1000 / hz).toLocaleString(numLocale())} ms\nmakin tinggi makin responsif, tapi lebih boros baterai`;
