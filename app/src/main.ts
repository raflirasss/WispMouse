import { brandOf, STABLE } from "./brands";
import { invokeAsking } from "./consent";
import { invoke, listen, win } from "./api";
import { ask } from "./dialog";
import { BUTTON_NAMES, DEFAULT_BUTTONS, actionLabel, actionsFor, setActionCaps, buttonName, remappable, sameButton, unreadable, refused } from "./actions";
import { renderBattery, hoursText, batteryStats, agoText, calibText, chargeBy } from "./battery";
import { numLocale, tr } from "./i18n";
import { initTester, rangeLabel, rangeSeg, RANGE_SECS, renderUsage, setDebounceAdvice, type Range } from "./stats";
import { ONBOARD_SLOT, initAutoclick, renderAutoclick, renderOnboardState, setRunning, showMode } from "./autoclick";
import { initMice, renderMice } from "./mice";
import { userSlots, holdMacro, initMacro, macroDirty, refreshMacroAuto, renderMacro, selectMacroSlot, setMacroDev } from "./macro";
import { initCursor, loadCursors } from "./cursor";
import { holdLight, importLight, initLight, lightDirty, setLightDev } from "./light";
import { setMacroNames } from "./actions";
import { rebaseButtons, rebaseSettings } from "./rebase";
import { wispCover } from "./wisp";
import { initSounds, initUiSettings, paintRange, play, saveUi, slideTick, ui } from "./sound";
import { initSelects } from "./select";
import { initSmoothScroll } from "./smooth";
import { initTooltips } from "./tooltip";
import { initSmoothDetails } from "./details";
import { initUpdate } from "./update";
import { initSens, renderSens, setSensDpi } from "./sens";
import { clearSetSearch, hideSetSearch, initSetSearch } from "./setsearch";
import { initTimePickers } from "./timepick";
import { EXPLAIN } from "./explain";
import { mouseSvg, shapeFor, type Part, type Tag } from "./mouseshape";
import { initReport, type MouseNow, type Try } from "./mousereport";
import { endTour, maybeStartTour, startTour } from "./tour";
import { HID, comboName, isModifier, modsOf, usageOf } from "./keys";

initSounds();
initUiSettings();
initSelects();
initTimePickers();
initSmoothScroll();
initTooltips();
initSmoothDetails();

import {
  DPI_MIN, DPI_STEP, RATES_HZ, type Preset,
  type AppRule, type Caps, type Supported, type BatteryInfo, type Button, type DevState, type Prefs, type Settings, type Snap, type Usage,
  type Extra,
  type ConnectedMouse,
  StoredProfile,
} from "./types";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;

// ---- own title bar: the header drags the window (double click = maximize), buttons top right
const MAX_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="0.5" width="9" height="9" /></svg>';
const RESTORE_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="2.5" width="7" height="7" /><path d="M2.5 2.5V0.5h7v7h-2" /></svg>';
document.querySelector("header.top")!.addEventListener("mousedown", (e) => {
  const ev = e as MouseEvent;
  if (ev.button !== 0 || (ev.target as HTMLElement).closest("button, input, select, a, [role=button]")) return;
  if (ev.detail === 2) win.toggleMaximize();
  else win.drag();
});
$("wisp-bg").innerHTML = wispCover();
$("donate").addEventListener("click", () => invoke("open_donate").catch((e) => say(String(e), "err")));
$("wc-min").addEventListener("click", () => win.minimize());
$("wc-max").addEventListener("click", () => win.toggleMaximize());
$("wc-close").addEventListener("click", () => win.close());
initUpdate((text, kind) => say(text, kind), invoke<Prefs>("get_prefs"));
initSetSearch();
const syncMax = async () => {
  const m = await win.isMaximized();
  $("wc-max").innerHTML = m ? RESTORE_ICON : MAX_ICON;
  $("wc-max").title = m ? "Restore" : "Maximize";
  document.body.classList.toggle("maximized", m);
};
win.onResized(syncMax);
syncMax();
const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

let dev: DevState | null = null;
let prefs: Prefs | null = null;
let battery: BatteryInfo | null = null;
// Edits not yet sent to the mouse. null = showing what the mouse has.
type Edit = { settings: Settings; buttons: Button[]; stored?: StoredProfile };
let draft: Edit | null = null;
/** Onboard profile the draft was made on; Rust refuses to write it into another one. */
let draftProfile: number | null = null;
let busy = false;
let undo: Snap[] = [];

// limits come from the mouse's driver (dev.caps); the Spirit values are only the fallback before any mouse was seen
const caps = (): Caps | null => dev?.caps ?? null;
const rates = () => caps()?.rates_hz ?? RATES_HZ;
/** Limits the driver read for this connection; they win over the static caps. */
const limits = () => dev?.limits ?? null;
const limRanges = () => (limits()?.dpi_ranges?.length ? limits()!.dpi_ranges! : null);
const dpiMin = () => limRanges()?.[0].min ?? caps()?.dpi_min ?? DPI_MIN;
const dpiStep = () => caps()?.dpi_step ?? DPI_STEP;
// firmware: a driver sends max_dpi 0 and an empty model for "unknown", so || and not ??
const maxDpi = () => {
  const lr = limRanges();
  return lr ? lr[lr.length - 1].max : dev?.firmware?.max_dpi || caps()?.dpi_max || 12000;
};
/** A polling rate this connection takes (e.g. over the cable some mice stay at 1000 Hz). */
const rateOk = (hz: number) => limits()?.rates_hz == null || limits()!.rates_hz!.includes(hz);
/** Why a grey polling rate can't be picked now, and what to do about it. */
const rateWhy = (hz: number) =>
  limits()?.rates_need_dongle?.includes(hz) ? (hz > 4000 ? "Colokkan dongle 8K dulu untuk memakai ini" : "Colokkan dongle 4K atau 8K dulu untuk memakai ini")
  : dev?.cable && hz > Math.max(0, ...(limits()?.rates_hz ?? [])) ? "Tidak bisa lewat kabel: pakai dongle 2.4 GHz"
  : "Tidak tersedia di koneksi ini";
/** Fixed debounce values for this mouse: the per-mouse list wins (ATK models without 0). */
const debOpts = () => limits()?.debounce_opts ?? caps()?.debounce_opts ?? [];
/** A long list (Thermaltake Iris: 8..32 ms, Rapoo: 10..16 then every 2 up to 32) is a slider, not cramped buttons:
 *  its [min, max, step]; a value between two listed ones snaps to the nearest (debSnap). */
const debSteps = (): [number, number, number] | null => {
  const o = debOpts();
  if (o.length <= 8) return null;
  const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);
  const step = o.slice(1).reduce((g, v, i) => gcd(g, v - o[i]), 0);
  return step > 0 ? [o[0], o[o.length - 1], step] : null;
};
const debSnap = (v: number) => {
  const o = debOpts();
  return o.length ? o.reduce((a, b) => (Math.abs(b - v) < Math.abs(a - v) ? b : a)) : v;
};
const view = () => draft ?? (dev?.settings && dev.buttons ? { settings: dev.settings, buttons: dev.buttons } : null);
const live = () => !!dev && dev.connected && dev.responding && !dev.official_app;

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

function edit(fn: (d: Edit) => void) {
  const v = view();
  if (!v) return;
  if (!draft) (draft = structuredClone(v)), (draftProfile = dev?.profile ?? null);
  fn(draft);
  render();
}

/** True while apply() is writing: the draft is brought up to date when it is done. */
let sending = false;
type Setup = Pick<DevState, "settings" | "buttons" | "stored">;
/** caps.stages_on_save: DPI stages kept in the mouse's memory. They are edited here, but only "Simpan permanen" writes them. */
const stagesOnSave = () => !!caps()?.stages_on_save && !caps()?.read_only;
/** caps.rate_on_save: so does the polling rate. */
const rateOnSave = () => stagesOnSave() && !!caps()?.rate_on_save;
/** caps.buttons_on_save: buttons, G-Shift and the profile name work the same way. */
const buttonsOnSave = () => !!caps()?.buttons_on_save && !caps()?.read_only && !!dev?.stored;
/** The profile as edited, else as on the mouse. */
const storedView = () => (buttonsOnSave() ? (draft?.stored ?? dev!.stored!) : null);
const editStored = (fn: (s: StoredProfile) => void) => edit((d) => fn((d.stored ??= structuredClone(dev!.stored!))));
/** Button layer shown in the list: 0 = main, 1 = G-Shift. */
let layer = 0;
const layerOn = () => (buttonsOnSave() ? layer : 0);
const setButton = (slot: number, code: Button, at = layerOn()) => (at ? editStored((s) => (s.gshift[slot] = code)) : edit((d) => (d.buttons[slot] = code)));
const MARKS = ["default_stage", "shift_stage"];
/** The part of the settings that only "Simpan permanen" writes. */
const stageList = (s: Settings, n = s.dpi.length) => JSON.stringify([s.dpi_count, s.dpi.slice(0, n), MARKS.map((k) => s.extras?.[k]), rateOnSave() && s.rate_idx]);
/** `s` with the stage list of `own`: what Apply may send. A stage picked while the list is edited goes along with the save. */
function withStagesOf(s: Settings, own: Settings): Settings {
  const extras = { ...s.extras };
  for (const k of MARKS) {
    if (own.extras?.[k] === undefined) delete extras[k];
    else extras[k] = own.extras[k];
  }
  return { ...s, ...(rateOnSave() ? { rate_idx: own.rate_idx } : {}), dpi: [...own.dpi], dpi_count: own.dpi_count, active_stage: s.dpi_count === own.dpi_count ? s.active_stage : own.active_stage, ...(s.extras ? { extras } : {}) };
}
const stagesDirty = () => stagesOnSave() && !!draft && !!dev?.settings && stageList(draft.settings, draft.settings.dpi_count) !== stageList(dev.settings, dev.settings.dpi_count);
/** Something Apply can send (settingsDirty also counts stages that wait for "Simpan permanen"). */
const applyDirty = () => (stagesOnSave() && draft && dev?.settings ? JSON.stringify(withStagesOf(draft.settings, dev.settings)) !== JSON.stringify(withStagesOf(dev.settings, dev.settings)) : settingsDirty());

/** The open edit, moved from what the mouse had to what it has now; null when nothing is left of it.
 * Returns what to tell the user when edits were dropped: the mouse has another stage list now (mixing the two would save
 * one nobody chose), or no profile to save into any more. */
function follow(from: Setup | null): string {
  if (!draft || !dev) return "";
  const now = dev.settings;
  const drop = !!from?.settings && !!now && (stagesOnSave() || from.settings.extras?.default_stage !== undefined)
    && stageList(from.settings) !== stageList(now) && stageList(draft.settings) !== stageList(from.settings);
  const gone = !!from?.stored && !dev.stored;
  const lost = gone && (!!draft.stored || (!!from.buttons && draft.buttons.some((b, i) => !sameButton(b, from.buttons![i]))));
  rebaseDraft(from);
  if (drop && draft) draft.settings = { ...withStagesOf(draft.settings, now), active_stage: now.active_stage };
  if (gone && draft && dev.buttons) draft.buttons = structuredClone(dev.buttons);
  if (from && !!from.stored !== !!dev.stored) draftProfile = dev.profile ?? null; // "Dari PC" on or off, not another profile
  if (!anyDirty()) draft = null;
  return lost ? PROFILE_DROPPED : drop ? STAGES_DROPPED : "";
}
/** What the user changed since `from` stays, everything else becomes what the mouse has now. */
function rebaseDraft(from: Setup | null) {
  if (!draft || !dev) return;
  if (from?.settings && dev.settings) draft.settings = rebaseSettings(draft.settings, from.settings, dev.settings);
  if (from?.buttons && dev.buttons) draft.buttons = rebaseButtons(draft.buttons, from.buttons, dev.buttons);
  const [d, was, now] = [draft.stored, from?.stored, dev.stored];
  if (!now) delete draft.stored;
  else if (d && was)
    draft.stored = {
      rev: now.rev,
      name: d.name === was.name ? now.name : d.name,
      enabled: now.enabled, // only shown
      gshift: rebaseButtons(d.gshift, was.gshift, now.gshift),
    };
  if (!anyDirty()) draft = null;
}
const PROFILE_DROPPED = "Profil di mouse tidak dipakai lagi, jadi editan yang belum disimpan ke mouse dibatalkan.";
const STAGES_DROPPED = "Stage DPI di mouse sudah berubah, jadi editan stage tadi dibatalkan.";
/** New state from the mouse while an edit may be open. */
function take(st: DevState) {
  const from = dev;
  dev = st;
  const dropped = sending ? "" : follow(from);
  if (dropped) say(dropped, "info");
}

function settingsDirty(): boolean {
  if (!draft || !dev?.settings) return false;
  // slots past dpi_count are filler: only the stages in use count
  const used = (s: Settings) => JSON.stringify({ ...s, dpi: s.dpi.slice(0, s.dpi_count) });
  return used(draft.settings) !== used(dev.settings);
}
function buttonsDirty(): boolean {
  if (!draft || !dev?.buttons) return false;
  return draft.buttons.some((b, i) => !sameButton(b, dev!.buttons![i]));
}
/** Changed parts of the mouse's stored profile (all wait for "Simpan permanen"). */
function storedEdits() {
  const [d, now] = [draft?.stored, dev?.stored];
  const on = buttonsOnSave();
  return {
    buttons: on && buttonsDirty(),
    gshift: on && !!d && !!now && d.gshift.some((b, i) => !sameButton(b, now.gshift[i])),
    name: on && !!d && !!now && d.name.trim() !== now.name,
  };
}
const storedDirty = () => Object.values(storedEdits()).some(Boolean);
/** Buttons Apply can send. */
const applyButtonsDirty = () => !buttonsOnSave() && buttonsDirty();
const anyDirty = () => settingsDirty() || buttonsDirty() || storedDirty();
/** Something is waiting for "Simpan permanen". */
const saveDirty = () => stagesDirty() || storedDirty();
/** A macro on a button was changed in the app after it was put in the mouse. */
let macrosNew = false;
const macroOn = (s = Number.NaN) => buttonsOnSave() && [...dev!.buttons!, ...dev!.stored!.gshift].some((b) => b[0] === 0x70 && (Number.isNaN(s) || b[1] === s));
/** Why the edited profile can't be saved yet. */
function storedIssue(): string {
  const p = draft?.stored;
  if (p && [...p.name].some((c) => c.codePointAt(0)! > 0xffff)) return "Nama profil tidak boleh berisi emoji";
  if (buttonsOnSave() && buttonsDirty() && !draft!.buttons.some((b) => sameButton(b, DEFAULT_BUTTONS[0]))) return "Minimal satu tombol harus tetap Klik kiri";
  return "";
}

/** DPI ranges of this mouse; one range from dpi_min to the max when the driver has no per-range steps. */
const dpiRanges = () => {
  const r = limRanges() ?? caps()?.dpi_ranges;
  return r?.length ? r : [{ min: dpiMin(), max: maxDpi(), step: dpiStep() }];
};
/** Step at this DPI (the range it falls in, or the nearest one). */
const stepAt = (d: number) => {
  const rs = dpiRanges();
  return (rs.find((r) => d <= r.max) ?? rs[rs.length - 1]).step;
};

/** A stage the user must fix before Apply: invalid AND not the value the mouse already holds
 * (Synapse / G Hub can leave an off-step DPI; drivers only check stages that changed). */
/** DPI 0 = the driver could not read that stage (KEEP): shown as "?" and sent back as it is, like stage/rate 0. */
const dpiText = (d: number | undefined) => (d && d > 0 ? String(d) : "?");
/** Debounce 255 = the driver could not read it (0 ms is a real value): "?", sent back as it is. */
const DEB_KEEP = 255;
const debText = (ms: number) => (ms === DEB_KEEP ? "?" : String(ms));
const dpiBad = (d: number, i: number) => !dpiValid(d) && d !== dev?.settings?.dpi[i];
const clampDpi = (d: number) => Math.min(maxDpi(), Math.max(dpiMin(), Number.isFinite(d) ? d : dpiMin()));

