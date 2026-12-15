import { invoke, listen, win } from "./api";
import { ask } from "./dialog";
import { ACTIONS, BUTTON_NAMES, DEFAULT_BUTTONS, REMAPPABLE, actionLabel, sameButton } from "./actions";
import { renderBattery, hoursText, batteryStats, agoText, calibText, chargeBy } from "./battery";
import { numLocale } from "./i18n";
import { initTester, rangeLabel, rangeSeg, RANGE_SECS, renderUsage, setDebounceAdvice, type Range } from "./stats";
import { ONBOARD_SLOT, initAutoclick, renderAutoclick, renderOnboardState, setRunning, showMode } from "./autoclick";
import { USER_SLOTS, initMacro, refreshMacroAuto, renderMacro, selectMacroSlot, setMacroDev } from "./macro";
import { initCursor, loadCursors } from "./cursor";
import { setMacroNames } from "./actions";
import { initSounds, initUiSettings, paintRange, play, saveUi, slideTick, ui } from "./sound";
import { initSelects } from "./select";
import { initSmoothScroll } from "./smooth";
import { initTooltips } from "./tooltip";
import { initSmoothDetails } from "./details";
import { initTimePickers } from "./timepick";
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
  DPI_MIN, DPI_STEP, RATES_HZ,
  type AppRule, type Caps, type Supported, type BatteryInfo, type Button, type DevState, type Prefs, type Settings, type Snap, type Usage,
} from "./types";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;

// ---- own title bar: the header drags the window (double click = maximize), buttons top right
const MAX_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="0.5" width="9" height="9" /></svg>';
const RESTORE_ICON = '<svg viewBox="0 0 10 10"><rect x="0.5" y="2.5" width="7" height="7" /><path d="M2.5 2.5V0.5h7v7h-2" /></svg>';
document.querySelector("header.top")!.addEventListener("mousedown", (e) => {
  const ev = e as MouseEvent;
  if (ev.button !== 0 || (ev.target as HTMLElement).closest("button, input, select, a")) return;
  if (ev.detail === 2) win.toggleMaximize();
  else win.drag();
});
$("wc-min").addEventListener("click", () => win.minimize());
$("wc-max").addEventListener("click", () => win.toggleMaximize());
$("wc-close").addEventListener("click", () => win.close());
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
let draft: { settings: Settings; buttons: Button[] } | null = null;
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
const maxDpi = () => {
  const lr = limRanges();
  return lr ? lr[lr.length - 1].max : dev?.firmware?.max_dpi ?? caps()?.dpi_max ?? 12000;
};
/** A polling rate this connection takes (e.g. over the cable some mice stay at 1000 Hz). */
const rateOk = (hz: number) => limits()?.rates_hz == null || limits()!.rates_hz!.includes(hz);
/** Fixed debounce values for this mouse: the per-mouse list wins (ATK models without 0). */
const debOpts = () => limits()?.debounce_opts ?? caps()?.debounce_opts ?? [];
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

function edit(fn: (d: { settings: Settings; buttons: Button[] }) => void) {
  const v = view();
  if (!v) return;
  draft ??= structuredClone(v);
  fn(draft);
  render();
}

function settingsDirty(): boolean {
  if (!draft || !dev?.settings) return false;
  return JSON.stringify(draft.settings) !== JSON.stringify(dev.settings);
}
function buttonsDirty(): boolean {
  if (!draft || !dev?.buttons) return false;
  return draft.buttons.some((b, i) => !sameButton(b, dev!.buttons![i]));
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
  const model = dev?.firmware?.model ?? caps()?.name ?? "Wispmouse";
  $("model").textContent = model.toUpperCase();
  $("model").title = model; // the full name when it ends in "…"
  const link = $("link");
  let state = "off";
  if (dev?.official_app) link.textContent = "app resmi terbuka";
  else if (!dev?.connected) link.textContent = "tidak terhubung";
  else if (dev.caps && !dev.caps.settings) (link.textContent = `${dev.mode ?? ""} · terdeteksi`), (state = "on");
  else if (!dev.responding) (link.textContent = `${dev.mode ?? ""} · Nyalakan mouse-mu`), (state = "sleep");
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
  const est = battery?.estimate_hours ?? null;
  const cal = est == null && !charging && pct != null ? calibText(battery?.calib ?? null) : null;
  const note = $("bat-note");
  note.textContent = charging ? "mengisi daya" : est != null && pct != null ? `${hoursText(est)} lagi` : cal ? "menghitung…" : "";
  const by = !charging && pct != null && battery ? chargeBy(battery.samples, pct, prefs?.low_at[0] ?? 20) : null;
  if (cal) note.dataset.tip = `${cal.line}\n${cal.tip}`; // two lines, each translated on its own
  else if (by) note.dataset.tip = `${by.label}: ${by.when}\n${by.sub}`;
  else delete note.dataset.tip;

  const shown = gone ? null : s;
  const v = shown ? shown.dpi[shown.active_stage - 1] ?? 0 : null; // stage 0 (unknown) → "?"
  setVal("dpi-val", v == null ? "–" : dpiText(v));
  $("dpi-sub").textContent = shown && shown.dpi_count > 1 ? `stage ${stageText(shown)}/${shown.dpi_count}` : "";
  setVal("hz-val", shown ? String(rates()[shown.rate_idx - 1] ?? "?") : "–");
  // what the numbers mean, in the info box
  const hz = shown ? rates()[shown.rate_idx - 1] : null;
  if (v) $("dpi-val").dataset.tip = dpiTip(v);
  else delete $("dpi-val").dataset.tip;
  if (hz) $("hz-val").dataset.tip = hzTip(hz);
  else delete $("hz-val").dataset.tip;
}

