// The settings on the Mouse tab: DPI stages, polling, debounce, profiles, scroll and what only some mice have.
import { $, esc } from "../core/dom";
import { live, storedIssue, storedView } from "../core/draft";
import { buttonsOnSave, caps, clampDpi, DEB_KEEP, debOpts, debSteps, debText, dpiBad, dpiMin, MARKS, maxDpi, rateOk, rateOnSave, rates, rateWhy, stagesOnSave } from "../core/limits";
import { app } from "../core/state";
import { type Extra, type Settings } from "../core/types";
import { EXPLAIN } from "../data/explain";
import { paintRange } from "../widgets/sound";
import { hzTip } from "./header";
import { memoryMouse, memoryUnused, memoryUnusedText, pcMode, shownExtras } from "./modes";
import { dpiToPos } from "./sliders";

let lastExtras = "";

/** The setting's name, with its explanation in the info box (dotted underline = there is one). */
const extraName = (x: Extra) => (EXPLAIN[x.key] ? `<span class="tip-hot" data-tip="${esc(EXPLAIN[x.key])}">${esc(x.label)}</span>` : esc(x.label));

/** Labels too long to sit next to each other as buttons. */
const wordy = (x: Extra) => x.options.reduce((n, [, l]) => n + l.length, 0) > 22;

export const withUnit = (v: number | string, unit?: string | null) => `${v}${unit ? `${/^[°%]/.test(unit) ? "" : " "}${unit}` : ""}`;
const labelNum = (l: string) => parseFloat(l.replace("−", "-").replace(",", "."));

/** The choices in order of their label when there are many of them, all numbers with one unit (an angle); else null. */
export function scaleOf(x?: Extra): [number, string][] | null {
  if (!x || x.options.length <= 20) return null;
  const unit = (l: string) => l.replace(/^[−+-]?[\d.,]+/, "");
  if (x.options.some(([, l]) => Number.isNaN(labelNum(l)) || unit(l) !== unit(x.options[0][1]))) return null;
  return [...x.options].sort((a, b) => labelNum(a[1]) - labelNum(b[1]));
}

export function renderStages(s: Settings) {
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
  $("onb-note").classList.toggle("away", away);
  $("onb-title").hidden = !away;
  $("to-pc-dpi").hidden = !onb || onSave;
  $("to-memory").hidden = !away;
  $<HTMLButtonElement>("to-memory").disabled = app.busy || !live();
  const onbText = away
    ? memoryUnusedText()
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

export function renderRates(s: Settings) {
  $("rate").innerHTML = rates().map((hz, i) =>
    rateOk(hz)
      ? `<button data-rate="${i + 1}" data-tip="${hzTip(hz)}" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`
      : `<button disabled title="${rateWhy(hz)}" class="${s.rate_idx === i + 1 ? "on" : ""}">${hz}</button>`,
  ).join("");
}

/** Fixed values as a button row when the driver lists them, otherwise the free slider. */
export function renderDebounce(s: Settings) {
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
}

export function renderProfiles() {
  const pn = caps()?.profiles ?? 0;
  $("profile").innerHTML = Array.from({ length: pn }, (_, i) => `<button data-profile="${i + 1}" class="${app.dev?.profile === i + 1 ? "on" : ""}" aria-label="Profil ${i + 1}"${buttonsOnSave() && app.dev!.stored!.enabled[i] === false ? ' disabled title="Profil ini nonaktif di mouse, jadi tidak bisa dipilih"' : ""}>${i + 1}</button>`).join("");
  renderStored(pn);
  const hint = caps()?.profiles_buttons_only
    ? "tersimpan di mouse; tiap profil punya fungsi tombol sendiri, DPI dan setting lain sama di semua profil"
    : caps()?.lighting ? "tersimpan di mouse; tiap profil punya setting, tombol, dan lampu sendiri" : "tersimpan di mouse; tiap profil punya setting dan tombol sendiri";
  const hintEl = document.querySelector<HTMLElement>('[data-hint="profile"]')!; // no id: shown as a tooltip of its title
  if (hintEl.dataset.for !== hint) hintEl.textContent = hintEl.dataset.for = hint;
  $("profile-out").textContent = pn && !app.dev?.profile ? "?" : "";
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

/** The notes about settings the mouse forgets, a mouse that is only read, and an unknown model. */
export function renderNotes() {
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
  $("unk-note").hidden = !app.dev?.unknown_model;
  const unkText = readOnly
    ? "Wispmouse mengenali jenisnya, tapi model ini baru bisa dibaca. Kirim laporan mouse ke kami supaya didukung penuh."
    : caps()?.dpi_readonly
    ? "Wispmouse mengenali jenisnya, jadi polling, debounce dan stage aktif bisa diatur. DPI, tombol, macro dan lampu belum. Kirim laporan mouse ke kami supaya didukung penuh."
    : "Wispmouse mengenali jenisnya, jadi pengaturan dasar (DPI, polling, LOD, debounce) bisa dipakai. Tombol, macro dan lampu belum tampil. Kirim laporan mouse ke kami supaya didukung penuh.";
  if ($("unk-text").dataset.for !== unkText) $("unk-text").textContent = $("unk-text").dataset.for = unkText;
}

export function renderScroll(s: Settings) {
  $("scroll").innerHTML = [
    ["0", "Normal", !s.scroll_reversed],
    ["1", "Terbalik", s.scroll_reversed],
  ]
    .map(([val, label, on]) => `<button data-scroll="${val}" class="${on ? "on" : ""}">${label}</button>`)
    .join("");
}

/** Mouse-specific settings from the driver (LOD, motion sync, sleep, ...): one row of choices each. */
export function renderExtras(s: Settings) {
  const exHtml = shownExtras()
    // the default and shift stage: only the stages there are
    .map((x) => (stagesOnSave() && MARKS.includes(x.key) ? { ...x, options: x.options.filter(([v]) => v <= s.dpi_count) } : x))
    .map((x) => extraRow(x, s.extras?.[x.key]))
    .join("");
  // rebuild only on a real change: a state event (battery poll) must not swap out an open dropdown or a held slider
  if (exHtml !== lastExtras) {
    lastExtras = exHtml;
    $("extras").innerHTML = exHtml;
    $("extras").querySelectorAll<HTMLInputElement>(".ex-range").forEach(paintRange);
  }
}

function extraRow(x: Extra, cur: number | undefined): string {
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
}