function dpiValid(d: number) {
  if (!Number.isInteger(d) || d > maxDpi()) return false;
  return dpiRanges().some((r) => d >= r.min && d <= r.max && (d - r.min) % r.step === 0);
}

/** Next valid DPI up or down from d, crossing into the next range at a boundary (arrow keys in the DPI box). */
function stepDpi(d: number, dir: 1 | -1) {
  const v = snapDpi(d);
  if (v !== d) return v;
  const next = snapDpi(d + dir * stepAt(dir > 0 ? d : d - 1));
  if (next !== d) return next;
  // at the top of a range: the next range starts at its own min
  const rs = dpiRanges();
  const r = dir > 0 ? rs.find((x) => x.min > d) : [...rs].reverse().find((x) => x.max < d);
  return r ? snapDpi(dir > 0 ? r.min : r.max) : d;
}

/** Nearest valid DPI: into the closest range, rounded to that range's step. */
function snapDpi(d: number) {
  if (!Number.isFinite(d)) return dpiMin();
  const rs = dpiRanges();
  let best = rs[0].min;
  for (const r of rs) {
    const hi = Math.min(r.max, maxDpi());
    if (hi < r.min) continue;
    const k = Math.min(Math.floor((hi - r.min) / r.step), Math.max(0, Math.round((d - r.min) / r.step)));
    const v = r.min + k * r.step; // stays on the range's own grid, never above the firmware's max
    if (Math.abs(v - d) < Math.abs(best - d)) best = v;
  }
  return best;
}

// ---------------------------------------------------------------- rendering