let tourAsked = false;
let lastExtras = "";
let lastErr: string | null = null;

function renderBody() {
  const v = view();
  const blocker = $("blocker");
  let msg = "";
  if (!dev) msg = "Memuat…";
  else if (dev.official_app) msg = `App ${caps()?.official_app ?? "SPIRIT"} resmi sedang terbuka. Tutup dulu supaya tidak bentrok, lalu coba lagi.`;
  // the driver's reason (dev.error) wins: e.g. a receiver that is there but answers oddly is not "plug it in"
  else if (!dev.connected) msg = dev.error ? `Mouse tidak terhubung: ${dev.error}` : "Mouse tidak terhubung. Colokkan dongle 2.4 GHz atau kabel USB.";
  else if (dev.caps && !dev.caps.settings)
    msg = `${dev.firmware?.model ?? dev.caps.name} terdeteksi. Pengaturannya belum bisa diubah dari Wispmouse (driver masih dibuat). Statistik, autoclicker software, popup, dan tes double-click tetap jalan.`;
  // connected but settings not readable: say why (dev.error from the driver) instead of "reading…" forever
  else if (!v) msg = dev.error ?? (!dev.responding ? "Mouse tidak merespon. Gerakkan mouse untuk membangunkannya, lalu coba lagi." : "Membaca setting…");
  blocker.hidden = !msg;
  // settings on screen: a driver error (a failed write from the tray, saver, app rule or preset) still shows, once, in the title strip
  const err = dev?.error ?? null;
  if (!msg && err && err !== lastErr) say(err, "err");
  lastErr = err;
  // detected only: the tabs that work without settings (stats, software autoclicker, battery) stay open
  const detected = !!dev?.connected && !!dev.caps && !dev.caps.settings;
  blocker.dataset.why = dev && !dev.connected && !dev.official_app ? "unplugged" : detected ? "detected" : "";
  $("blocker-msg").textContent = msg;
  $("retry").hidden = !dev || dev.official_app || !dev.connected || (!!dev.caps && !dev.caps.settings);
  renderSupported(!!dev && !dev.connected && !dev.official_app);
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
    const single = s.dpi_count === 1;
    $("stages").classList.toggle("single", single);
    $("dpi-title").textContent = single ? "DPI" : "Stage DPI";
    $("dpi-hint").hidden = single;
    $("stages").innerHTML = s.dpi
      .slice(0, s.dpi_count)
      .map((d, i) => {
        const active = !single && s.active_stage === i + 1;
        return `<li class="${active ? "active" : ""}">
          ${single ? "" : `<button class="num" data-stage="${i + 1}" title="Jadikan stage aktif">${String(i + 1).padStart(2, "0")}</button>`}
          <input type="number" data-dpi="${i}" value="${d > 0 ? d : ""}" placeholder="?" aria-label="DPI stage ${i + 1}" title="${d > 0 ? "" : "DPI stage ini tidak terbaca; dibiarkan seperti di mouse"}" min="${dpiMin()}" max="${maxDpi()}" step="any" class="${dpiBad(d, i) ? "bad" : ""}" />
          <input type="range" class="dpi-range" data-dpi-range="${i}" min="0" max="1000" value="${dpiToPos(clampDpi(d))}" aria-label="DPI stage ${i + 1}" />
        </li>`;
      })
      .join("");
    $("stages").querySelectorAll<HTMLInputElement>(".dpi-range").forEach(paintRange);
  }

  $("rate").innerHTML = rates().map((hz, i) =>
    rateOk(hz)
      ? `<button data-rate="${i + 1}" data-tip="${hzTip(hz)}" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`
      : `<button disabled title="Tidak tersedia di koneksi ini" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`,
  ).join("");

  // debounce: fixed values as a button row when the driver lists them, otherwise the free slider
  const opts = debOpts();
  $("deb-free").hidden = opts.length > 0;
  $("deb-opts").innerHTML = opts
    .map((ms) => `<button data-deb="${ms}" class="${s.debounce_ms === ms ? "on" : ""}">${ms}</button>`)
    .join("");
  const deb = $<HTMLInputElement>("debounce");
  if (document.activeElement !== deb) deb.value = String(s.debounce_ms === DEB_KEEP ? 0 : s.debounce_ms);
  paintRange(deb);
  $("deb-out").textContent = `${debText(s.debounce_ms)} ms`;

  $("scroll").innerHTML = [
    ["0", "Normal", !s.scroll_reversed],
    ["1", "Terbalik", s.scroll_reversed],
  ]
    .map(([val, label, on]) => `<button data-scroll="${val}" class="${on ? "on" : ""}">${label}</button>`)
    .join("");

  // mouse-specific settings from the driver (LOD, motion sync, sleep, ...): one row of choices each
  const exHtml = (caps()?.extras ?? [])
    .map((x) => {
      const cur = s.extras?.[x.key];
      const k = x.kind;
      if (k?.type === "slider") {
        const v = cur ?? k.min;
        return `<div class="extra slider"><span>${esc(x.label)}</span><input type="range" class="ex-range" data-extra-rng="${esc(x.key)}" min="${k.min}" max="${k.max}" step="${k.step}" value="${v}" aria-label="${esc(x.label)}" /><output data-extra-out="${esc(x.key)}">${cur === undefined ? "–" : `${v}${k.unit ? ` ${esc(k.unit)}` : ""}`}</output></div>`;
      }
      // short lists as a button row, long ones (sleep timers) as a dropdown
      const ctl =
        x.options.length > 5
          ? `<select data-extra-sel="${esc(x.key)}">${cur === undefined ? "<option selected disabled>–</option>" : ""}${x.options
              .map(([val, label]) => `<option value="${val}"${cur === val ? " selected" : ""}>${esc(label)}</option>`)
              .join("")}</select>`
          : `<div class="seg">${x.options
              .map(([val, label]) => `<button data-extra="${esc(x.key)}" data-val="${val}" class="${cur === val ? "on" : ""}">${esc(label)}</button>`)
              .join("")}</div>`;
      return `<div class="extra"><span>${esc(x.label)}</span>${ctl}</div>`;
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
  $("buttons").innerHTML = [1, 2, 4, 3]
    .filter((i) => names[i])
    .map((i, n) => {
      const b = v.buttons[i];
      // short names here: the drawing next to the list shows which ones sit on the side
      const short = own.length ? own[i] : ["", "Kanan", "Tengah", "Belakang", "Depan"][i];
      const name = `<span class="bname" title="${esc(names[i])}"><i class="tag">${n + 1}</i>${esc(short)}</span>`;
      return `<li data-slot="${i}">${name}<button class="bsel" data-btn="${i}"><span>${esc(actionLabel(b))}</span><i>▾</i></button></li>`;
    })
    .join("");

  const locked = v.buttons.map((b, i) => [i, b] as const).filter(([i]) => !REMAPPABLE.includes(i) && names[i]);
  const lockedEl = $("locked");
  lockedEl.textContent = `Terkunci: ${locked.map(([i]) => names[i]).join(" · ")}`;
  lockedEl.title = locked.map(([i, b]) => `${names[i]}: ${actionLabel(b)}`).join("\n");
}

function renderFooter() {
  const dirty = settingsDirty() || buttonsDirty();
  const anyBad = !!draft && draft.settings.dpi.slice(0, draft.settings.dpi_count).some((d, i) => dpiBad(d, i));
  $<HTMLButtonElement>("apply").disabled = !dirty || anyBad || busy || !live();
  $<HTMLButtonElement>("revert").disabled = !draft || busy;
  const u = $<HTMLButtonElement>("undo");
  const lastIssue = undo.length ? fitIssue(undo[0].settings, undo[0].driver) : null;
  u.disabled = !undo.length || busy || !live() || !dev?.caps?.settings || !dev.settings || !!lastIssue;
  u.title = !undo.length
    ? "Belum ada perubahan untuk diurungkan"
    : lastIssue
      ? `Perubahan terakhir tidak bisa dikembalikan di mouse ini: ${lastIssue}`
      : `Kembalikan ke: ${snapText(undo[0])} (${timeText(undo[0].t)})`;
  $<HTMLButtonElement>("export").disabled = busy || !dev?.settings;
  $<HTMLButtonElement>("import").disabled = busy || !live() || !dev?.caps?.settings || !view();
  // nothing to apply on a mouse that is only detected
  $<HTMLInputElement>("auto-apply").disabled = !!dev?.caps && !dev.caps.settings;
  document.body.classList.toggle("dirty", dirty);
  document.body.classList.toggle("busy", busy);
  document.body.classList.toggle("auto-apply", ui.autoApply);
  $<HTMLInputElement>("auto-apply").checked = ui.autoApply;
  document.querySelectorAll<HTMLInputElement>(".auto-toggle").forEach((x) => (x.checked = ui.autoApply));
  // auto apply: send a short moment after the last change (so typing a DPI or dragging the slider sends once)
  clearTimeout(autoTimer);
  // a draft the mouse rejected is not re-sent on its own (that would loop); the next edit or a manual Apply tries again
  if (ui.autoApply && dirty && !anyBad && !busy && live() && dpiDrag == null && JSON.stringify(draft) !== failedDraft)
    autoTimer = window.setTimeout(apply, 700);
}
let autoTimer = 0;
/** JSON of the last draft whose apply failed */
let failedDraft = "";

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
          has.rates ? `<i>${rates()[s.rate_idx - 1] ?? "?"} Hz</i>` : "",
          has.stages ? `<i>stage ${stageText(s)}</i>` : "",
          has.debounce ? `<i>debounce ${debText(s.debounce_ms)} ms</i>` : "",
          has.scroll && s.scroll_reversed ? `<i>scroll terbalik</i>` : "",
          // buttons that differ from the factory layout
          ...REMAPPABLE.filter((i) => caps()?.buttons !== false && !otherMouse(p.driver) && !sameButton(p.buttons[i], DEFAULT_BUTTONS[i])).map(
            (i) => `<i class="good">${BUTTON_NAMES[i]} → ${actionLabel(p.buttons[i])}</i>`,
          ),
        ].join("");
        const used = prefs!.rules.filter((r) => r.preset === p.name).length;
        const issue = fitIssue(p.settings, p.driver);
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
function fitIssue(s: Settings, driver?: string): string | null {
  const cur = dev?.settings;
  const c = caps();
  if (!cur || !c) return null;
  // 0 (DPI, rate, stage) / 255 (debounce) = "unknown, leave as is": fine on the same model; from another model only
  // when this mouse is unknown in that slot too
  const other = otherMouse(driver);
  // a multi-stage preset on a single-DPI mouse: its active stage's DPI goes into the one slot
  const single = cur.dpi_count === 1 && s.dpi_count !== 1;
  if (s.dpi_count !== cur.dpi_count && !single) return `dibuat untuk mouse dengan ${s.dpi_count} stage DPI, mouse ini ${cur.dpi_count}`;
  if (s.active_stage > s.dpi_count || (other && s.active_stage < 1 && cur.active_stage >= 1)) return "stage aktifnya tidak ada di mouse ini";
  const slots: [number, number][] = single
    ? s.active_stage < 1 ? [] : [[s.dpi[s.active_stage - 1], cur.dpi[0]]]
    : s.dpi.slice(0, s.dpi_count).map((d, i) => [d, cur.dpi[i]]);
  for (const [d, has] of slots) {
    if (d === 0 && other && has !== 0) return "ada DPI stage yang tidak terbaca di mouse asalnya";
    if (d !== 0 && d !== has && !dpiValid(d)) return `DPI ${d} tidak didukung mouse ini`;
  }
  if (c.rates_hz.length && (s.rate_idx > c.rates_hz.length || (other && s.rate_idx < 1 && cur.rate_idx >= 1) || (s.rate_idx >= 1 && !rateOk(c.rates_hz[s.rate_idx - 1]))))
    return "polling rate-nya tidak didukung mouse ini";
  if (c.debounce_max === 0) return null; // no debounce control on this mouse: the stored value is not used
  if (s.debounce_ms === DEB_KEEP) return other && cur.debounce_ms !== DEB_KEEP ? "debounce-nya tidak terbaca di mouse asalnya" : null;
  const opts = debOpts();
  if (s.debounce_ms !== cur.debounce_ms && (s.debounce_ms > c.debounce_max || (opts.length > 0 && !opts.includes(s.debounce_ms))))
    return `debounce ${s.debounce_ms} ms tidak didukung mouse ini`;
  return null;
}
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
    has.rates ? `${rates()[st.rate_idx - 1] ?? "?"} Hz` : "",
    has.stages ? `stage ${stageText(st)}` : "",
    has.debounce ? `debounce ${debText(st.debounce_ms)} ms` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  if (dev?.buttons && s.buttons.some((b, i) => !sameButton(b, dev!.buttons![i]))) text += " · tombol beda";
  return text;
}

/** Settings can be written to the connected mouse right now (not detected-only, settings read). */
const writable = () => live() && !busy && !!dev?.caps?.settings && !!dev?.settings;

function renderUndo() {
  const can = writable();
  $("undo-list").innerHTML =
    undo
      .map(
        (s, i) => {
          const issue = fitIssue(s.settings, s.driver);
          const other = otherMouse(s.driver) ? " · mouse lain" : "";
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
        macros: c.macros, onboard: c.onboard_autoclick, battery: c.battery && !dev?.battery_none, reset: c.reset, extras: c.extras.length > 0,
        settings: c.settings,
        // battery saver drops 1000 Hz to 500 Hz: needs a battery and both rates
        saver: c.battery && !dev?.battery_none && c.rates_hz.includes(500) && c.rates_hz.includes(1000),
      }
    : {};
  // no mouse seen yet: show everything except the per-mouse Sensor panel (it has nothing to list)
  document
    .querySelectorAll<HTMLElement>("[data-cap]")
    .forEach((el) => el.classList.toggle("cap-off", c ? !has[el.dataset.cap!] : el.dataset.cap === "extras"));
  // tray number: "battery %" means nothing on a mouse without a battery reading
  const trayBat = document.querySelector<HTMLOptionElement>('#tray-shows option[value="battery"]')!;
  trayBat.disabled = !!c && !has.battery;
  trayBat.title = trayBat.disabled ? "Mouse ini tidak melaporkan baterai" : "";
  if (c) $<HTMLInputElement>("debounce").max = String(c.debounce_max || 20);
  setDebounceAdvice(!c || c.debounce_max > 0);
  // the onboard clicker was picked on a mouse that had one: back to the software mode on a mouse without it
  if (c && !c.onboard_autoclick && document.querySelector('[data-ac-mode="onboard"].on')) showMode("soft");
  $("deb-max").textContent = `${c?.debounce_max || 20} ms · anti double-click`;
  // a hidden tab that is open (e.g. Macro on a mouse without macros) goes back to the Mouse tab
  const tab = document.querySelector<HTMLElement>(`#tabs button[data-tab="${document.body.dataset.tab}"]`);
  if (tab?.classList.contains("cap-off")) showTab("mouse");
}

let supported: Supported[] = [];
/** Brand family by driver id prefix; a new driver without a match lands in "Lainnya". */
const BRANDS: [RegExp, string][] = [
  [/^(spirit|aero|iris|nova|atlas|icarus)/, "Press Play"],
  [/^atk/, "ATK / VXE"],
  [/^logitech/, "Logitech"],
  [/^razer/, "Razer"],
  [/^steelseries/, "SteelSeries"],
  [/^(vortex|inno)/, "VortexSeries"],
  [/^fantech/, "Fantech"],
  [/^noir/, "Noir"],
  [/^dell/, "Dell"],
];
const brandOf = (driver: string) => BRANDS.find(([re]) => re.test(driver))?.[1] ?? "Lainnya";
let sdBrand = ""; // "" = all

/** Unplugged: a link to the Supported devices tab instead of the full list. */
function renderSupported(show: boolean) {
  $("to-devices").hidden = !show || supported.length === 0;
}

/** Detected-only rows already carry the "terdeteksi" tag: drop the same words from the driver's model name. */
const detName = (n: string) => n.replace(/; terdeteksi saja\)$/, ")").replace(/ \(terdeteksi saja(?:, ([^)]+))?\)$/, (_, rest) => (rest ? ` (${rest})` : ""));