function renderHeader() {
  const s = dev?.settings;
  const model = dev?.firmware?.model || caps()?.name || "Wispmouse";
  $("model").textContent = tr(model); // tr: names like "ATK (model belum dikenal)" follow the language
  $("model").classList.toggle("long", model.length > 28); // smaller letters, so it fits in two lines
  $("model").title = model; // the full name when it ends in "…"
  $("unk-badge").hidden = !dev?.unknown_model;
  renderMice(dev, busy);
  const link = $("link");
  let state = "off";
  if (dev?.official_app) link.textContent = "app resmi terbuka";
  else if (!dev?.connected) link.textContent = "tidak terhubung";
  else if (dev.caps && !dev.caps.settings) (link.textContent = dev.mode ? `${dev.mode} · terdeteksi` : "terdeteksi"), (state = "on");
  else if (!dev.responding) (link.textContent = dev.mode ? `${dev.mode} · Nyalakan mouse-mu` : "Nyalakan mouse-mu"), (state = "sleep");
  else (link.textContent = dev.mode ?? ""), (state = "on");
  link.dataset.state = state;
  // not connected: the last values are stale, so hide them; asleep: keep them, dimmed
  const gone = !dev?.connected || dev.official_app;
  $("readouts").dataset.state = gone ? "off" : state;

  const pct = gone ? null : dev?.battery?.percent ?? null;
  // same rule as Rust's State::charging(): the mouse says so, or it runs on the cable and has a battery to fill
  const charging = !gone && !!dev && (!!dev.battery?.charging || (dev.cable && !!dev.battery && !dev.battery_none));
  setVal("bat-val", charging ? (pct == null ? "⚡" : `⚡${pct}%`) : pct == null ? "–" : `${pct}%`);
  const cells = $("bat-cells");
  cells.dataset.level = charging ? "charge" : pct == null ? "none" : pct <= 20 ? "low" : pct <= 40 ? "mid" : "ok";
  $("bat-val").dataset.level = cells.dataset.level; // same colours as the tray icon
  // while charging over the cable the level is unknown: show all cells, animated
  cells.innerHTML = Array.from({ length: 10 }, (_, i) => `<i class="${charging || (pct != null && pct > i * 10) ? "on" : ""}" style="--i:${i}"></i>`).join("");
  // the last known level, not a fresh one: say so, and give no estimate that is based on it
  const old = pct != null && !!dev?.battery?.stale;
  cells.classList.toggle("old", old);
  const est = battery?.estimate_hours ?? null;
  const cal = est == null && !charging && pct != null ? calibText(battery?.calib ?? null) : null;
  const note = $("bat-note");
  note.classList.toggle("old", old);
  note.textContent = charging ? "mengisi daya" : old ? "angka terakhir" : est != null && pct != null ? `${hoursText(est)} lagi` : cal ? "menghitung…" : "";
  const by = !charging && pct != null && battery ? chargeBy(battery.samples, pct, prefs?.low_at[0] ?? 20) : null;
  if (old) $("bat-val").dataset.tip = OLD_LEVEL;
  else delete $("bat-val").dataset.tip;
  if (old) note.dataset.tip = OLD_LEVEL;
  else if (cal) note.dataset.tip = `${cal.line}\n${cal.tip}`; // two lines, each translated on its own
  else if (by) note.dataset.tip = `${by.label}: ${by.when}\n${by.sub}`;
  else delete note.dataset.tip;

  const shown = gone ? null : s;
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

const OLD_LEVEL = "Mouse tidak mengirim angka baterai yang baru.\nIni angka terakhir yang diketahui, jadi isi sebenarnya bisa sudah berubah.";

let tourAsked = false;
let lastExtras = "";
let lastErr: string | null = null;
/** The title strip shows `dev.error`, not the answer to something the user did. */
let stateErr = false;
/** Why the connected mouse could not be read last: each try starts without a reason, and the text must not flicker. */
let unreadWhy: string | null = null;
/** Since when the connected mouse is not read. Reading takes a moment; only after that is it "not answering". */
let unreadAt = 0;
const READING_MS = 3000;

/** The setting's name, with its explanation in the info box (dotted underline = there is one). */
const extraName = (x: Extra) => (EXPLAIN[x.key] ? `<span class="tip-hot" data-tip="${esc(EXPLAIN[x.key])}">${esc(x.label)}</span>` : esc(x.label));
/** Labels too long to sit next to each other as buttons. */
const wordy = (x: Extra) => x.options.reduce((n, [, l]) => n + l.length, 0) > 22;
const withUnit = (v: number | string, unit?: string | null) => `${v}${unit ? `${/^[°%]/.test(unit) ? "" : " "}${unit}` : ""}`;
const labelNum = (l: string) => parseFloat(l.replace("−", "-").replace(",", "."));
/** The choices in order of their label when there are many of them, all numbers with one unit (an angle); else null. */
function scaleOf(x?: Extra): [number, string][] | null {
  if (!x || x.options.length <= 20) return null;
  const unit = (l: string) => l.replace(/^[−+-]?[\d.,]+/, "");
  if (x.options.some(([, l]) => Number.isNaN(labelNum(l)) || unit(l) !== unit(x.options[0][1]))) return null;
  return [...x.options].sort((a, b) => labelNum(a[1]) - labelNum(b[1]));
}

function renderBody() {
  const v = view();
  const blocker = $("blocker");
  let msg = "";
  if (!dev) msg = "Memuat…";
  else if (dev.official_app) msg = `App ${caps()?.official_app ?? "SPIRIT"} resmi sedang terbuka. Tutup dulu supaya tidak bentrok, lalu coba lagi.`;
  // the driver's reason (dev.error) wins: e.g. a receiver that is there but answers oddly is not "plug it in"
  // plugged in but not usable: "not connected" would contradict it. The driver's technical part is in the mouse report.
  else if (!dev.connected && dev.error?.startsWith("Mouse terdeteksi")) msg = dev.error.replace(/ \([^)]*(gagal|:).*\)$/, "");
  else if (!dev.connected) msg = dev.error ? `Mouse tidak terhubung: ${dev.error}` : "Mouse tidak terhubung. Colokkan dongle 2.4 GHz atau kabel USB.";
  else if (dev.caps && !dev.caps.settings)
    msg = `${dev.firmware?.model || dev.caps.name} terdeteksi. Pengaturannya belum bisa diubah dari Wispmouse (driver masih dibuat). Statistik, autoclicker software, popup, dan tes double-click tetap jalan.`;
  // connected but settings not readable: say why (dev.error from the driver) instead of "reading…" forever
  else if (!v) {
    if (!unreadAt) (unreadAt = Date.now()), setTimeout(render, READING_MS + 50);
    const late = Date.now() - unreadAt >= READING_MS;
    unreadWhy = dev.error ?? unreadWhy;
    msg = unreadWhy ?? (late && !dev.responding ? "Mouse tidak merespon. Gerakkan mouse untuk membangunkannya, lalu coba lagi." : "Membaca setting…");
  }
  if (v || !dev?.connected) (unreadWhy = null), (unreadAt = 0);
  blocker.hidden = !msg;
  // settings on screen: a driver error (a failed write from the tray, saver, app rule or preset) still shows, once, in the title strip
  const err = dev?.error ?? null;
  if (!msg && err && err !== lastErr) say(err, "err"), (stateErr = true);
  else if (stateErr && (msg || !err)) say(""); // over, or said in the middle of the window
  lastErr = err;
  // detected only: the tabs that work without settings (stats, software autoclicker, battery) stay open
  const detected = !!dev?.connected && !!dev.caps && !dev.caps.settings;
  blocker.dataset.why = dev && !dev.connected && !dev.official_app ? "unplugged" : detected ? "detected" : "";
  $("blocker-msg").textContent = msg;
  $("retry").hidden = !dev || dev.official_app || !dev.connected || (!!dev.caps && !dev.caps.settings);
  renderSupported(!!dev && !dev.connected && !dev.official_app);
  // not while it is only loading or the maker's app is in the way
  $("blocker-report").hidden = !dev || !!dev.official_app || (dev.connected && dev.responding && !dev.error && !detected);
  $("blocker-ask").textContent = detected ? "Ada fitur yang kurang?" : dev?.connected || dev?.error?.startsWith("Mouse terdeteksi") ? "Mouse tidak terbaca?" : "Mouse tidak terdeteksi?";
  // the tour points at live numbers: only with the mouse there (greyed out with a hint otherwise)
  // (no blocker message = connected, answering and settings read; the last settings stay in memory after unplugging)
  const ready = !msg;
  $<HTMLButtonElement>("tour-again").disabled = !ready;
  if (ready) delete $("tour-wrap").dataset.tip;
  else $("tour-wrap").dataset.tip = detected ? "Tur butuh mouse yang setingnya bisa diubah" : "Hubungkan mouse dulu";
  if (!ready) endTour(); // unplugged during the tour: the blocker takes over
  if (!v) return;
  if (!tourAsked && ready) {
    // first run: the short tour, once the mouse is there and its numbers are filled in
    tourAsked = true;
    window.setTimeout(() => maybeStartTour(true, showTab), 700);
  }

  const s = v.settings;
  // while a DPI slider is held, its row must not be rebuilt (that would drop the drag)
  if (dpiDrag == null) {
    // one DPI only (Logitech, Razer): no stage numbers to pick, just the value
    const onSave = stagesOnSave();
    const editable = !!caps()?.stages_editable || onSave;
    const single = s.dpi_count === 1 && !editable;
    $("stage-count").hidden = !editable;
    $("stage-n").textContent = `${s.dpi_count} stage`;
    const dpiLocked = !!caps()?.dpi_readonly && !onSave;
    $<HTMLButtonElement>("stage-less").disabled = s.dpi_count <= 1 || dpiLocked;
    $<HTMLButtonElement>("stage-more").disabled = s.dpi_count >= (caps()?.max_stages ?? 6) || dpiLocked;
    $("stages").classList.toggle("single", single);
    $("dpi-title").textContent = single ? "DPI" : "Stage DPI";
    $("dpi-hint").hidden = single || !!caps()?.read_only;
    // caps.dpi_readonly (unknown ATK Compx model): the sensor, so the DPI code, is unknown; the driver never writes DPI
    const onb = pcMode() != null; // the reason and the way out are in #onb-note
    const away = memoryUnused();
    $("onb-note").hidden = !onb && !away;
    $("to-pc-dpi").hidden = !onb || onSave;
    $("to-memory").hidden = !away;
    $<HTMLButtonElement>("to-memory").disabled = busy || !live();
    const onbText = away
      ? "Mouse sedang diatur dari PC, jadi stage di memorinya tidak dipakai"
      : onSave
      ? "Stage DPI disimpan di memori mouse. Ubah angkanya, lalu tekan Simpan permanen."
      : 'Stage ini tersimpan di profil mouse. Klik nomor untuk pindah stage. Untuk mengubah angka DPI, pilih Mode profil "Dari PC".';
    if ($("onb-text").dataset.for !== onbText) $("onb-text").textContent = $("onb-text").dataset.for = onbText;
    const lockWhy = onb ? "Angka stage ini tersimpan di profil mouse" : "DPI belum bisa diubah untuk model ini (sensornya belum dikenal)";
    $("dpi-hint").textContent = dpiLocked && !onb ? "klik nomor untuk menjadikan aktif · DPI belum bisa diubah untuk model ini (sensornya belum dikenal)" : "klik nomor untuk menjadikan aktif";
    const lockAttr = dpiLocked ? ` disabled title="${lockWhy}"` : "";
    $("stages").innerHTML = s.dpi
      .slice(0, s.dpi_count)
      .map((d, i) => {
        const active = !single && s.active_stage === i + 1;
        return `<li class="${active ? "active" : ""}">
          ${single ? "" : `<button class="num" data-stage="${i + 1}" title="Jadikan stage aktif">${String(i + 1).padStart(2, "0")}</button>`}
          <input type="number" data-dpi="${i}" value="${d > 0 ? d : ""}" placeholder="?" aria-label="DPI stage ${i + 1}" title="${dpiLocked ? lockWhy : d > 0 ? "" : "DPI stage ini tidak terbaca; dibiarkan seperti di mouse"}" min="${dpiMin()}" max="${maxDpi()}" step="any" class="${dpiBad(d, i) ? "bad" : ""}"${dpiLocked ? " disabled" : ""} />
          <input type="range" class="dpi-range" data-dpi-range="${i}" min="0" max="1000" value="${dpiToPos(clampDpi(d))}" aria-label="DPI stage ${i + 1}"${lockAttr} />
        </li>`;
      })
      .join("");
    $("stages").querySelectorAll<HTMLInputElement>(".dpi-range").forEach(paintRange);
  }

  $("rate").innerHTML = rates().map((hz, i) =>
    rateOk(hz)
      ? `<button data-rate="${i + 1}" data-tip="${hzTip(hz)}" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`
      : `<button disabled title="${rateWhy(hz)}" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`,
  ).join("");

  // debounce: fixed values as a button row when the driver lists them, otherwise the free slider
  const steps = debSteps();
  const opts = steps ? [] : debOpts();
  $("deb-free").hidden = opts.length > 0;
  const debMin = steps?.[0] ?? 0;
  const debMax = steps?.[1] ?? (caps()?.debounce_max || 20);
  const dr = $<HTMLInputElement>("debounce");
  if (dr.min !== String(debMin) || dr.max !== String(debMax)) {
    dr.min = String(debMin);
    dr.max = String(debMax);
    dr.step = String(steps?.[2] ?? 1);
    $("deb-min").textContent = `${debMin} ms · lebih responsif`;
    $("deb-max").textContent = `${debMax} ms · anti double-click`;
  }
  $("deb-opts").innerHTML = opts
    .map((ms) => `<button data-deb="${ms}" class="${s.debounce_ms === ms ? "on" : ""}">${ms}</button>`)
    .join("");
  const deb = $<HTMLInputElement>("debounce");
  if (document.activeElement !== deb) deb.value = String(s.debounce_ms === DEB_KEEP ? 0 : s.debounce_ms);
  paintRange(deb);
  $("deb-out").textContent = `${debText(s.debounce_ms)} ms`;

  const pn = caps()?.profiles ?? 0;
  $("profile").innerHTML = Array.from({ length: pn }, (_, i) => `<button data-profile="${i + 1}" class="${dev?.profile === i + 1 ? "on" : ""}" aria-label="Profil ${i + 1}"${buttonsOnSave() && dev!.stored!.enabled[i] === false ? ' disabled title="Profil ini nonaktif di mouse, jadi tidak bisa dipilih"' : ""}>${i + 1}</button>`).join("");
  renderStored(pn);
  const hint = caps()?.profiles_buttons_only
    ? "tersimpan di mouse; tiap profil punya fungsi tombol sendiri, DPI dan setting lain sama di semua profil"
    : caps()?.lighting ? "tersimpan di mouse; tiap profil punya setting, tombol, dan lampu sendiri" : "tersimpan di mouse; tiap profil punya setting dan tombol sendiri";
  const hintEl = document.querySelector<HTMLElement>('[data-hint="profile"]')!; // no id: shown as a tooltip of its title
  if (hintEl.dataset.for !== hint) hintEl.textContent = hintEl.dataset.for = hint;
  // stages kept in the mouse stay: there only the polling rate can go back
  $("volatile-note").hidden = !caps()?.settings_volatile || memoryMouse();
  $("rate-volatile").hidden = !caps()?.settings_volatile || !memoryMouse() || rateOnSave();
  $("rate-memory").hidden = !rateOnSave();
  // caps.read_only: the driver refuses every write, so nothing on the Mouse tab may look editable
  const readOnly = !!caps()?.read_only;
  $("ro-note").hidden = !readOnly;
  $("stages").inert = readOnly;
  document.querySelector<HTMLElement>('.page[data-page="mouse"] .panel.side')!.inert = readOnly;
  document.querySelector<HTMLElement>('.page[data-page="buttons"]')!.inert = readOnly;
  $("unk-note").hidden = !dev?.unknown_model;
  const unkText = readOnly
    ? "Wispmouse mengenali jenisnya, tapi model ini baru bisa dibaca. Kirim laporan mouse ke kami supaya didukung penuh."
    : caps()?.dpi_readonly
    ? "Wispmouse mengenali jenisnya, jadi polling, debounce dan stage aktif bisa diatur. DPI, tombol, macro dan lampu belum. Kirim laporan mouse ke kami supaya didukung penuh."
    : "Wispmouse mengenali jenisnya, jadi pengaturan dasar (DPI, polling, LOD, debounce) bisa dipakai. Tombol, macro dan lampu belum tampil. Kirim laporan mouse ke kami supaya didukung penuh.";
  if ($("unk-text").dataset.for !== unkText) $("unk-text").textContent = $("unk-text").dataset.for = unkText;
  $("profile-out").textContent = pn && !dev?.profile ? "?" : "";

  $("scroll").innerHTML = [
    ["0", "Normal", !s.scroll_reversed],
    ["1", "Terbalik", s.scroll_reversed],
  ]
    .map(([val, label, on]) => `<button data-scroll="${val}" class="${on ? "on" : ""}">${label}</button>`)
    .join("");

  // mouse-specific settings from the driver (LOD, motion sync, sleep, ...): one row of choices each
  const exHtml = shownExtras()
    // the default and shift stage: only the stages there are
    .map((x) => (stagesOnSave() && MARKS.includes(x.key) ? { ...x, options: x.options.filter(([v]) => v <= s.dpi_count) } : x))
    .map((x) => {
      const cur = s.extras?.[x.key];
      const k = x.kind;
      if (k?.type === "slider") {
        const v = cur ?? k.min;
        return `<div class="extra slider"><span>${extraName(x)}</span><input type="range" class="ex-range" data-extra-rng="${esc(x.key)}" min="${k.min}" max="${k.max}" step="${k.step}" value="${v}" aria-label="${esc(x.label)}" /><output data-extra-out="${esc(x.key)}">${cur === undefined ? "?" : esc(withUnit(v, k.unit))}</output></div>`;
      }
      const steps = scaleOf(x);
      if (steps) {
        // many values in a row (an angle): a slider over them
        const at = steps.findIndex(([val]) => val === cur);
        const zero = Math.max(0, steps.findIndex(([, l]) => labelNum(l) === 0));
        return `<div class="extra slider"><span>${extraName(x)}</span><input type="range" class="ex-range" data-extra-opt="${esc(x.key)}" min="0" max="${steps.length - 1}" step="1" value="${at < 0 ? zero : at}" aria-label="${esc(x.label)}" /><output data-extra-out="${esc(x.key)}">${at < 0 ? "?" : esc(steps[at][1])}</output></div>`;
      }
      // short lists as a button row, long ones (sleep timers) as a dropdown
      const ctl =
        x.options.length > 5 || wordy(x)
          ? `<select data-extra-sel="${esc(x.key)}">${cur === undefined ? "<option selected disabled>?</option>" : ""}${x.options
              .map(([val, label]) => `<option value="${val}"${cur === val ? " selected" : ""}>${esc(label)}</option>`)
              .join("")}</select>`
          : `<div class="seg">${x.options
              .map(([val, label]) => `<button data-extra="${esc(x.key)}" data-val="${val}" class="${cur === val ? "on" : ""}">${esc(label)}</button>`)
              .join("")}</div>`;
      // not readable from the mouse: "?" and nothing is sent for it until the user picks
      const unk = cur === undefined && x.options.length <= 5 && !wordy(x) ? ' <i class="unk" title="Tidak terbaca dari mouse; dibiarkan sampai kamu memilih">?</i>' : "";
      return `<div class="extra"><span>${extraName(x)}${unk}</span>${ctl}</div>`;
    })
    .join("");
  // rebuild only on a real change: a state event (battery poll) must not swap out an open dropdown or a held slider
  if (exHtml !== lastExtras) {
    lastExtras = exHtml;
    $("extras").innerHTML = exHtml;
    $("extras").querySelectorAll<HTMLInputElement>(".ex-range").forEach(paintRange);
  }

  // listed front side button first: 3 = Depan (forward), 4 = Belakang (back), as numbered on the drawing
  // driver labels per button slot (button_labels[i] is v.buttons[i]; "" = the mouse has no such button); none = Spirit's
  const own = caps()?.button_labels ?? [];
  const names = own.length ? own : BUTTON_NAMES;
  const slots = remappable(caps(), limits()).filter((i) => names[i]);
  const shown = layerOn() ? storedView()!.gshift : v.buttons;
  $("layer-row").hidden = $("layer-note").hidden = !buttonsOnSave();
  if (buttonsOnSave()) {
    document.querySelectorAll<HTMLElement>("#layer button").forEach((b) => b.classList.toggle("on", Number(b.dataset.layer) === layer));
    const hasShift = v.buttons.some((b) => sameButton(b, G_SHIFT));
    const text = !layer ? "Perubahan tombol masuk ke mouse setelah Simpan permanen" : hasShift ? "Fungsi ini berlaku selama tombol G-Shift ditahan" : "Belum ada tombol G-Shift. Pasang fungsi G-Shift ke satu tombol di lapis Utama.";
    if ($("layer-note").dataset.for !== text) $("layer-note").textContent = $("layer-note").dataset.for = text;
  }
  $("buttons").innerHTML = slots
    .map((i, n) => {
      const b = shown[i];
      // short names here: the drawing next to the list shows which ones sit on the side
      const what = unreadable(b) ? "Fungsi tombol ini tidak bisa dibaca; dibiarkan seperti di mouse sampai kamu memilih yang lain" : actionLabel(b);
      const short = own.length ? own[i] : ["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "DPI"][i] ?? names[i];
      const name = `<span class="bname" title="${esc(names[i])}"><i class="tag">${n + 1}</i>${esc(short)}</span>`;
      return `<li data-slot="${i}">${name}<button class="bsel" data-btn="${i}" title="${esc(what)}"><span>${esc(actionLabel(b))}</span><i>▾</i></button></li>`;
    })
    .join("");

  const locked = v.buttons.map((b, i) => [i, b] as const).filter(([i]) => !slots.includes(i) && names[i] && !(i > 5 && caps()?.button_actions?.length)); // there the wheel slots are only filler
  drawMouse(names, slots, own.length > 0);
  $("pc-note").hidden = !caps()?.buttons_on_pc; // kept by the app, not in the mouse
  const lockedEl = $("locked");
  lockedEl.hidden = !locked.length;
  lockedEl.textContent = `Terkunci: ${locked.map(([i]) => names[i]).join(" · ")}`;
  lockedEl.title = locked.map(([i, b]) => `${names[i]}: ${actionLabel(b)}`).join("\n");
}

/** Profile name (caps.buttons_on_save). */
function renderStored(pn: number) {
  const p = storedView();
  $("stored-rows").hidden = !p;
  $("profile").hidden = !!p && pn < 2;
  if (!p) return;
  const name = $<HTMLInputElement>("profile-name");
  if (document.activeElement !== name) name.value = p.name;
  name.classList.toggle("bad", /nama/i.test(storedIssue()));
}
const G_SHIFT: Button = [0xc0, 0x90, 0x0b, 0];

/** The drawing: which part each button slot is (by slot, or by its label when the driver names the buttons itself).
 *  A button without a place here is only in the list. */
const PARTS: [part: Part, slot: number, label: RegExp][] = [
  ["left", 0, /^(klik )?kiri$/i],
  ["right", 1, /^(klik )?kanan$/i],
  ["middle", 2, /tengah/i],
  ["front", 4, /depan|forward/i],
  ["back", 3, /belakang|^back/i],
  ["dpi", 5, /dpi/i],
  ["paddle", -1, /paddle/i],
  ["up", 6, /scroll atas/i],
  ["down", 7, /scroll bawah/i],
];
let drawn = "";
function drawMouse(names: string[], slots: number[], own: boolean) {
  const c = caps();
  const key = JSON.stringify([c?.id, dev?.firmware?.model, names, slots]);
  if (key === drawn) return; // unchanged: keep the hover highlight
  drawn = key;
  const slotOf = partSlots(names, own);
  const tags: Tag[] = Object.entries(slotOf).filter(([, at]) => slots.includes(at)).map(([part, at]) => ({ part: part as Part, slot: at, n: slots.indexOf(at) + 1 }));
  const name = (c?.name ?? "").toUpperCase();
  $("mouse-svg").innerHTML = mouseSvg(shapeNow(), slotOf, tags, name.length <= 10 ? esc(name) : "");
}
function partSlots(names: string[], own: boolean) {
  const out: Partial<Record<Part, number>> = {};
  for (const [part, slot, label] of PARTS) {
    const at = own ? names.findIndex((n) => label.test(n)) : names[slot] ? slot : -1;
    if (at >= 0) out[part] = at;
  }
  return out;
}
const shapeNow = (c = caps()) => shapeFor([dev?.firmware?.model, c?.models?.length === 1 ? c.models[0] : null, c?.name]);

/** What Windows hears of a button with this function (the names Rust uses in "mouse-press"); "dpi" goes to the driver. */
const SENDS: [RegExp, string][] = [
  [/^klik kiri$/i, "left"], [/^klik kanan$/i, "right"], [/^klik tengah$/i, "middle"], [/^back$/i, "back"], [/^forward$/i, "forward"],
  [/^scroll atas$/i, "up"], [/^scroll bawah$/i, "down"], [/dpi/i, "dpi"],
];
const USUAL: Try[] = [
  { part: "right", sends: "right" }, { part: "middle", sends: "middle" }, { part: "up", sends: "up" }, { part: "down", sends: "down" },
  { part: "front", sends: "forward" }, { part: "back", sends: "back" }, { part: "dpi", sends: "dpi" },
];
/** For the report guide: the drawing, the buttons to try and what can be wrong. A mouse that is not known gets the usual
 *  buttons; the user can say that one is not there. */
function mouseNow(): MouseNow {
  const c = dev?.connected ? caps() : null;
  const shape = shapeNow(c);
  const own = c?.button_labels ?? [];
  const at = c?.buttons ? partSlots(own.length ? own : BUTTON_NAMES, own.length > 0) : null;
  const tries = USUAL.filter((t) => (!at || at[t.part] != null || ["right", "middle", "up", "down"].includes(t.part)) && !(t.part === "dpi" && shape.dpi === "none")).map((t) => {
    const b = at?.[t.part] != null ? dev?.buttons?.[at[t.part]!] : null;
    // the wheel of some mice is only filler in the list
    if (!b || unreadable(b) || ((t.part === "up" || t.part === "down") && b.every((x) => !x))) return t;
    return { part: t.part, sends: SENDS.find(([re]) => re.test(actionLabel(b)))?.[1] ?? null };
  });
  const has = (tab: string) => !!document.querySelector(`.nav button[data-tab="${tab}"]:not(.cap-off)`);
  const problems = !live() || !c?.settings || !dev?.settings ? [] : [
    { name: "DPI", tab: "mouse" },
    ...(c.rates_hz?.length ? [{ name: "Polling rate", tab: "mouse" }] : []),
    ...(has("buttons") ? [{ name: "Tombol", tab: "buttons" }] : []),
    ...(has("light") ? [{ name: "Lampu", tab: "light" }] : []),
    ...(has("battery") ? [{ name: "Baterai", tab: "battery" }] : []),
    { name: "Lainnya", tab: "" },
  ];
  return { shape, tries, problems, state: dev };
}

function renderFooter() {
  const onSave = stagesOnSave();
  const dirty = applyDirty() || applyButtonsDirty();
  const badDpi = !!draft && draft.settings.dpi.slice(0, draft.settings.dpi_count).some((d, i) => dpiBad(d, i) || (onSave && d === 0));
  const anyBad = badDpi && !onSave; // Apply does not send those stages
  $<HTMLButtonElement>("apply").disabled = !dirty || anyBad || busy || !live();
  $<HTMLButtonElement>("revert").disabled = !draft || busy;
  const u = $<HTMLButtonElement>("undo");
  const lastIssue = undo.length ? snapIssue(undo[0]) : null;
  u.disabled = !undo.length || busy || !live() || !dev?.caps?.settings || !dev.settings || !!lastIssue;
  u.title = !undo.length
    ? "Belum ada perubahan untuk diurungkan"
    : lastIssue
      ? `Perubahan terakhir tidak bisa dikembalikan di mouse ini: ${lastIssue}`
      : `Kembalikan ke: ${snapText(undo[0])} (${timeText(undo[0].t)})`;
  // only on a mouse whose driver offers it; what is on the mouse now, so unapplied edits must go first
  const perm = $<HTMLButtonElement>("save-perm");
  perm.hidden = !caps()?.save_permanent;
  if (onSave) {
    const staged = saveDirty();
    const again = !staged && macroOn(); // a macro changed in the app: the same buttons, another content
    const issue = badDpi ? "Ada angka DPI yang tidak didukung mouse ini" : storedIssue();
    const own = buttonsOnSave();
    // the active stage goes along with the save, anything else has to be applied first
    const others = dirty && !!draft && !!dev?.settings && (applyButtonsDirty() || JSON.stringify({ ...withStagesOf(draft.settings, dev.settings), active_stage: 0 }) !== JSON.stringify({ ...withStagesOf(dev.settings, dev.settings), active_stage: 0 }));
    perm.disabled = busy || !live() || !(staged || again) || others || !!issue;
    perm.title = others
      ? "Terapkan dulu perubahan lain, lalu simpan permanen"
      : issue || (again ? "Tulis ulang macro di tombol kalau isinya berubah" : !staged ? (rateOnSave() ? "Ubah polling, stage, tombol atau profil dulu, lalu simpan di sini" : own ? "Ubah stage, tombol atau profil dulu, lalu simpan di sini" : "Ubah stage DPI dulu, lalu simpan di sini") : own ? "Tulis perubahan ini ke memori mouse" : "Tulis stage DPI ini ke memori mouse");
  } else {
    perm.disabled = busy || !live() || dirty;
    perm.title = dirty ? "Terapkan dulu perubahannya, lalu simpan permanen" : "Simpan setting yang sekarang ada di mouse supaya tetap ada setelah mouse dimatikan";
  }
  perm.classList.toggle("ready", onSave && !perm.disabled && (saveDirty() || macrosNew));
  $<HTMLButtonElement>("export").disabled = busy || !dev?.settings;
  $<HTMLButtonElement>("import").disabled = busy || !live() || !dev?.caps?.settings || !!dev.caps.read_only || !view();
  // nothing to apply on a mouse that is only detected
  $<HTMLInputElement>("auto-apply").disabled = !!dev?.caps && (!dev.caps.settings || !!dev.caps.read_only);
  document.body.classList.toggle("dirty", dirty);
  document.body.classList.toggle("busy", busy);
  document.body.classList.toggle("auto-apply", ui.autoApply);
  $<HTMLInputElement>("auto-apply").checked = ui.autoApply;
  document.querySelectorAll<HTMLInputElement>(".auto-toggle").forEach((x) => (x.checked = ui.autoApply));
  // auto apply: send a short moment after the last change (so typing a DPI or dragging the slider sends once)
  clearTimeout(autoTimer);
  // a draft the mouse rejected is not re-sent on its own (that would loop); the next edit or a manual Apply tries again
  if (ui.autoApply && !switching && dirty && !anyBad && !busy && live() && dpiDrag == null && JSON.stringify(draft) !== failedDraft)
    autoTimer = window.setTimeout(apply, 700);
}
let autoTimer = 0;
/** JSON of the last draft whose apply failed */
let failedDraft = "";
/** a profile switch is waiting for an answer: auto apply pauses */
let switching = false;

function renderPresets() {
  if (!prefs) return;
  const can = writable();
  $("presets").innerHTML =
    prefs.presets
      .map((p) => {
        const s = p.settings;
        const has = shownParts();
        const chips = [
          `<i class="strong">${dpiText(s.dpi[s.active_stage - 1])} DPI</i>`,
          has.rates ? `<i${storedHz(p) && !rates().includes(storedHz(p)!) ? ' title="Tidak ada di mouse ini, jadi polling-nya tidak diubah"' : ""}>${storedHz(p) ?? "?"} Hz</i>` : "",
          has.stages ? `<i>stage ${stageText(s)}</i>` : "",
          has.debounce ? `<i>debounce ${debText(s.debounce_ms)} ms</i>` : "",
          has.scroll && s.scroll_reversed ? `<i>scroll terbalik</i>` : "",
          // buttons that differ from the factory layout
          ...remappable(caps(), limits()).filter((i) => caps()?.buttons !== false && !caps()?.buttons_on_save && !otherMouse(p.driver) && !!p.buttons[i] && !unreadable(p.buttons[i]) && !sameButton(p.buttons[i], DEFAULT_BUTTONS[i])).map(
            (i) => `<i class="good">${buttonName(caps(), i)} → ${actionLabel(p.buttons[i])}</i>`,
          ),
          p.light && caps()?.lighting && !otherMouse(p.driver) ? `<i class="good">Lampu</i>` : "",
        ].join("");
        const used = prefs!.rules.filter((r) => r.preset === p.name).length;
        const issue = fitIssue(p);
        const other = otherMouse(p.driver) ? `<small class="other"> · dari mouse lain</small>` : "";
        return `<li class="preset"><div class="pinfo"><span class="pname">${esc(p.name)}${used ? `<small> · dipakai ${used} aplikasi</small>` : ""}${other}</span><span class="chips">${chips}</span></div>
          <span class="tour-wrap" ${issue ? `data-tip="Tidak bisa dipasang: ${esc(issue)}"` : ""}><button data-preset-apply="${esc(p.name)}" ${can && !issue ? "" : "disabled"}>Pasang</button></span>
          <button data-preset-del="${esc(p.name)}" class="ghost" title="Hapus">✕</button></li>`;
      })
      .join("") || `<li class="empty">Belum ada preset.</li>`;
  $<HTMLButtonElement>("preset-save").disabled = !dev?.settings || busy;

  const opts = (sel: string) =>
    prefs!.presets.map((p) => `<option ${p.name === sel ? "selected" : ""}>${esc(p.name)}</option>`).join("");
  $("rules").innerHTML =
    prefs.rules
      .map(
        (r, i) => `<li><span class="pname mono">${esc(r.exe)}</span><span class="psum">→</span>
          <select data-rule-preset="${i}">${prefs!.presets.some((p) => p.name === r.preset) ? "" : `<option selected disabled>pilih preset</option>`}${opts(r.preset)}</select>
          <button data-rule-del="${i}" class="ghost" title="Hapus">✕</button></li>`,
      )
      .join("") || `<li class="empty">Belum ada aplikasi. ${prefs.presets.length ? "" : "Buat preset dulu di atas."}</li>`;
  $<HTMLButtonElement>("rule-add").disabled = !prefs.presets.length;
}

const timeText = (t: number) =>
  new Date(t * 1000).toLocaleString("id-ID", { weekday: "short", hour: "2-digit", minute: "2-digit" });

/** Why stored settings (preset, history) cannot go to the connected mouse; null = they fit.
 * Same rules as driver::check_settings: the stage count must match, values inside this mouse's limits. */
// Mirror of Rust watch.rs fit_issue (tray presets, app rules and undo use that one): keep both in step.
function fitIssue(p: Stored): string | null {
  const { settings: s, driver } = p;
  const cur = dev?.settings;
  const c = caps();
  if (!cur || !c) return null;
  if (c.read_only) return "mouse ini hanya bisa dibaca"; // presets and undo: the driver refuses every write
  // 0 (DPI, rate, stage) / 255 (debounce) = "unknown, leave as is": fine on the same model; from another model only
  // when this mouse is unknown in that slot too
  const other = otherMouse(driver);
  // caps.dpi_readonly: the mouse keeps its own DPI and stage count (watch::fit_to_mouse), so only the active stage counts
  // a one-DPI Logitech preset that also switches to "Dari PC" keeps its own DPI (to_pc in watch.rs)
  const toPc = driver === "logitech" && !other && !!c.dpi_readonly && s.dpi_count === 1 && s.dpi[0] !== 0 && s.extras?.profile_mode === 2 && cur.extras?.profile_mode === 1;
  if (toPc) {
    if (s.dpi[0] !== cur.dpi[0] && !dpiValid(s.dpi[0])) return `DPI ${s.dpi[0]} tidak didukung mouse ini`;
  } else if (c.dpi_readonly) {
    if (s.active_stage > cur.dpi_count) return "stage aktifnya tidak ada di mouse ini";
  } else {
    // a multi-stage preset on a single-DPI mouse: its active stage's DPI goes into the one slot
    const single = cur.dpi_count === 1 && s.dpi_count !== 1 && !takesStages(s.dpi_count);
    if (s.dpi_count !== cur.dpi_count && !single && !takesStages(s.dpi_count)) return `dibuat untuk mouse dengan ${s.dpi_count} stage DPI, mouse ini ${cur.dpi_count}`;
    if (s.active_stage > s.dpi_count || (other && s.active_stage < 1 && cur.active_stage >= 1)) return "stage aktifnya tidak ada di mouse ini";
    const slots: [number, number][] = single
      ? s.active_stage < 1 ? [] : [[s.dpi[s.active_stage - 1], cur.dpi[0]]]
      : s.dpi.slice(0, s.dpi_count).map((d, i) => [d, cur.dpi[i]]);
    for (const [d, has] of slots) {
      if (d === 0 && other && has !== 0) return "ada DPI stage yang tidak terbaca di mouse asalnya";
      if (d !== 0 && d !== has && !dpiValid(d)) return `DPI ${d} tidak didukung mouse ini`;
    }
  }
  // a rate this mouse does not have is no problem, it keeps its own
  const hz = storedHz(p);
  if (c.rates_hz.length && ((!other && !p.own_rate && s.rate_idx > c.rates_hz.length) || (hz && c.rates_hz.includes(hz) && !rateOk(hz))))
    return "polling rate-nya tidak didukung mouse ini";
  if (c.debounce_max === 0) return null; // no debounce control on this mouse: the stored value is not used
  // from a model without debounce: this mouse keeps its own (unknown model: Rust decides and says why)
  if (other && fromMouse(driver)?.debounce !== true) return null;
  if (s.debounce_ms === DEB_KEEP) return null; // "keep what the mouse has", on any mouse (as fit_to_mouse)
  const opts = debOpts();
  if (s.debounce_ms !== cur.debounce_ms && (s.debounce_ms > c.debounce_max || (opts.length > 0 && !opts.includes(s.debounce_ms))))
    return `debounce ${s.debounce_ms} ms tidak didukung mouse ini`;
  return null;
}
type Stored = Pick<Preset, "settings" | "driver" | "rate_hz" | "own_rate">;
/** Polling rate of a stored setup; null = unknown. Never read another model's index in this mouse's list. */
function storedHz(p: Stored): number | null {
  const here = otherMouse(p.driver) ? null : rates()[p.settings.rate_idx - 1];
  return (p.own_rate ? p.rate_hz ?? here : here ?? p.rate_hz) ?? null;
}
/** Logitech on its onboard profile: the stages are shown but only "Dari PC" takes a DPI. That option's value, else null. */
const pcMode = () => {
  const c = caps();
  return (c?.dpi_readonly && !c.read_only && c.extras.find((x) => x.key === "profile_mode")?.options.find(([, l]) => l === "Dari PC")?.[0]) || null;
};
/** From the DPI card: switch to "Dari PC" at once; with other unapplied edits only add it, the user applies them all. */
/** The Logitechs whose memory Wispmouse can write (BOARDS in logitech.rs). In "Dari PC" their caps no longer say so, only the name does. */
const MEMORY_MODELS = ["PRO X Superlight", "G PRO Wireless", "G703"];
const memoryUnused = () => {
  const c = caps();
  return c?.id === "logitech" && !c.read_only && !c.stages_on_save && !dev?.unknown_model && MEMORY_MODELS.includes(dev?.firmware?.model ?? "") && dev?.settings?.extras?.profile_mode === 2;
};
/** Its DPI is set in the mouse's memory only: no "Mode profil" to choose. */
const memoryMouse = () => stagesOnSave() || memoryUnused();
// a PAW3955 Master or a Viper V3 Pro without a readable value for a setting does not have it (older firmware, no receiver
// over the cable): the driver refuses it, and ATK HUB hides it too
const READ_OR_NONE = ["atk-3955", "razer-viper-v3"];
/** The two heights of the lift-off mode "Asimetris"; in the other modes they do nothing. */
const HEIGHTS = ["lift_off", "landing"];
const shownExtras = () =>
  (caps()?.extras ?? []).filter((x) => {
    if (HEIGHTS.includes(x.key)) return view()?.settings.extras?.lod === 4;
    if (x.key === "profile_mode" && memoryMouse()) return false;
    return !(READ_OR_NONE.includes(caps()!.id) && dev?.settings && dev.settings.extras?.[x.key] === undefined);
  });
/** Back to the mouse's own memory at once, with the other open edits; a DPI typed for "Dari PC" has no place there. */
function toMemory() {
  if (!memoryUnused() || busy || !live()) return;
  edit((d) => (d.settings = { ...withStagesOf(d.settings, dev!.settings!), extras: { ...d.settings.extras, profile_mode: 1 } }));
  apply();
}
function toPcDpi() {
  const mode = pcMode();
  if (mode == null || busy || !live()) return;
  const others = anyDirty();
  edit((d) => (d.settings.extras = { ...d.settings.extras, profile_mode: mode }));
  if (others) say("Mode profil \"Dari PC\" dipilih. Tekan Terapkan untuk memakainya.", "info");
  else apply();
}
/** The user may set this mouse to so many DPI stages. */
const takesStages = (n: number) => !!caps()?.stages_editable && n >= 1 && n <= (caps()?.max_stages ?? 0);
/** Saved on another mouse model (shown as a note; Rust keeps this mouse's extras and buttons). */
const otherMouse = (driver?: string) => !!caps() && (driver || "spirit") !== caps()!.id;

// 0 = the mouse is on a stage the window cannot show (e.g. stage 7 of 8): the driver keeps it as it is
function stageText(s: Settings) {
  return s.active_stage >= 1 ? String(s.active_stage) : "?";
}

/** Which parts of stored settings mean something on the connected mouse (preset chips, history text). */
function shownParts() {
  const c = caps();
  return {
    rates: !c || c.rates_hz.length > 0,
    stages: (dev?.settings?.dpi_count ?? 2) > 1,
    debounce: !c || c.debounce_max > 0,
    scroll: !c || c.scroll_reverse,
  };
}

function snapText(s: Snap) {
  const st = s.settings;
  const has = shownParts();
  let text = [
    `${dpiText(st.dpi[st.active_stage - 1])} DPI`,
    has.rates ? `${storedHz(s) ?? "?"} Hz` : "",
    has.stages ? `stage ${stageText(st)}` : "",
    has.debounce ? `debounce ${debText(st.debounce_ms)} ms` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  if (dev?.buttons && !caps()?.buttons_on_save && !otherMouse(s.driver) && s.buttons.some((b, i) => !unreadable(b) && !sameButton(b, dev!.buttons![i]))) text += " · tombol beda";
  if (s.light && dev?.light && !caps()?.light_on_save && !otherMouse(s.driver) && JSON.stringify(s.light) !== JSON.stringify(dev.light)) text += " · lampu beda";
  return text;
}

/** Settings can be written to the connected mouse right now (not detected-only, settings read). */
const writable = () => live() && !busy && !!dev?.caps?.settings && !!dev?.settings;

/** Why a history entry can't go back on this mouse; each onboard profile keeps its own values. */
const snapIssue = (s: Snap) =>
  fitIssue(s) ?? (s.profile && !otherMouse(s.driver) && s.profile !== dev?.profile ? `setting ini dari profil ${s.profile}, pindah ke profil itu dulu` : null);

function renderUndo() {
  const can = writable();
  $("undo-list").innerHTML =
    undo
      .map(
        (s, i) => {
          const issue = snapIssue(s);
          const other = otherMouse(s.driver) ? " · mouse lain" : s.profile ? ` · profil ${s.profile}` : "";
          return `<li><span class="pname mono">${timeText(s.t)}</span><span class="psum" title="${snapText(s)}${other}">${snapText(s)}${other}</span>
          <span class="tour-wrap" ${issue ? `data-tip="Tidak bisa dipulihkan: ${esc(issue)}"` : ""}><button data-undo="${i}" ${can && !issue ? "" : "disabled"}>Pulihkan</button></span><span></span></li>`;
        },
      )
      .join("") || `<li class="empty">Belum ada perubahan. Setiap kali setting mouse diubah, setting sebelumnya dicatat di sini.</li>`;
  $<HTMLButtonElement>("undo-clear").disabled = !undo.length;
  if (prefs) $<HTMLSelectElement>("undo-keep").value = String(prefs.undo_keep ?? 30);
}

// Settings history: how many to keep (older ones are dropped by the app) and "clear all"
$("undo-keep").addEventListener("change", async (e) => {
  const keep = Number((e.target as HTMLSelectElement).value);
  undo = await invoke<Snap[]>("set_undo_keep", { keep });
  if (prefs) prefs.undo_keep = keep;
  renderUndo();
  renderFooter();
});
$("undo-clear").addEventListener("click", async () => {
  if (!undo.length) return;
  const ok = await ask("Setting mouse sekarang tidak berubah, tapi setting lama tidak bisa dipulihkan lagi (termasuk tombol Urungkan).", {
    title: "Hapus semua riwayat setting?",
    ok: "Hapus semua",
    danger: true,
  });
  if (!ok) return;
  undo = await invoke<Snap[]>("undo_clear");
  renderUndo();
  renderFooter();
  say("Riwayat setting dihapus.", "ok");
});

async function loadUndo() {
  undo = await invoke<Snap[]>("undo_list");
  renderUndo();
  renderFooter();
}

async function restoreUndo(index: number) {
  const st = await run("Memulihkan setting…", () => invoke<DevState>("undo_restore", { index }));
  if (st) {
    dev = st;
    draft = null;
    say("Setting dipulihkan.", "ok");
    render();
    loadUndo();
  }
}

/** Hide what the mouse cannot do. Before any mouse was seen everything stays visible (the blocker covers it). */
function applyCaps() {
  const c = caps();
  const has: Record<string, boolean> = c
    ? {
        // limits.rates_hz [] = this mouse has no polling control (Logitech without the feature)
        rates: c.rates_hz.length > 0 && limits()?.rates_hz?.length !== 0, debounce: c.debounce_max > 0, scroll: c.scroll_reverse, buttons: c.buttons,
        macros: c.macros, onboard: c.onboard_autoclick, battery: c.battery && !dev?.battery_none, reset: c.reset, extras: shownExtras().length > 0,
        settings: c.settings,
        lighting: !!c.lighting, profiles: (c.profiles ?? 0) > 1,
        // battery saver drops 1000 Hz to 500 Hz: needs a battery, both rates and a rate that can be set at once
        saver: c.battery && !c.rate_on_save && !dev?.battery_none && c.rates_hz.includes(500) && c.rates_hz.includes(1000),
      }
    : {};
  // no mouse seen yet: show everything except what only some mice have (Sensor panel, lighting, profiles)
  document
    .querySelectorAll<HTMLElement>("[data-cap]")
    .forEach((el) => el.classList.toggle("cap-off", c ? !has[el.dataset.cap!] : ["extras", "lighting", "profiles"].includes(el.dataset.cap!)));
  // tray number: "battery %" means nothing on a mouse without a battery reading
  const trayBat = document.querySelector<HTMLOptionElement>('#tray-shows option[value="battery"]')!;
  trayBat.disabled = !!c && !has.battery;
  trayBat.title = trayBat.disabled ? "Mouse ini tidak melaporkan baterai" : "";
  setDebounceAdvice(!c || c.debounce_max > 0);
  // the onboard clicker was picked on a mouse that had one: back to the software mode on a mouse without it
  if (c && !c.onboard_autoclick && document.querySelector('[data-ac-mode="onboard"].on')) showMode("soft");
  // a hidden page that is open (e.g. Macro on a mouse without macros) goes to its neighbour, or back to the Mouse tab
  document.querySelectorAll<HTMLElement>("#tabs [data-group]").forEach((b) => b.classList.toggle("cap-off", !groupPages(b.dataset.group!).length));
  const tab = document.querySelector<HTMLElement>(`.nav button[data-tab="${document.body.dataset.tab}"]`);
  if (tab?.classList.contains("cap-off")) tab.dataset.in ? openGroup(tab.dataset.in) : showTab("mouse");
}

let supported: Supported[] = [];
let sdBrand = ""; // "" = all
let sdQuery = "";
$<HTMLInputElement>("sd-search").addEventListener("input", (e) => ((sdQuery = (e.target as HTMLInputElement).value), renderDevices()));
$<HTMLInputElement>("sd-search").addEventListener("keydown", (e) => {
  const t = e.target as HTMLInputElement;
  if (e.key === "Escape" && t.value) e.stopPropagation(), (t.value = sdQuery = ""), renderDevices();
});
/** for search: case, spaces, dashes and dots don't matter ("gpro x" finds "G PRO X", "a9" finds "A-9") */
const fold = (s: string) => s.toLowerCase().replace(/[\s\-_.·/]+/g, "");
/** the name with every match of the search marked; matches ignore spaces/dashes like fold() */
function marked(name: string) {
  const q = fold(sdQuery);
  if (!q) return esc(name);
  // map each folded character back to its place in the name
  const pos: number[] = [];
  let f = "";
  for (let i = 0; i < name.length; i++) {
    const c = fold(name[i]);
    if (c) (f += c), pos.push(i);
  }
  const hit = new Array<boolean>(name.length).fill(false);
  for (let at = f.indexOf(q); at >= 0; at = f.indexOf(q, at + q.length))
    for (let k = pos[at]; k <= pos[at + q.length - 1]; k++) hit[k] = true;
  let out = "";
  for (let i = 0; i < name.length; i++) {
    if (hit[i] && !hit[i - 1]) out += "<mark>";
    out += esc(name[i]);
    if (hit[i] && !hit[i + 1]) out += "</mark>";
  }
  return out;
}

/** Unplugged: a link to the Supported devices page instead of the full list. */
function renderSupported(show: boolean) {
  $("to-devices").hidden = !show || supported.length === 0;
}

/** Detected-only rows already carry the "terdeteksi" tag: drop the same words from the driver's model name. */
const detName = (n: string) => n.replace(/; terdeteksi saja\)$/, ")").replace(/ \(terdeteksi saja(?:, ([^)]+))?\)$/, (_, rest) => (rest ? ` (${rest})` : ""));

/** Supported devices page (opened from Settings): brands A-Z on the left, their models on the right. */
function renderDevices() {
  const groups = new Map<string, Supported[]>();
  for (const m of supported.filter((x) => !x.hidden)) {
    const b = brandOf(m.driver);
    if (!groups.has(b)) groups.set(b, []);
    // one model can sit in two sensor tables of one driver family (ATK): list it once
    const key = (n: string) => n.toUpperCase().replace(/\s+/g, "");
    if (!groups.get(b)!.some((x) => key(x.name) === key(m.name))) groups.get(b)!.push(m);
  }
  for (const ms of groups.values()) ms.sort((a, b) => +STABLE.has(b.name) - +STABLE.has(a.name)); // tested ones first
  if (sdBrand && !groups.has(sdBrand)) sdBrand = "";
  const names = [...groups.keys()].sort((a, b) => a.localeCompare(b, "en", { sensitivity: "base" }));
  // search: by model name or brand
  const q = fold(sdQuery);
  if (q)
    for (const [b, ms] of groups) {
      const hits = fold(b).includes(q) ? ms : ms.filter((m) => fold(m.name).includes(q));
      if (hits.length || b === sdBrand) groups.set(b, hits);
      else groups.delete(b);
    }
  const brands = names.filter((b) => groups.has(b));
  const row = (key: string, label: string, n: number) =>
    `<button data-sd="${esc(key)}"${sdBrand === key ? ` class="on" aria-current="true"` : ""}><b>${esc(label)}</b><span>${n}</span></button>`;
  const total = [...groups.values()].reduce((n, ms) => n + ms.length, 0);
  const list = $("sd-brands");
  const keepFocus = list.contains(document.activeElement);
  list.innerHTML = row("", "Semua", total) + brands.map((b) => row(b, b, groups.get(b)!.length)).join("");
  if (keepFocus) list.querySelector<HTMLElement>(".on")?.focus();
  $("sd-main").scrollTop = 0;
  $("sd-list").innerHTML = (brands
    .filter((b) => (!sdBrand || b === sdBrand) && groups.get(b)!.length)
    .map((b) => `<h3>${esc(b)}</h3><ul>${groups.get(b)!
      .map((m) =>
        m.settings === false
          ? `<li class="det" title="Terdeteksi saja: pengaturannya belum bisa diubah dari Wispmouse">${marked(detName(m.name))}<i>terdeteksi</i></li>`
          : STABLE.has(m.name)
            ? `<li title="Stable">${marked(m.name)}<i class="sd-ok">SUPPORTED</i></li>`
            : `<li title="${m.verified ? "" : "Dibuat dari software resmi, belum dites di mouse asli"}">${marked(m.name)}</li>`,
      )
      .join("")}</ul>`)
    .join("") || `<p class="sd-empty">${esc(tr("Belum ada mouse yang cocok dengan"))} “${esc(sdQuery.trim())}”${sdBrand ? ` ${esc(tr("di"))} ${esc(sdBrand)}` : ""}.</p>`) + notYet();
}
/** Mice with a driver that cannot open them yet: one plain line, no promise of features. */
function notYet() {
  const q = fold(sdQuery);
  const ms = supported.filter((m) => m.hidden && (!sdBrand || brandOf(m.driver) === sdBrand) && (!q || fold(`${brandOf(m.driver)}${m.name}`).includes(q)));
  return ms.length ? `<p class="hint sd-not-yet">${ms.map((m) => `<span>${esc(`${brandOf(m.driver)} ${m.name}`)}</span>`).join(", ")}: <span>belum didukung</span></p>` : "";
}