/** Supported devices tab: brand filter chips + models grouped per brand. */
function renderDevices() {
  const groups = new Map<string, Supported[]>();
  for (const m of supported) {
    const b = brandOf(m.driver);
    if (!groups.has(b)) groups.set(b, []);
    // one model can sit in two sensor tables of one driver family (ATK): list it once
    const key = (n: string) => n.toUpperCase().replace(/\s+/g, "");
    if (!groups.get(b)!.some((x) => key(x.name) === key(m.name))) groups.get(b)!.push(m);
  }
  if (sdBrand && !groups.has(sdBrand)) sdBrand = "";
  const chip = (key: string, label: string, n: number) =>
    `<button data-sd="${esc(key)}" class="${sdBrand === key ? "on" : ""}">${esc(label)} <span>${n}</span></button>`;
  const total = [...groups.values()].reduce((n, ms) => n + ms.length, 0);
  $("sd-filter").innerHTML = chip("", "Semua", total) + [...groups].map(([b, ms]) => chip(b, b, ms.length)).join("");
  $("sd-count").textContent = `${total} model`;
  $("sd-list").innerHTML = [...groups]
    .filter(([b]) => !sdBrand || b === sdBrand)
    .map(([b, ms]) => `<h3>${esc(b)}</h3><ul>${ms
      .map((m) =>
        m.settings === false
          ? `<li class="det" title="Terdeteksi saja: pengaturannya belum bisa diubah dari Wispmouse">${esc(detName(m.name))}<i>terdeteksi</i></li>`
          : `<li title="${m.verified ? "" : "Dibuat dari software resmi, belum dites di mouse asli"}">${esc(m.name)}${m.verified ? "" : `<i>beta</i>`}</li>`,
      )
      .join("")}</ul>`)
    .join("");
}