function render() {
  if (draft && !sending && draftProfile !== (dev?.profile ?? null)) draft = null; // edits made on another onboard profile
  setActionCaps(caps());
  applyCaps();
  setLightDev(dev);
  renderHeader();
  renderBody();
  renderFooter();
  renderPresets();
  renderUndo();
}

/** "1600 DPI = ±630 px per 1 cm" (DPI = dots per inch; 1 inch = 2.54 cm). */
const dpiTip = (dpi: number) => `${dpi} DPI = kursor gerak ±${Math.round(dpi / 2.54)} piksel per 1 cm geseran mouse`;
const hzTip = (hz: number) => `${hz} Hz = melapor ke PC tiap ${(1000 / hz).toLocaleString(numLocale())} ms\nmakin tinggi makin responsif, tapi lebih boros baterai`;

async function loadBattery() {
  battery = await invoke<BatteryInfo>("battery_info");
  renderBatteryView();
}

/** Battery tab for the chosen range (the data covers 30 days; the filter only changes what is shown). */
function renderBatteryView() {
  if (!battery) return;
  const range = ui.batRange as Range;
  $("bat-range").innerHTML = rangeSeg("battery", range);
  const span = RANGE_SECS[range];
  renderBattery($("chart"), battery, span);
  const estEl = $("est");
  const cal = calibText(battery.calib);
  const old = dev?.battery?.percent != null && !!dev.battery.stale;
  estEl.textContent = old ? "angka terakhir, belum ada yang baru" :
    battery.estimate_hours != null ? `perkiraan sisa ${hoursText(battery.estimate_hours)}` : cal ? cal.line : "perkiraan muncul lagi setelah dicabut";
  if (old) estEl.dataset.tip = OLD_LEVEL;
  else if (cal && battery.estimate_hours == null) estEl.dataset.tip = cal.tip;
  else delete estEl.dataset.tip;
  const since = Date.now() / 1000 - span;
  const b = batteryStats(battery.samples.filter((v) => v.t >= since));
  const short = span <= 24 * 3600;
  const lastCharge = batteryStats(battery.samples).lastCharge; // from the whole history, not just the chosen range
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
      const pct = dev?.battery?.charging ? null : (dev?.battery?.percent ?? null);
      const by = pct != null ? chargeBy(battery.samples, pct, prefs?.low_at[0] ?? 20) : null;
      return [["Perlu dicas", by ? by.when : "–", by ? by.sub : dev?.battery?.charging ? "sedang dicas" : "muncul setelah 1 hari data"]];
    })(),
  ]
    .map(([l, v, s]) => `<div class="tile"><span>${l}</span><b>${v}</b><small>${s}</small></div>`)
    .join("");
  renderHeader();
}

let usage: Usage | null = null;
async function loadUsage() {
  usage = await invoke<Usage>("usage_stats");
  renderUsageView();
}
function renderUsageView() {
  if (!usage) return;
  $("usage-range").innerHTML = rangeSeg("usage", ui.statsRange);
  renderUsage($("usage-tiles"), $("usage-bars"), usage, !!prefs?.stats, ui.statsRange as Range);
}

const pad2 = (n: number) => String(n).padStart(2, "0");
const resetTest = initTester($("pad"), $("test-tiles"), $("verdict"));
resetTest();

async function setRules(rules: AppRule[]) {
  prefs = { ...prefs!, ...(await invoke<Prefs>("set_rules", { rules })) };
  renderPresets();
}

async function loadApps() {
  const apps = await invoke<string[]>("open_apps");
  $("rule-app").innerHTML =
    `<option value="">Pilih aplikasi yang sedang terbuka…</option>` + apps.map((a) => `<option>${esc(a)}</option>`).join("");
}

/** Settings > Suara > Volume popup: shown only when the Rust side has a popup volume. */
function syncOsdVolume() {
  const r = $<HTMLInputElement>("osd-volume");
  $("osd-vol-row").hidden = prefs?.osd_volume === undefined;
  // App sounds off silences the popups too: their switch and volume are greyed out
  $<HTMLInputElement>("osd-sound").disabled = !ui.sound;
  if (!prefs || prefs.osd_volume === undefined) return;
  r.value = String(prefs.osd_volume);
  r.disabled = !prefs.osd_sound || !ui.sound;
  paintRange(r);
  $("osd-volume-out").textContent = prefs.osd_volume ? `${prefs.osd_volume}%` : tr("Mati");
}
/** Settings > Suara > Suara aplikasi is the main switch: off also stops the popup sounds and their keep-awake tone
 * in Rust (osd_sound itself is kept, so they come back as they were). Older Rust without it: nothing to do. */
function syncSoundMaster() {
  syncOsdVolume();
  if (prefs?.sound_master !== undefined && prefs.sound_master !== ui.sound)
    invoke<Prefs>("set_sound_master", { enabled: ui.sound }).then((p) => ((prefs = p), syncOsdVolume()), () => {});
}
window.addEventListener("app-sound", syncSoundMaster);
$("osd-volume").addEventListener("input", (e) => {
  const v = (e.target as HTMLInputElement).value;
  $("osd-volume-out").textContent = Number(v) ? `${v}%` : tr("Mati");
});

let msgTimer = 0;
function say(text: string, kind: "ok" | "err" | "info" = "info") {
  const m = $("msg");
  m.textContent = text;
  m.dataset.kind = kind;
  stateErr = false;
  // a message too long for the title strip is shown in full in the info box
  if (text && m.scrollWidth > m.clientWidth) m.dataset.tip = text;
  else delete m.dataset.tip;
  if (text && kind !== "info") play(kind);
  clearTimeout(msgTimer);
  if (kind !== "err") msgTimer = window.setTimeout(() => (m.textContent = ""), 5000);
}

// ---------------------------------------------------------------- actions

async function run<T>(label: string, fn: () => Promise<T>): Promise<T | undefined> {
  busy = true;
  say(label);
  clearTimeout(msgTimer); // stays until it is done: a save into the mouse's memory can take two minutes
  render();
  try {
    return await fn();
  } catch (e) {
    say(String(e), "err");
    return undefined;
  } finally {
    busy = false;
    render();
  }
}

async function apply() {
  if (!draft || busy) return;
  const d = structuredClone(draft);
  // stages kept in the mouse's memory wait for "Simpan permanen": they stay in the draft
  if (stagesOnSave() && dev?.settings) d.settings = withStagesOf(d.settings, dev.settings);
  if (buttonsOnSave()) (d.buttons = dev!.buttons!), (d.stored = dev!.stored!);
  const profile = draftProfile;
  const before: Setup | null = dev && { settings: dev.settings, buttons: dev.buttons, stored: dev.stored };
  const sendButtons = applyButtonsDirty();
  sending = true;
  const ok = await run("Menyimpan ke mouse…", async () => {
    // base: what the edit started from, so only the edited fields are written
    if (applyDirty()) dev = await invoke<DevState>("apply_settings", { settings: d.settings, base: before?.settings, profile });
    if (sendButtons && buttonsDirty()) {
      const buttons = before?.buttons && dev?.buttons ? rebaseButtons(d.buttons, before.buttons, dev.buttons) : d.buttons;
      dev = await invokeAsking<DevState>("apply_buttons", { buttons, base: before?.buttons, profile });
    }
    return true;
  });
  sending = false;
  // changes made while it was sending stay in the draft (auto apply sends them next)
  const dropped = follow(ok ? { ...d, stored: before?.stored } : before);
  failedDraft = ok ? "" : JSON.stringify(draft);
  if (!ok) render(); // run()'s last render queued an auto retry before failedDraft was set; this cancels it
  if (ok) {
    say(dropped || (storedDirty() || (rateOnSave() && stagesDirty()) ? "Diterapkan. Perubahan untuk memori mouse belum disimpan: tekan Simpan permanen." : stagesDirty() ? "Diterapkan. Stage DPI belum disimpan: tekan Simpan permanen." : ui.autoApply ? "Diterapkan otomatis." : caps()?.settings_volatile && !memoryMouse() ? "Diterapkan. Mungkin kembali ke awal setelah mouse dimatikan." : "Diterapkan ke mouse."), "ok");
    render();
    loadUndo();
  }
}

/** One DPI stage more or less. A stage taken away keeps its DPI in case it comes back; a new one starts like its neighbour. */
function addStage(by: number) {
  edit(({ settings: s }) => {
    const n = s.dpi_count + by;
    if (n < 1 || n > (caps()?.max_stages ?? 6)) return;
    if (by > 0 && !(s.dpi[n - 1] > 0 && dpiValid(s.dpi[n - 1]))) s.dpi[n - 1] = s.dpi[n - 2] > 0 ? s.dpi[n - 2] : snapDpi(800);
    // the default / shift stage follow a list that gets shorter, and go back when it grows again
    if (stagesOnSave())
      for (const k of MARKS) {
        const v = s.extras?.[k];
        const own = dev?.settings?.extras?.[k];
        if (v === undefined) continue;
        if (v > n) s.extras![k] = n;
        else if (by > 0 && v === s.dpi_count && own !== undefined && own > v) s.extras![k] = Math.min(own, n);
      }
    s.dpi_count = n;
    if (s.active_stage > n) s.active_stage = n;
  });
}

/** The edits that still hold on another onboard profile: the settings, on a mouse whose profiles hold only the buttons. */
function carryDraft(st: DevState) {
  const s = caps()?.profiles_buttons_only && settingsDirty() && st.settings ? rebaseSettings(draft!.settings, dev!.settings!, st.settings) : null;
  return s && st.buttons ? { settings: s, buttons: structuredClone(st.buttons) } : null;
}

/** Use another onboard profile. Edits not saved yet belong to the current one, so ask before dropping them. */
async function switchProfile(n: number) {
  if (busy || switching || !live() || n === dev?.profile) return;
  const sharedMacros = !!caps()?.profiles_buttons_only || buttonsOnSave(); // kept by the app, not per profile
  const lost = [(settingsDirty() && !caps()?.profiles_buttons_only) || buttonsDirty() || storedDirty() ? "Mouse" : "", lightDirty() ? "Lampu" : "", macroDirty() && !sharedMacros ? "Macro" : ""].filter(Boolean);
  if (lost.length) {
    switching = true;
    holdLight(true);
    holdMacro(true);
    render(); // cancels an auto apply that was about to go out
    const yes = await ask(`Perubahan di tab ${lost.join(" & ")} belum disimpan ke profil ini. Kalau pindah sekarang, perubahannya hilang.`, { title: `Pindah ke profil ${n}?`, ok: "Pindah", danger: true });
    switching = false;
    holdLight(false);
    holdMacro(false);
    if (!yes) return render();
  }
  const st = await run("Memindah profil…", () => invokeAsking<DevState>("set_profile", { profile: n }));
  if (!st) return;
  draft = carryDraft(st);
  draftProfile = st.profile ?? null;
  dev = st;
  holdMacro(false, !sharedMacros); // macros are shared where a profile holds only the buttons
  say(`Profil ${n} dipakai.`, "ok");
  render();
  if (prefs) renderOnboardState(prefs, dev);
  setMacroDev(dev);
  loadUndo();
}

/** Two mice can have the same driver, so its id alone does not tell. */
const isOther = (a: DevState | null, b: DevState) => a?.caps?.id !== b.caps?.id || (a?.switches ?? 0) !== (b.switches ?? 0);

/** Another of the connected mice was picked in the title strip. */
async function useMouse(m: ConnectedMouse) {
  if (busy || m.active) return;
  const lost = [settingsDirty() || buttonsDirty() || storedDirty() ? "Mouse" : "", lightDirty() ? "Lampu" : "", macroDirty() && dev?.caps?.id !== m.driver ? "Macro" : ""].filter(Boolean);
  if (lost.length) {
    switching = true; // no auto apply meanwhile
    holdLight(true);
    holdMacro(true);
    render();
    const yes = await ask(`Perubahan di tab ${lost.join(" & ")} belum disimpan ke mouse yang sekarang. Kalau ganti mouse, perubahannya hilang.`, { title: "Ganti mouse?", ok: "Ganti", danger: true });
    switching = false;
    holdLight(false);
    holdMacro(false, yes && lost.includes("Macro"));
    if (!yes) return render();
    draft = null;
  }
  const st = await run("Mengganti mouse…", () => invoke<DevState>("use_mouse", { id: m.id }));
  if (!st) return;
  if (isOther(dev, st)) draft = null;
  take(st);
  loadPrefs();
  loadBattery();
  loadUndo();
  setMacroDev(dev);
  say(st.responding ? `Sekarang mengatur ${st.firmware?.model || m.name}.` : "", "ok");
  render();
}
initMice(useMouse, (n) => say(`${n} mouse nyambung. Klik nama mouse di kiri atas untuk memilih yang mau diatur.`, "info"));

async function refresh() {
  const st = await run("Membaca mouse…", () => invoke<DevState>("refresh"));
  if (st) {
    take(st);
    say("");
  }
}

/** Only from its button: the mouse keeps what it has now after it is switched off (not part of the history). */
async function savePermanent() {
  if (stagesOnSave()) return saveStages();
  if (!(await ask("Setting dan tombol yang sekarang ada di mouse disimpan permanen, jadi tetap ada setelah mouse dimatikan. Fitur ini masih beta.", { title: "Simpan permanen di mouse?", ok: "Simpan" }))) return;
  const st = await run("Menyimpan permanen di mouse…", () => invoke<DevState>("save_to_mouse"));
  if (st) take(st), say("Tersimpan permanen di mouse.", "ok"), render();
}