function render() {
  applyCaps();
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
  estEl.textContent =
    battery.estimate_hours != null ? `perkiraan sisa ${hoursText(battery.estimate_hours)}` : cal ? cal.line : "perkiraan muncul lagi setelah dicabut";
  if (cal && battery.estimate_hours == null) estEl.dataset.tip = cal.tip;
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

let msgTimer = 0;
function say(text: string, kind: "ok" | "err" | "info" = "info") {
  const m = $("msg");
  m.textContent = text;
  m.dataset.kind = kind;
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
  const sent = JSON.stringify(d);
  const ok = await run("Menyimpan ke mouse…", async () => {
    if (settingsDirty()) dev = await invoke<DevState>("apply_settings", { settings: d.settings });
    if (buttonsDirty()) dev = await invoke<DevState>("apply_buttons", { buttons: d.buttons });
    return true;
  });
  failedDraft = ok ? "" : sent;
  if (!ok) render(); // run()'s last render queued an auto retry before failedDraft was set; this cancels it
  if (ok) {
    // changes made while it was sending stay in the draft (auto apply sends them next)
    if (JSON.stringify(draft) === sent) draft = null;
    say(ui.autoApply ? "Diterapkan otomatis." : "Tersimpan di mouse.", "ok");
    render();
    loadUndo();
  }
}

async function refresh() {
  const st = await run("Membaca mouse…", () => invoke<DevState>("refresh"));
  if (st) {
    dev = st;
    say("");
  }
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
    if (win && typeof win === "object") localStorage.setItem("spirit-ui", JSON.stringify(win)); // theme, sounds, language, ...
    location.reload();
  } catch (err) {
    say(String(err), "err");
  }
}