/** caps.stages_on_save / buttons_on_save: writes exactly what the user said yes to; Rust refuses it when the mouse has another content by then. */
async function saveStages() {
  if (!dev?.settings || busy || !(saveDirty() || macroOn())) return;
  const c = caps();
  const now: Setup = structuredClone({ settings: dev.settings, buttons: dev.buttons, stored: dev.stored });
  const sent = structuredClone({ settings: draft?.settings ?? dev.settings, buttons: draft?.buttons ?? dev.buttons!, stored: draft?.stored ?? dev.stored });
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
  if (busy) return;
  sending = true;
  const before: Setup | null = dev && { settings: dev.settings, buttons: dev.buttons, stored: dev.stored };
  const st = await run("Menyimpan permanen di mouse…", () =>
    invoke<DevState>("save_to_mouse", {
      ...(stages ? { settings: s, base: now.settings } : {}),
      // with a macro on a button the buttons always go along: that is what makes Rust write a macro whose content changed
      ...(own ? { draft: { rev: now.stored!.rev, ...(ch.buttons || macros ? { buttons: sent.buttons } : {}), ...(ch.gshift ? { gshift: p!.gshift } : {}), ...(ch.name ? { name: p!.name.trim() } : {}) } } : {}),
    }),
  );
  sending = false;
  if (st) {
    dev = st;
    macrosNew = false;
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

async function exportProfile() {
  const path = await run("Mengekspor…", () => invoke<string>("export_profile"));
  if (path) say(`Profil disimpan: ${path}`, "ok");
}

/** Settings > App > back up: replace the app settings with a file from "Export", after asking. */
async function importAppSettings(file: File) {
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

/** What the app knows of the model a setup was stored on (supported_mice). */
const fromMouse = (driver?: string) => supported.find((m) => m.driver === (driver || "spirit"));

/** Rate list behind the index in a profile file without rate_hz. Such files are old: every list then started like this
 * one, only Razer's changed since (its newer ids never had the old list, so from another mouse their index says nothing). */
function fileRates(driver?: string): number[] {
  if (driver === "razer") return [125, 250, 500, 1000];
  if (driver && driver === caps()?.id) return rates();
  return driver?.startsWith("razer-") ? [] : [125, 250, 500, 1000, 2000, 4000];
}

async function importProfile(file: File) {
  let p: { format?: string; version?: number; driver?: string; model?: string; rate_hz?: number; settings?: Partial<Settings>; buttons?: Button[]; light?: DevState["light"] };
  try {
    p = JSON.parse(await file.text());
  } catch {
    return say("File bukan JSON yang valid.", "err");
  }
  const cur = view();
  // profiles exported before the rename (spirit-tray-profile) still load
  const okButton = (b: unknown) => Array.isArray(b) && b.length === 4 && b.every((x) => Number.isFinite(Number(x)));
  if (!["wispmouse-profile", "spirit-tray-profile"].includes(p.format ?? "") || !p.settings || !Array.isArray(p.buttons) || !p.buttons.length || !p.buttons.every(okButton) || !cur) {
    return say("Bukan file profil Wispmouse.", "err");
  }
  // fit the file to this mouse: a profile from another model must not offer values this mouse refuses
  const s = p.settings;
  const c = caps();
  const cs = cur.settings;
  const fixed: string[] = [];
  // only report a change when the file carried a different value (0 = unknown on both sides is no fix)
  const sameModel = p.driver ? p.driver === c?.id : !!p.model && p.model === dev?.firmware?.model;
  // polling goes by Hz, each mouse has its own list; a rate this mouse does not have is not rounded, it keeps its own.
  // before version 3 rate_hz could be from another list (as Preset.own_rate): on the very same model the index is right
  const byIdx = Number(p.version ?? 1) < 3 && !!p.driver && p.driver === c?.id && !!p.model && p.model === dev?.firmware?.model ? rates()[Number(s.rate_idx) - 1] : null;
  const hz = Number(byIdx ?? p.rate_hz ?? fileRates(p.driver)[Number(s.rate_idx) - 1]);
  const rateFits = rates().includes(hz) && rateOk(hz);
  const rate_idx = rateFits ? rates().indexOf(hz) + 1 : cs.rate_idx;
  if (!rateFits && rates().length && (hz ? hz !== rates()[cs.rate_idx - 1] : s.rate_idx != null && Number(s.rate_idx) !== cs.rate_idx)) fixed.push("polling");
  // caps.dpi_readonly: DPI is never written on this mouse, so the file's DPI and stage count aren't taken (like watch::fit_to_mouse)
  const dpiRO = !!c?.dpi_readonly;
  // a file with one DPI says nothing about the stage: its "stage 1" must not move this mouse to stage 1
  const stage = dpiRO && Number(s.dpi_count) === 1 && cs.dpi_count > 1 ? cs.active_stage : Number(s.active_stage ?? cs.active_stage);
  const count = !dpiRO && takesStages(Number(s.dpi_count)) && Array.isArray(s.dpi) && s.dpi.length >= Number(s.dpi_count) ? Number(s.dpi_count) : cs.dpi_count;
  const stageFits = stage >= 1 && stage <= count;
  if (!stageFits && stage !== cs.active_stage && cs.dpi_count > 1) fixed.push("stage aktif");
  const active_stage = stageFits ? stage : Math.min(cs.active_stage, count);
  if (dpiRO && Array.isArray(s.dpi) && (Number(s.dpi_count) !== cs.dpi_count || s.dpi.slice(0, cs.dpi_count).some((v, i) => Number(v) !== 0 && Number(v) !== cs.dpi[i])))
    fixed.push("DPI tidak diambil");
  const dpi = cs.dpi.map((d, i) => {
    if (dpiRO || i >= count) return d; // stages the mouse does not use stay as they are (often 0)
    const v = Array.isArray(s.dpi) && i < s.dpi.length ? Number(s.dpi[i]) : d;
    // 0 = "leave as is" (sent back unchanged); a value the mouse already holds is kept too (like dpiBad)
    const ok = v === 0 || dpiValid(v) || v === d ? v : snapDpi(v);
    if (ok !== v) fixed.push(`DPI stage ${i + 1}`);
    return ok;
  });
  let debounce_ms = cs.debounce_ms;
  // a model without debounce only held a stand-in; 255 = keep this mouse's own
  const fakeDeb = !sameModel && fromMouse(p.driver)?.debounce === false;
  if (c && c.debounce_max > 0 && !fakeDeb && s.debounce_ms != null && Number(s.debounce_ms) !== DEB_KEEP && Number.isFinite(Number(s.debounce_ms))) {
    const want = Number(s.debounce_ms);
    const opts = debOpts();
    debounce_ms = opts.length ? opts.reduce((a, b) => (Math.abs(b - want) < Math.abs(a - want) ? b : a)) : Math.min(c.debounce_max, Math.max(0, want));
    if (debounce_ms !== want) fixed.push("debounce");
  }
  const next: Settings = {
    ...cs,
    dpi_count: count,
    rate_idx,
    active_stage,
    dpi,
    scroll_reversed: c?.scroll_reverse === false || (!sameModel && fromMouse(p.driver)?.scroll_reverse === false) ? cs.scroll_reversed : Boolean(s.scroll_reversed ?? cs.scroll_reversed),
    debounce_ms,
  };
  // only the remappable slots are taken from the file (and only on a mouse that remaps); the rest stay as the mouse has them
  // buttons and light only from the same mouse model (files from older versions name just the model), and not the
  // filler table older versions exported for a mouse whose buttons they could not read (version 1: only the Spirit's
  // buttons, and those of a Spirit Pro file with a light, are real)
  const ownParts = sameModel && (Number(p.version) >= 2 || c?.id === "spirit" || !!p.light);
  if (!ownParts && c?.buttons !== false) fixed.push("tombol tidak diambil");
  if (!ownParts && p.light && c?.lighting) fixed.push("lampu tidak diambil");
  const buttons = c?.buttons === false || !ownParts ? cur.buttons : cur.buttons.map((b, i) => (remappable(c, limits()).includes(i) && p.buttons![i] && !unreadable(p.buttons![i].map(Number) as Button) ? (p.buttons![i].map(Number) as Button) : b));
  draft = { settings: next, buttons };
  draftProfile = dev?.profile ?? null;
  render();
  const withLight = ownParts && importLight(p.light);
  say(fixed.length ? `Profil dimuat dan disesuaikan dengan mouse ini (${[...new Set(fixed)].join(", ")}). Cek lalu tekan Terapkan.` : withLight ? "Profil dimuat. Tekan Terapkan, lalu simpan lampunya di tab Lampu." : "Profil dimuat. Cek lalu tekan Terapkan.", "info");
}

// popup opacity: the number follows the slider while dragging; it is saved on release (change)
document.addEventListener("input", (e) => {
  const t = e.target as HTMLInputElement;
  if (t.id === "osd-opacity") $("osd-opacity-out").textContent = `${t.value}%`;
});

// ---- Settings > Popup / Battery notifications: all of it goes to Rust in one call (set_notify_cfg)
const NOTIFY_CFG = ["osd-charge", "osd-link", "osd-pos", "osd-time", "osd-style", "osd-opacity", "low-hi", "low-lo", "crit-repeat", "full-at", "ac-indicator", "unplug-remind", "unplug-after", "weekly"];
function saveNotifyCfg() {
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
    ac_indicator: $<HTMLInputElement>("ac-indicator").checked,
    unplug_remind: $<HTMLInputElement>("unplug-remind").checked,
    unplug_after_h: num("unplug-after"),
    weekly: $<HTMLInputElement>("weekly").checked,
  };
  invoke<Prefs>("set_notify_cfg", { cfg })
    .then((p) => (prefs = p))
    .catch((err) => (say(String(err), "err"), loadPrefs()));
}
/** Threshold / level / hours fields only make sense while their alert is on. */
function syncNotifyRows() {
  const low = $<HTMLInputElement>("notify-low").checked;
  ["low-hi", "low-lo", "crit-repeat"].forEach((id) => ($<HTMLInputElement>(id).disabled = !low));
  $<HTMLSelectElement>("full-at").disabled = !$<HTMLInputElement>("notify-full").checked;
  $<HTMLSelectElement>("unplug-after").disabled = !$<HTMLInputElement>("unplug-remind").checked;
}
document.addEventListener("click", (e) => {
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-preview]");
  if (b) invoke("preview_popup", { kind: b.dataset.preview });
});

// ---- Settings > Danger zone (every action asks first)
async function dangerZone(what: string) {
  if (what === "mouse") {
    if (!dev || !linked(dev)) return say("Mouse tidak terhubung.", "err");
    const yes = await ask(
      "Semua setting mouse kembali ke bawaan pabrik: polling, DPI, debounce, scroll, dan fungsi semua tombol (macro & autoclicker onboard dilepas dari tombol).\n\nSetting sekarang disimpan di Riwayat, jadi bisa dikembalikan.",
      { title: "Reset mouse ke bawaan pabrik", ok: "Reset mouse", danger: true },
    );
    if (!yes) return;
    const st = await run("Mereset mouse…", () => invoke<DevState>("reset_mouse"));
    if (st) (dev = st), (draft = null), render(), loadUndo(), loadPrefs(), say("Mouse kembali ke bawaan pabrik.", "ok");
  } else if (what === "app") {
    const yes = await ask("Semua pengaturan app kembali ke bawaan: popup, notifikasi, suara, tema, bahasa dan lainnya. Preset, macro dan isi mouse tidak disentuh.", {
      title: "Reset pengaturan app", ok: "Reset app", danger: true,
    });
    if (!yes) return;
    await invoke("reset_app");
    localStorage.removeItem("spirit-ui"); // theme, sounds, language, ... of this window
    location.reload();
  } else if (what === "presets") {
    const n = prefs?.presets.length ?? 0;
    const yes = await ask(`Hapus ${n} preset dan semua aturan aplikasi? Tidak bisa dikembalikan.`, { title: "Hapus semua preset", ok: "Hapus", danger: true });
    if (!yes) return;
    prefs = await invoke<Prefs>("delete_presets");
    renderPresets();
    say("Semua preset & aturan aplikasi dihapus.", "ok");
  } else if (what === "data") {
    const yes = await ask("Hapus jumlah klik, jarak dan riwayat baterai yang tersimpan di PC ini? Tidak bisa dikembalikan.", { title: "Hapus statistik & riwayat", ok: "Hapus", danger: true });
    if (!yes) return;
    await invoke("clear_data");
    say("Statistik & riwayat baterai dihapus.", "ok");
  }
}

async function loadPrefs() {
  prefs = await invoke<Prefs>("get_prefs");
  $<HTMLInputElement>("autostart").checked = prefs.autostart;
  $<HTMLInputElement>("osd").checked = prefs.osd;
  $<HTMLInputElement>("osd-sound").checked = prefs.osd_sound;
  syncSoundMaster();
  $<HTMLInputElement>("notify-full").checked = prefs.notify_full;
  $<HTMLInputElement>("notify-low").checked = prefs.notify_low;
  $<HTMLInputElement>("osd-charge").checked = prefs.osd_charge;
  $<HTMLInputElement>("osd-link").checked = prefs.osd_link;
  $<HTMLSelectElement>("osd-pos").value = prefs.osd_pos;
  $<HTMLSelectElement>("osd-time").value = prefs.osd_time;
  $<HTMLSelectElement>("osd-style").value = prefs.osd_style;
  $<HTMLInputElement>("osd-opacity").value = String(prefs.osd_opacity);
  paintRange($("osd-opacity")); // the coloured part of the slider starts at the saved value
  $("osd-opacity-out").textContent = `${prefs.osd_opacity}%`;
  $<HTMLInputElement>("low-hi").value = String(prefs.low_at[0]);
  $<HTMLInputElement>("low-lo").value = String(prefs.low_at[1]);
  $<HTMLSelectElement>("crit-repeat").value = String(prefs.crit_repeat);
  $<HTMLSelectElement>("full-at").value = String(prefs.full_at);
  $<HTMLInputElement>("ac-indicator").checked = prefs.ac_indicator;
  $<HTMLInputElement>("unplug-remind").checked = prefs.unplug_remind;
  $<HTMLSelectElement>("unplug-after").value = String(prefs.unplug_after_h);
  $<HTMLInputElement>("weekly").checked = prefs.weekly;
  syncNotifyRows();
  $<HTMLSelectElement>("tray-shows").value = prefs.tray_shows;
  $<HTMLInputElement>("saver").checked = prefs.saver;
  $<HTMLInputElement>("remind").checked = prefs.remind;
  $<HTMLInputElement>("remind-at").value = `${pad2(Math.floor(prefs.remind_at / 60))}:${pad2(prefs.remind_at % 60)}`;
  $<HTMLInputElement>("stats-on").checked = prefs.stats;
  renderPrefsViews();
}

/** Everything that shows saved prefs (presets, autoclicker, macros). */
function renderPrefsViews() {
  if (!prefs) return;
  setMacroNames((prefs.macros ?? []).map((m) => m?.name ?? ""));
  renderPresets();
  renderAutoclick(prefs, dev, prefs.autoclick_running);
  renderMacro(prefs, dev);
  renderBody();
}

/** Pages of a main tab that has several (Tombol, Statistik, Alat), without those this mouse can't use. */
const groupPages = (group: string) => [...document.querySelectorAll<HTMLElement>(`#subtabs [data-in="${group}"]:not(.cap-off)`)].map((b) => b.dataset.tab!);
/** The main tab opens the page used last; the row under it switches. */
function openGroup(group: string) {
  const pages = groupPages(group);
  const last = ui.sub?.[group];
  showTab(last && pages.includes(last) ? last : (pages[0] ?? "mouse"));
}

function showTab(name: string) {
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
  if (name === "settings") loadUndo();
  if (name === "devices") renderDevices(), $("sd-search").focus();
  if (name === "cursor") loadCursors();
  if (name === "sens") renderSens(); // numbers in the language chosen now
}

// ---------------------------------------------------------------- events

initReport({ say, mouse: mouseNow, go: showTab });
initSens(say);

// the numbers in the header lead to where they are set or explained
$("readouts").addEventListener("click", (e) => {
  const go = (e.target as HTMLElement).closest<HTMLElement>("[data-go]")?.dataset.go;
  if (go) showTab(go);
});
// footer "more" menu: import, export, reset. Any click or Esc closes it.
const moreMenu = $("more-menu");
const showMore = (on: boolean) => ((moreMenu.hidden = !on), $("more-btn").setAttribute("aria-expanded", String(on)));
document.addEventListener("click", (e) => showMore(moreMenu.hidden && !!(e.target as HTMLElement).closest("#more-btn")));
document.addEventListener("keydown", (e) => e.key === "Escape" && showMore(false));

document.addEventListener("click", (e) => {
  const t = (e.target as HTMLElement).closest<HTMLElement>("button");
  if (!t || busy) return;
  if (t.dataset.tab) return showTab(t.dataset.tab);
  if (t.dataset.group) return openGroup(t.dataset.group);
  if (t.dataset.sd != null) { sdBrand = t.dataset.sd; return renderDevices(); }
  if (t.dataset.profile) return void switchProfile(Number(t.dataset.profile));
  if (t.dataset.presetApply) {
    const name = t.dataset.presetApply;
    run("Memasang preset…", () => invoke<DevState>("apply_preset", { name })).then((st) => {
      if (st) (dev = st), (draft = null), say(`Preset "${name}" terpasang.`, "ok"), render(), loadUndo();
    });
    return;
  }
  if (t.dataset.presetDel) {
    const name = t.dataset.presetDel;
    ask(`Hapus preset "${name}"? Aturan aplikasi yang memakainya ikut terhapus.`, { title: "Hapus preset", ok: "Hapus", danger: true }).then(
      (yes) => void (yes && invoke<Prefs>("delete_preset", { name }).then((p) => ((prefs = p), renderPresets()))),
    );
    return;
  }
  if (t.dataset.ruleDel) return void setRules(prefs!.rules.filter((_, i) => i !== Number(t.dataset.ruleDel)));
  if (t.dataset.range) {
    // range filter on the Stats / Battery tab (remembered)
    if (t.dataset.for === "usage") (ui.statsRange = t.dataset.range), renderUsageView();
    else (ui.batRange = t.dataset.range), renderBatteryView();
    saveUi();
    return;
  }
  if (t.id === "tour-again" && !(t as HTMLButtonElement).disabled) return void startTour(showTab);
  if (t.id === "app-export") {
    invoke<string>("export_app_settings", { window: JSON.parse(localStorage.getItem("spirit-ui") ?? "{}") })
      .then((path) => say(`Pengaturan app disimpan: ${path}`, "ok"))
      .catch((err) => say(String(err), "err"));
    return;
  }
  if (t.id === "app-import") return void $<HTMLInputElement>("app-import-file").click();
  if (t.id === "to-reset") {
    // footer shortcut: open the Danger zone and point at the mouse reset
    showTab("settings");
    const row = $("dz-mouse");
    requestAnimationFrame(() => row.scrollIntoView({ behavior: ui.motion ? "smooth" : "auto", block: "center" }));
    row.classList.remove("flash");
    void row.offsetWidth;
    row.classList.add("flash");
    return;
  }
  if (t.dataset.danger) return void dangerZone(t.dataset.danger);
  if (t.id === "preset-save") {
    const input = $<HTMLInputElement>("preset-name");
    const name = input.value.trim();
    if (!name) return say("Isi nama preset dulu.", "err");
    if (draft) say("Catatan: yang disimpan adalah setting di mouse, bukan perubahan yang belum diterapkan.", "info");
    invoke<Prefs>("save_preset", { name })
      .then((p) => ((prefs = p), (input.value = ""), renderPresets(), draft || say(`Preset "${name}" disimpan.`, "ok")))
      .catch((e) => say(String(e), "err"));
    return;
  }
  if (t.id === "rule-reload") return void loadApps();
  if (t.dataset.undo) return void restoreUndo(Number(t.dataset.undo));
  if (t.id === "undo") return void restoreUndo(0);
  if (t.id === "test-reset") return void resetTest();
  if (t.id === "rule-add") {
    const exe = ($<HTMLInputElement>("rule-exe").value.trim() || $<HTMLSelectElement>("rule-app").value).trim();
    if (!exe) return say("Pilih aplikasi atau ketik nama exe-nya.", "err");
    if (prefs!.rules.some((r) => r.exe.toLowerCase() === exe.toLowerCase())) return say("Aplikasi itu sudah ada.", "err");
    $<HTMLInputElement>("rule-exe").value = "";
    return void setRules([...prefs!.rules, { exe, preset: prefs!.presets[0].name }]);
  }
  if (t.id === "stage-more" || t.id === "stage-less") return addStage(t.id === "stage-more" ? 1 : -1);
  if (t.id === "to-pc-dpi") return toPcDpi();
  if (t.id === "to-memory") return toMemory();
  if (t.dataset.stage) edit((d) => (d.settings.active_stage = Number(t.dataset.stage)));
  else if (t.dataset.rate) edit((d) => (d.settings.rate_idx = Number(t.dataset.rate)));
  else if (t.dataset.scroll) edit((d) => (d.settings.scroll_reversed = t.dataset.scroll === "1"));
  else if (t.dataset.deb) edit((d) => (d.settings.debounce_ms = Number(t.dataset.deb)));
  else if (t.dataset.extra) edit((d) => (d.settings.extras = { ...d.settings.extras, [t.dataset.extra!]: Number(t.dataset.val) }));
  else if (t.dataset.layer) (layer = Number(t.dataset.layer)), render();
  else if (t.id === "apply") apply();
  else if (t.id === "revert") (draft = null), render(), say("");
  else if (t.id === "save-perm") savePermanent();
  else if (t.id === "retry") refresh();
  else if (t.id === "export") exportProfile();
  else if (t.id === "import") $<HTMLInputElement>("import-file").click();
});

document.addEventListener("change", (e) => {
  const t = e.target as HTMLInputElement & HTMLSelectElement;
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
  } else if (t.id === "auto-apply" || t.classList.contains("auto-toggle")) {
    ui.autoApply = t.checked;
    saveUi();
    say(t.checked ? "Simpan otomatis aktif: perubahan langsung disimpan." : "Simpan otomatis mati: tekan Terapkan / Simpan untuk menyimpan.", "info");
    renderFooter();
    refreshMacroAuto();
  } else if (t.id === "debounce") {
    const ms = debSnap(Number(t.value));
    t.value = String(ms);
    edit((d) => (d.settings.debounce_ms = ms));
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
    invoke<Prefs>("set_osd_sound", { enabled: t.checked }).then((p) => ((prefs = p), syncOsdVolume()));
  } else if (t.id === "osd-volume") {
    invoke<Prefs>("set_osd_volume", { volume: Number(t.value) }).then((p) => ((prefs = p), syncOsdVolume(), invoke("test_osd_sound")));
  } else if (NOTIFY_CFG.includes(t.id)) {
    saveNotifyCfg();
    syncNotifyRows();
  } else if (t.id === "notify-full" || t.id === "notify-low") {
    syncNotifyRows();
    invoke<Prefs>("set_notify", { which: t.id === "notify-full" ? "full" : "low", enabled: t.checked })
      .then((p) => (prefs = p))
      .catch((err) => say(String(err), "err"));
  } else if (t.id === "saver" || t.id === "remind" || t.id === "stats-on") {
    const which = t.id === "stats-on" ? "stats" : t.id;
    invoke<Prefs>("set_feature", { which, enabled: t.checked })
      .then((p) => {
        prefs = p;
        if (which === "stats") loadUsage();
      })
      .catch((err) => say(String(err), "err"));
  } else if (t.id === "remind-at" && t.value) {
    const [h, m] = t.value.split(":").map(Number);
    invoke<Prefs>("set_remind_at", { minutes: h * 60 + m }).then((p) => (prefs = p)).catch((err) => say(String(err), "err"));
  } else if (t.dataset.rulePreset) {
    const i = Number(t.dataset.rulePreset);
    setRules(prefs!.rules.map((r, k) => (k === i ? { ...r, preset: t.value } : r)));
  }
});

// extras sliders: live number while dragging (the edit lands on change)
$("extras").addEventListener("input", (e) => {
  const t = e.target as HTMLInputElement;
  if (t.dataset.extraOpt) {
    const step = scaleOf(caps()?.extras.find((x) => x.key === t.dataset.extraOpt))?.[Number(t.value)];
    paintRange(t);
    if (step) document.querySelector(`[data-extra-out="${CSS.escape(t.dataset.extraOpt)}"]`)!.textContent = step[1];
    return;
  }
  const key = t.dataset.extraRng;
  const k = caps()?.extras.find((x) => x.key === key)?.kind;
  if (!key || k?.type !== "slider") return;
  paintRange(t);
  document.querySelector(`[data-extra-out="${CSS.escape(key)}"]`)!.textContent = withUnit(t.value, k.unit);
});