async function importProfile(file: File) {
  let p: { format?: string; settings?: Partial<Settings>; buttons?: Button[] };
  try {
    p = JSON.parse(await file.text());
  } catch {
    return say("File bukan JSON yang valid.", "err");
  }
  const cur = view();
  // profiles exported before the rename (spirit-tray-profile) still load
  const okButton = (b: unknown) => Array.isArray(b) && b.length === 4 && b.every((x) => Number.isFinite(Number(x)));
  if (!["wispmouse-profile", "spirit-tray-profile"].includes(p.format ?? "") || !p.settings || !Array.isArray(p.buttons) || p.buttons.length !== 8 || !p.buttons.every(okButton) || !cur) {
    return say("Bukan file profil Wispmouse.", "err");
  }
  // fit the file to this mouse: a profile from another model must not offer values this mouse refuses
  const s = p.settings;
  const c = caps();
  const cs = cur.settings;
  const fixed: string[] = [];
  // only report a change when the file carried a different value (0 = unknown on both sides is no fix)
  const rate = Number(s.rate_idx ?? cs.rate_idx);
  const rateFits = rate >= 1 && rate <= rates().length && rateOk(rates()[rate - 1]);
  if (!rateFits && rate !== cs.rate_idx) fixed.push("polling");
  const rate_idx = rateFits ? rate : cs.rate_idx;
  const stage = Number(s.active_stage ?? cs.active_stage);
  const stageFits = stage >= 1 && stage <= cs.dpi_count;
  if (!stageFits && stage !== cs.active_stage && cs.dpi_count > 1) fixed.push("stage aktif");
  const active_stage = stageFits ? stage : cs.active_stage;
  const dpi = cs.dpi.map((d, i) => {
    if (i >= cs.dpi_count) return d; // stages the mouse does not use stay as they are (often 0)
    const v = Array.isArray(s.dpi) && i < s.dpi.length ? Number(s.dpi[i]) : d;
    // 0 = "leave as is" (sent back unchanged); a value the mouse already holds is kept too (like dpiBad)
    const ok = v === 0 || dpiValid(v) || v === d ? v : snapDpi(v);
    if (ok !== v) fixed.push(`DPI stage ${i + 1}`);
    return ok;
  });
  let debounce_ms = cs.debounce_ms;
  if (c && c.debounce_max > 0 && s.debounce_ms != null && Number(s.debounce_ms) !== DEB_KEEP && Number.isFinite(Number(s.debounce_ms))) {
    const want = Number(s.debounce_ms);
    const opts = debOpts();
    debounce_ms = opts.length ? opts.reduce((a, b) => (Math.abs(b - want) < Math.abs(a - want) ? b : a)) : Math.min(c.debounce_max, Math.max(0, want));
    if (debounce_ms !== want) fixed.push("debounce");
  }
  const next: Settings = {
    ...cs,
    rate_idx,
    active_stage,
    dpi,
    scroll_reversed: c?.scroll_reverse === false ? cs.scroll_reversed : Boolean(s.scroll_reversed ?? cs.scroll_reversed),
    debounce_ms,
  };
  // only the remappable slots are taken from the file (and only on a mouse that remaps); the rest stay as the mouse has them
  const buttons = c?.buttons === false ? cur.buttons : cur.buttons.map((b, i) => (REMAPPABLE.includes(i) ? (p.buttons![i].map(Number) as Button) : b));
  draft = { settings: next, buttons };
  render();
  say(fixed.length ? `Profil dimuat dan disesuaikan dengan mouse ini (${[...new Set(fixed)].join(", ")}). Cek lalu tekan Terapkan.` : "Profil dimuat. Cek lalu tekan Terapkan.", "info");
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
      "Semua setting mouse kembali ke bawaan pabrik: 1000 Hz, DPI 400/800/1600/3200/6400/12000 (stage 3), debounce 8 ms, scroll normal, dan semua tombol ke fungsi asli (macro & autoclicker onboard dilepas dari tombol).\n\nSetting sekarang disimpan di Riwayat, jadi bisa dikembalikan.",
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
  $<HTMLInputElement>("notify-full").checked = prefs.notify_full;
  $<HTMLInputElement>("notify-low").checked = prefs.notify_low;
  $<HTMLInputElement>("osd-charge").checked = prefs.osd_charge;
  $<HTMLInputElement>("osd-link").checked = prefs.osd_link;
  $<HTMLSelectElement>("osd-pos").value = prefs.osd_pos;
  $<HTMLSelectElement>("osd-time").value = prefs.osd_time;
  $<HTMLSelectElement>("osd-style").value = prefs.osd_style;
  $<HTMLInputElement>("osd-opacity").value = String(prefs.osd_opacity);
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

function showTab(name: string) {
  document.body.dataset.tab = name;
  document.querySelectorAll<HTMLElement>("#tabs button").forEach((b) => b.classList.toggle("on", b.dataset.tab === name));
  document.querySelectorAll<HTMLElement>(".page").forEach((p) => (p.hidden = p.dataset.page !== name));
  if (name === "battery") loadBattery();
  if (name === "presets") loadApps();
  if (name === "stats") loadUsage();
  if (name === "settings") loadUndo();
  if (name === "devices") renderDevices();
  if (name === "cursor") loadCursors();
}

// ---------------------------------------------------------------- events

document.addEventListener("click", (e) => {
  const t = (e.target as HTMLElement).closest<HTMLElement>("button");
  if (!t || busy) return;
  if (t.dataset.tab) return showTab(t.dataset.tab);
  if (t.dataset.sd != null) { sdBrand = t.dataset.sd; return renderDevices(); }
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
  if (t.dataset.stage) edit((d) => (d.settings.active_stage = Number(t.dataset.stage)));
  else if (t.dataset.rate) edit((d) => (d.settings.rate_idx = Number(t.dataset.rate)));
  else if (t.dataset.scroll) edit((d) => (d.settings.scroll_reversed = t.dataset.scroll === "1"));
  else if (t.dataset.deb) edit((d) => (d.settings.debounce_ms = Number(t.dataset.deb)));
  else if (t.dataset.extra) edit((d) => (d.settings.extras = { ...d.settings.extras, [t.dataset.extra!]: Number(t.dataset.val) }));
  else if (t.id === "apply") apply();
  else if (t.id === "revert") (draft = null), render(), say("");
  else if (t.id === "retry") refresh();
  else if (t.id === "export") exportProfile();
  else if (t.id === "import") $<HTMLInputElement>("import-file").click();
});

document.addEventListener("change", (e) => {
  const t = e.target as HTMLInputElement & HTMLSelectElement;
  if (t.dataset.extraRng) {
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
    edit((d) => (d.settings.debounce_ms = Number(t.value)));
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
    invoke<Prefs>("set_osd_sound", { enabled: t.checked }).then((p) => (prefs = p));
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
  const key = t.dataset.extraRng;
  const k = caps()?.extras.find((x) => x.key === key)?.kind;
  if (!key || k?.type !== "slider") return;
  paintRange(t);
  document.querySelector(`[data-extra-out="${CSS.escape(key)}"]`)!.textContent = `${t.value}${k.unit ? ` ${k.unit}` : ""}`;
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
  $("deb-out").textContent = `${(e.target as HTMLInputElement).value} ms`;
});

// ---- DPI sliders: log scale (so 400–1600 get as much room as 6400–26000), 100 DPI steps
const dpiToPos = (d: number) => Math.round((Math.log(d / dpiMin()) / Math.log(maxDpi() / dpiMin())) * 1000);
const posToDpi = (p: number) => {
  return snapDpi(dpiMin() * Math.exp((p / 1000) * Math.log(maxDpi() / dpiMin())));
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
  draft ??= structuredClone(v);
  draft.settings.dpi[i] = d;
  const box = r.parentElement!.querySelector<HTMLInputElement>("[data-dpi]")!;
  box.value = String(d);
  box.classList.remove("bad");
  paintRange(r);
  slideTick(r);
  renderHeader();
  renderFooter();
});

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
  const cfgBefore = JSON.stringify([dev?.settings, dev?.buttons]);
  const stageBefore = dev?.settings?.active_stage;
  // an unapplied edit belongs to the mouse it was made on: drop it when another mouse (or none) takes over
  if (draft && (dev?.caps?.id !== e.payload.caps?.id || !e.payload.settings)) draft = null;
  dev = e.payload;
  if (JSON.stringify(dev.battery) !== before) loadBattery();
  // any write (here, from the tray, a preset, the battery saver) adds a history entry
  if (JSON.stringify([dev.settings, dev.buttons]) !== cfgBefore) {
    loadUndo();
    if (prefs) renderOnboardState(prefs, dev);
    setMacroDev(dev);
  }
  // a press of the DPI button changes the active stage on the mouse itself; follow it in the draft too.
  // Only when the mouse's stage really changed, so a battery poll doesn't wipe an unapplied stage pick.
  if (draft && dev.settings && stageBefore != null && stageBefore !== dev.settings.active_stage)
    draft.settings.active_stage = dev.settings.active_stage;
  if (draft && !settingsDirty() && !buttonsDirty()) draft = null;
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
  const cur = (draft ?? dev)?.buttons?.[slot];
  if (!cur || !live()) return;
  const item = (val: string, label: string, on: boolean) => `<button data-pick="${val}" class="${on ? "on" : ""}">${label}</button>`;
  const actions = ACTIONS.filter((a) => !sameButton(a.code, [0x20, 1, 0, 0]))
    .map((a, k) => item(`a${k}`, a.label, sameButton(a.code, cur)))
    .join("");
  const bound = (s: number) => cur[0] === 0x70 && cur[1] === s;
  const mode = (s: number) => (bound(s) ? ` <small>${actionLabel(cur).replace(/^.*\(/, "(")}</small>` : "");
  // autoclicker (slot 10, no number) first, then all 9 macro slots; an empty slot opens the Macro tab to fill it
  const ac = prefs?.onboard
    ? item("ac", `<span class="bm-ac">⟳</span>Autoclicker${mode(ONBOARD_SLOT)}`, bound(ONBOARD_SLOT))
    : item("goto-ac", `<span class="bm-ac">⟳</span>Autoclicker <small>atur dulu →</small>`, false).replace("<button", '<button class="empty"');
  const slots = Array.from({ length: USER_SLOTS }, (_, s) => {
    const m = prefs?.macros?.[s];
    return m
      ? item(`m${s}`, `<i class="tag">${s + 1}</i>${esc(m.name)}${mode(s)}`, bound(s))
      : `<button data-pick="goto-m${s}" class="empty"><i class="tag">${s + 1}</i>kosong <small>buat →</small></button>`;
  }).join("");
  // a keyboard key / shortcut: press it in the small capture box that opens next
  const kb = item("kb", `<span class="bm-ac">⌨</span>Tombol keyboard…${cur[0] === 0x10 ? ` <small>${esc(comboName(cur[1], cur[2]))}</small>` : ""}`, cur[0] === 0x10);
  menu.innerHTML = `<div class="bm-col"><h6>Fungsi tombol</h6>${actions}<span class="bm-sep"></span>${kb}</div>
    <div class="bm-col bm-macro"><h6>Macro onboard</h6>${ac}<span class="bm-sep"></span>${slots}</div>`;
  menu.hidden = false;
  menuFor = anchor;
  anchor.classList.add("open");
  // under the button, right edges aligned; flip above when there's no room below
  const r = anchor.getBoundingClientRect();
  const m = menu.getBoundingClientRect();
  const top = r.bottom + 4 + m.height > innerHeight - 8 ? Math.max(8, r.top - 4 - m.height) : r.bottom + 4;
  menu.style.top = `${top}px`;
  menu.style.left = `${Math.max(8, Math.min(r.right - m.width, innerWidth - m.width - 8))}px`;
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
  closeMenu();
  if (pick === "kb") {
    captureKey(anchor, (mods, usage) => edit((d) => (d.buttons[slot] = [0x10, mods, usage, 0])));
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
    edit((d) => (d.buttons[slot] = [0x70, Number(pick.slice(1)), 1, 0])); // macro, once per press
  } else {
    const a = ACTIONS.filter((x) => !sameButton(x.code, [0x20, 1, 0, 0]))[Number(pick.slice(1))];
    if (a) edit((d) => (d.buttons[slot] = [...a.code] as Button));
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

function captureKey(anchor: HTMLElement, done: (mods: number, usage: number) => void) {
  kbDone = done;
  kbSolo = "";
  kbBox.innerHTML = `<b>Tekan tombol atau shortcut</b><span class="kb-keys" id="kb-keys">…</span>
    <small>Contoh: F5, Ctrl+C, Alt+Tab. Esc untuk batal.</small><button id="kb-cancel">Batal</button>`;
  kbBox.hidden = false;
  const r = anchor.getBoundingClientRect();
  const m = kbBox.getBoundingClientRect();
  kbBox.style.top = `${Math.min(r.bottom + 4, innerHeight - m.height - 8)}px`;
  kbBox.style.left = `${Math.max(8, Math.min(r.right - m.width, innerWidth - m.width - 8))}px`;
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
      $("kb-keys").textContent = comboName(modsOf(e), 0) + "+…";
      return;
    }
    kbSolo = "";
    const usage = usageOf(e);
    if (!usage) {
      $("kb-keys").textContent = "Tombol ini tidak didukung";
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

listen<boolean>("autoclick", (e) => setRunning(e.payload, !!prefs?.autoclick.enabled));

initCursor({ invoke, say, run });
// the Kursor tab shows only once Rust answers cursor_state (stage 1 is UI-only; see docs/cursor-api.md)
invoke("cursor_state").catch(() => document.querySelector<HTMLElement>('[data-tab="cursor"]')?.remove());
initMacro({
  auto: () => ui.autoApply,
  invoke,
  say,
  run,
  onPrefs: (p) => {
    prefs = p;
    renderPrefsViews();
  },
  onDev: (st) => {
    dev = st;
    draft = null;
    render();
    setMacroDev(st);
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
    dev = st;
    draft = null;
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