// DPI box: arrow keys walk the valid values (steps can differ per range), the browser's own step would snap back
$("stages").addEventListener("keydown", (e) => {
  const t = e.target as HTMLInputElement;
  if (!t.dataset.dpi || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
  e.preventDefault();
  t.value = String(stepDpi(Number(t.value), e.key === "ArrowUp" ? 1 : -1));
  t.dispatchEvent(new Event("change", { bubbles: true }));
});

$("debounce").addEventListener("input", (e) => {
  $("deb-out").textContent = `${debSnap(Number((e.target as HTMLInputElement).value))} ms`;
});

// ---- DPI sliders: log scale (so 400–1600 get as much room as 6400–26000), 100 DPI steps
// the slider starts at 10 DPI on a mouse that goes down to 1: half of it would be for 1 to 224 DPI (typing still takes 1)
const sliderMin = () => Math.max(10, dpiMin());
const dpiToPos = (d: number) => Math.max(0, Math.round((Math.log(d / sliderMin()) / Math.log(maxDpi() / sliderMin())) * 1000));
const posToDpi = (p: number) => {
  return snapDpi(sliderMin() * Math.exp((p / 1000) * Math.log(maxDpi() / sliderMin())));
};
let dpiDrag: number | null = null;
$("stages").addEventListener("pointerdown", (e) => {
  const r = (e.target as HTMLElement).closest<HTMLInputElement>(".dpi-range");
  if (r) dpiDrag = Number(r.dataset.dpiRange);
});
window.addEventListener("pointerup", () => {
  if (dpiDrag == null) return;
  dpiDrag = null;
  render(); // rebuild rows now that the drag is over (and let auto apply run)
});
$("stages").addEventListener("input", (e) => {
  const r = e.target as HTMLInputElement;
  if (!r.classList.contains("dpi-range")) return;
  const i = Number(r.dataset.dpiRange);
  const d = posToDpi(Number(r.value));
  // live update without rebuilding the list: the number box, the fill, the header
  const v = view();
  if (!v || (draft ?? v).settings.dpi[i] === d) return paintRange(r);
  if (!draft) (draft = structuredClone(v)), (draftProfile = dev?.profile ?? null);
  draft.settings.dpi[i] = d;
  const box = r.parentElement!.querySelector<HTMLInputElement>("[data-dpi]")!;
  box.value = String(d);
  box.classList.remove("bad");
  paintRange(r);
  slideTick(r);
  renderHeader();
  renderFooter();
});

$("profile-name").addEventListener("input", (e) => editStored((s) => (s.name = (e.target as HTMLInputElement).value)));

window.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !$<HTMLButtonElement>("apply").disabled) apply();
});

// a short animation when the dongle / cable is pulled out or plugged in (Windows already plays its own sound)
let linkT = 0;
function linkAnim(on: boolean) {
  const b = document.body;
  b.classList.remove("link-in", "link-out");
  void b.offsetWidth; // restart the animation if it is already running
  b.classList.add(on ? "link-in" : "link-out");
  clearTimeout(linkT);
  linkT = window.setTimeout(() => b.classList.remove("link-in", "link-out"), 1400);
}
const linked = (d: DevState | null) => !!d && d.connected && !d.official_app;

listen<DevState>("state", (e) => {
  const wasLinked = dev ? linked(dev) : null;
  if (wasLinked !== null && wasLinked !== linked(e.payload)) linkAnim(linked(e.payload));
  const before = JSON.stringify(dev?.battery);
  const cfgBefore = JSON.stringify([dev?.settings, dev?.buttons, dev?.light, dev?.stored]);
  const moved = dev?.caps?.id === e.payload.caps?.id && dev?.profile !== e.payload.profile;
  const newMouse = isOther(dev, e.payload);
  const kept = moved && !newMouse && e.payload.settings ? carryDraft(e.payload) : null;
  const hadEdits = (settingsDirty() && !kept) || buttonsDirty() || storedDirty();
  // an unapplied edit belongs to the mouse it was made on: drop it when another mouse (or none) takes over
  if (draft && (newMouse || (dev?.profile !== e.payload.profile && !!dev?.stored === !!e.payload.stored && !sending) || !e.payload.settings)) draft = null;
  if (kept) (draft = kept), (draftProfile = e.payload.profile ?? null);
  // the profile button on the mouse itself was pressed while something was being edited
  if (!busy && !newMouse && dev?.profile && e.payload.profile && dev.profile !== e.payload.profile && (hadEdits || lightDirty()))
    say(`Mouse pindah ke profil ${e.payload.profile}. Perubahan yang belum disimpan dibatalkan.`, "info");
  take(e.payload);
  if (newMouse) loadPrefs(); // macros are kept per mouse
  if (JSON.stringify(e.payload.battery) !== before) loadBattery();
  // any write (here, from the tray, a preset, the battery saver) adds a history entry
  if (JSON.stringify([e.payload.settings, e.payload.buttons, e.payload.light, e.payload.stored]) !== cfgBefore) {
    loadUndo();
    if (prefs) renderOnboardState(prefs, dev);
    setMacroDev(dev);
  }
  render();
});

// button map: hovering a row lights its part of the mouse drawing and the other way round;
// clicking a part opens its dropdown
function highlight(slot: string | null) {
  document.querySelectorAll<Element>("#mouse-svg [data-slot], #buttons li[data-slot]").forEach((el) =>
    el.classList.toggle("hl", slot != null && el.getAttribute("data-slot") === slot),
  );
}
document.querySelector(".btnmap")!.addEventListener("mouseover", (e) => {
  const el = (e.target as Element).closest("[data-slot]");
  highlight(el?.getAttribute("data-slot") ?? null);
});
document.querySelector(".btnmap")!.addEventListener("mouseleave", () => highlight(null));
$("mouse-svg").addEventListener("click", (e) => {
  e.stopPropagation();
  const slot = (e.target as Element).closest("[data-slot]")?.getAttribute("data-slot");
  const btn = slot && document.querySelector<HTMLButtonElement>(`#buttons .bsel[data-btn="${slot}"]`);
  if (btn) openMenu(btn);
});

// ---- button action menu: normal actions on the left, saved onboard macros on the right
const menu = document.createElement("div");
menu.className = "bmenu";
menu.hidden = true;
document.body.append(menu);
let menuFor: HTMLButtonElement | null = null;

function openMenu(anchor: HTMLButtonElement) {
  const slot = Number(anchor.dataset.btn);
  const cur = layerOn() ? storedView()?.gshift[slot] : (draft ?? dev)?.buttons?.[slot];
  if (!cur || !live()) return;
  const item = (val: string, label: string, on: boolean) => `<button data-pick="${val}" class="${on ? "on" : ""}">${label}</button>`;
  // an action the list doesn't have (set in the official app) shows on top: it stays until something else is picked
  const listed = cur[0] === 0x10 || cur[0] === 0x70 || actionsFor(caps()).some((a) => sameButton(a.code, cur));
  const custom = listed ? "" : `<button class="on" disabled>${esc(actionLabel(cur))}</button><span class="bm-sep"></span>`;
  const actions = custom + actionsFor(caps())
    .map((a, k) => ({ ...a, k })) // the number stays the place in the full list
    .filter((a) => !refused(caps(), slot, a.code))
    .map((a, at, all) => `${a.group && a.group !== all[at - 1]?.group ? `<h6>${esc(a.group)}</h6>` : ""}${item(`a${a.k}`, esc(a.label), sameButton(a.code, cur))}`)
    .join("");
  const bound = (s: number) => cur[0] === 0x70 && cur[1] === s;
  const mode = (s: number) => (bound(s) ? ` <small>${actionLabel(cur).replace(/^.*\(/, "(")}</small>` : "");
  // autoclicker (slot 10, no number; right, middle and side buttons only) first, then every macro slot; an empty slot opens the Macro tab to fill it
  const ac = caps()?.onboard_autoclick === false || slot > 4 ? "" : prefs?.onboard
    ? item("ac", `<span class="bm-ac">⟳</span>Autoclicker${mode(ONBOARD_SLOT)}`, bound(ONBOARD_SLOT))
    : item("goto-ac", `<span class="bm-ac">⟳</span>Autoclicker <small>atur dulu →</small>`, false).replace("<button", '<button class="empty"');
  const slots = Array.from({ length: userSlots(dev) }, (_, s) => {
    if (caps()?.macro_slot_is_button && s !== slot) return ""; // each button has its own slot
    const m = prefs?.macros?.[s];
    return m
      ? item(`m${s}`, `<i class="tag">${s + 1}</i>${esc(m.name)}${mode(s)}`, bound(s))
      : `<button data-pick="goto-m${s}" class="empty"><i class="tag">${s + 1}</i>kosong <small>buat →</small></button>`;
  }).join("");
  // a keyboard key / shortcut: press it in the small capture box that opens next
  const kb = item("kb", `<span class="bm-ac">⌨</span>Tombol keyboard…${cur[0] === 0x10 ? ` <small>${esc(comboName(cur[1], cur[2]))}</small>` : ""}`, cur[0] === 0x10);
  menu.innerHTML = `<div class="bm-col ${actionsFor(caps()).length > 20 ? "wide" : ""}">${actionsFor(caps())[0]?.group ? "" : "<h6>Fungsi tombol</h6>"}${actions}${caps()?.no_key_combos ? "" : `<span class="bm-sep"></span>${kb}`}</div>
    ${caps()?.macros === false ? "" : `<div class="bm-col bm-macro"><h6>Macro onboard</h6>${ac && `${ac}<span class="bm-sep"></span>`}${slots}</div>`}`;
  menu.hidden = false;
  menu.querySelector(".bm-col button.on")?.scrollIntoView({ block: "nearest" });
  menuFor = anchor;
  anchor.classList.add("open");
  // under the button, right edges aligned; flip above when there's no room below
  const r = anchor.getBoundingClientRect();
  const [mw, mh] = [menu.offsetWidth, menu.offsetHeight]; // not getBoundingClientRect: it opens at 96%, still growing
  const top = r.bottom + 4 + mh > innerHeight - 8 ? Math.max(8, r.top - 4 - mh) : r.bottom + 4;
  menu.style.top = `${top}px`;
  menu.style.left = `${Math.max(8, Math.min(r.right - mw, innerWidth - mw - 8))}px`;
}

function closeMenu() {
  menu.hidden = true;
  menuFor?.classList.remove("open");
  menuFor = null;
}

$("buttons").addEventListener("click", (e) => {
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>(".bsel");
  if (!b) return;
  e.stopPropagation();
  if (menuFor === b) closeMenu();
  else (closeMenu(), openMenu(b));
});
menu.addEventListener("click", (e) => {
  e.stopPropagation();
  const pick = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-pick]")?.dataset.pick;
  if (!pick || !menuFor) return;
  const slot = Number(menuFor.dataset.btn);
  const anchor = menuFor;
  const at = layerOn();
  closeMenu();
  if (pick === "kb") {
    captureKey(anchor, (mods, usage) => {
      setButton(slot, [0x10, mods, usage, 0], at);
    });
  } else if (pick.startsWith("goto-m")) {
    document.querySelector<HTMLButtonElement>('[data-tab="macro"]')?.click();
    selectMacroSlot(Number(pick.slice(6)));
  } else if (pick === "goto-ac") {
    document.querySelector<HTMLButtonElement>('[data-tab="autoclick"]')?.click();
    showMode("onboard");
  } else if (pick === "ac") {
    const hold = prefs?.onboard?.hold ?? true;
    edit((d) => (d.buttons[slot] = [0x70, ONBOARD_SLOT, 1, hold ? 2 : 3])); // same mode as saved in the Autoclicker tab
  } else if (pick.startsWith("m")) {
    const modes = caps()?.macro_modes;
    const mode = !modes?.length || modes.includes(0) ? 0 : modes[0];
    // where the play mode belongs to the macro, it plays the way the other button already plays it
    const n = Number(pick.slice(1));
    const twin = caps()?.macro_one_mode ? view()?.buttons.find((b, i) => i !== slot && b[0] === 0x70 && b[1] === n) : undefined;
    setButton(slot, twin ? [...twin] : [0x70, n, 1, mode]); // macro, once per press where the mouse can
  } else {
    const a = actionsFor(caps())[Number(pick.slice(1))];
    // easy to press by accident: ask once, when it is picked
    if (a && /^(Matikan|Tidurkan) PC$/.test(a.label)) {
      const off = a.label === "Matikan PC";
      const text = off ? "Sekali tombol ini ditekan, PC langsung mati. Pekerjaan yang belum disimpan bisa hilang." : "Sekali tombol ini ditekan, PC langsung tidur.";
      return void ask(text, { title: off ? "Pasang Matikan PC?" : "Pasang Tidurkan PC?", ok: "Pasang", danger: true }).then((yes) => yes && live() && edit((d) => (d.buttons[slot] = [...a.code] as Button)));
    }
    if (a) setButton(slot, [...a.code] as Button);
  }
});
document.addEventListener("click", () => menuFor && closeMenu());

// ---- "Tombol keyboard…": press a key or a shortcut, it becomes [0x10, mods, usage, 0] (official Hub format)
const kbBox = document.createElement("div");
kbBox.className = "kbcap";
kbBox.hidden = true;
document.body.append(kbBox);
let kbDone: ((mods: number, usage: number) => void) | null = null;
let kbSolo = ""; // a modifier pressed alone (released without another key) becomes the key itself

/** Keys in one shortcut, modifiers included; a driver that does not say refuses what it can't take. */
const comboMax = () => caps()?.combo_max_keys || 9;

function captureKey(anchor: HTMLElement, done: (mods: number, usage: number) => void) {
  kbDone = done;
  kbSolo = "";
  const one = comboMax() === 1;
  kbBox.innerHTML = `<b>${one ? "Tekan satu tombol" : "Tekan tombol atau shortcut"}</b><span class="kb-keys" id="kb-keys">…</span>
    <small>${one ? "Mouse ini hanya bisa satu tombol, misalnya F5 atau Ctrl. Esc untuk batal." : "Contoh: F5, Ctrl+C, Alt+Tab. Esc untuk batal."}</small><button id="kb-cancel">Batal</button>`;
  kbBox.hidden = false;
  const r = anchor.getBoundingClientRect();
  const [bw, bh] = [kbBox.offsetWidth, kbBox.offsetHeight];
  kbBox.style.top = `${Math.min(r.bottom + 4, innerHeight - bh - 8)}px`;
  kbBox.style.left = `${Math.max(8, Math.min(r.right - bw, innerWidth - bw - 8))}px`;
  $("kb-cancel").onclick = () => endCapture();
}
function endCapture() {
  kbBox.hidden = true;
  kbDone = null;
}
window.addEventListener(
  "keydown",
  (e) => {
    if (!kbDone) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    if (e.code === "Escape" && !modsOf(e)) return endCapture();
    if (isModifier(e.code)) {
      kbSolo = e.code;
      $("kb-keys").textContent = comboName(modsOf(e), 0) + (comboMax() > 1 ? "+…" : "");
      return;
    }
    kbSolo = "";
    const usage = usageOf(e);
    if (!usage) {
      $("kb-keys").textContent = "Tombol ini tidak didukung";
      return play("err");
    }
    const max = comboMax();
    if ([1, 2, 4, 8].filter((m) => modsOf(e) & m).length + 1 > max) {
      // stay open: the next try counts
      $("kb-keys").textContent = max === 1 ? "Bukan kombinasi, satu tombol saja" : `Maksimal ${max} tombol`;
      return play("err");
    }
    const done = kbDone;
    endCapture();
    done(modsOf(e), usage);
  },
  true,
);
window.addEventListener(
  "keyup",
  (e) => {
    if (!kbDone) return;
    e.preventDefault();
    if (kbSolo && e.code === kbSolo) {
      // e.g. just "Shift": the modifier key itself, with no extra modifier bits
      const done = kbDone;
      endCapture();
      done(0, HID[kbSolo]);
    }
  },
  true,
);
kbBox.addEventListener("click", (e) => e.stopPropagation());
document.addEventListener("click", () => kbDone && endCapture());
document.addEventListener("keydown", (e) => e.key === "Escape" && menuFor && closeMenu());
window.addEventListener("resize", () => menuFor && closeMenu());
document.querySelector("main")!.addEventListener("scroll", () => menuFor && closeMenu());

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
    if ((p.macros ?? []).some((m, i) => macroOn(i) && JSON.stringify(m) !== JSON.stringify(prefs?.macros?.[i] ?? null))) macrosNew = true;
    prefs = p;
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
  busy: () => busy,
  onDev: (st) => {
    take(st);
    render();
    loadUndo();
  },
});

initAutoclick({
  auto: () => ui.autoApply,
  invoke,
  say,
  run,
  live,
  onPrefs: (p) => {
    prefs = p;
    renderAutoclick(p, dev, p.autoclick_running);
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
  dev = await invoke<DevState>("get_state");
  supported = await invoke<Supported[]>("supported_mice").catch(() => []);
  render();
  loadPrefs();
  loadBattery();
  loadUndo();
  if (live() && !dev.settings) refresh();
})();
