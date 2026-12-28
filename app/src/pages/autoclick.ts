// "Autoclicker" tab: software mode (hotkey + SendInput, Rust autoclick.rs) and onboard mode (macro slot 10 in the mouse).
import { $ } from "../core/dom";
import type { AutoClick, ClickPoint, DevState, Onboard, Prefs } from "../core/types";
import { numLocale } from "../i18n";
import { ask } from "../widgets/dialog";
import { setLock } from "./aclock";

const num = (id: string) => Math.max(0, Math.floor(Number($<HTMLInputElement>(id).value) || 0));
export const ONBOARD_SLOT = 9;

const VK_NAMES: Record<number, string> = {
  4: "Klik tengah", 5: "Samping belakang", 6: "Samping depan", 8: "Backspace", 9: "Tab", 13: "Enter", 16: "Shift",
  17: "Ctrl", 18: "Alt", 19: "Pause", 20: "Caps Lock", 32: "Space", 33: "Page Up", 34: "Page Down", 35: "End", 36: "Home",
  37: "←", 38: "↑", 39: "→", 40: "↓", 45: "Insert", 46: "Delete", 145: "Scroll Lock", 192: "`", 189: "-", 187: "=",
  219: "[", 221: "]", 220: "\\", 186: ";", 222: "'", 188: ",", 190: ".", 191: "/",
};
export function vkName(vk: number): string {
  if (VK_NAMES[vk]) return VK_NAMES[vk];
  if ((vk >= 48 && vk <= 57) || (vk >= 65 && vk <= 90)) return String.fromCharCode(vk);
  if (vk >= 112 && vk <= 135) return `F${vk - 111}`;
  if (vk >= 96 && vk <= 105) return `Num ${vk - 96}`;
  return `Key ${vk}`;
}

/** Selected value of a segmented control. */
function seg(id: string): number {
  return Number($(id).querySelector<HTMLButtonElement>("button.on")?.dataset.v ?? 0);
}
function setSeg(id: string, v: number) {
  $(id).querySelectorAll<HTMLButtonElement>("button").forEach((b) => b.classList.toggle("on", Number(b.dataset.v) === v));
}
const checked = (id: string) => $<HTMLInputElement>(id).checked;

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  /** `form` false = leave the form alone: it may hold unsaved changes */
  onPrefs: (p: Prefs, form?: boolean) => void;
  onDev: (d: DevState) => void;
  live: () => boolean;
  /** "Simpan otomatis" is on */
  auto: () => boolean;
}

let hotkey = 0x75;
/** the key pressed instead of the mouse (Advance mode) */
let key = 0x45;
let points: ClickPoint[] = [];
/** the button waiting for its key */
let capturing: "ac-hotkey" | "ac-key" | null = null;
let onboardInstalled = false;
/** the saved settings: what is running now (the form may hold unsaved ones) */
let saved: AutoClick | null = null;
/** running or not, as the last event said: newer than what came along with the prefs */
let heard: boolean | null = null;
let isLive = () => false;
let deps: Deps;

export function initAutoclick(d: Deps) {
  document.addEventListener("lang", syncSoft);
  deps = d;
  isLive = d.live;
  initForm();
  initCapture();
  initPoints();
  initBadge();
  $("ac-save").addEventListener("click", () => saveSoft(false));
  $("ob-save").addEventListener("click", () => saveOnboard(false));
  initAutoSave();
  $("ob-remove").addEventListener("click", removeOnboard);
}

function initForm() {
  // mode cards
  document.querySelectorAll<HTMLButtonElement>("[data-ac-mode]").forEach((card) =>
    card.addEventListener("click", () => showMode(card.dataset.acMode!)),
  );
  // segmented controls
  ["ac-hold", "ac-button", "ac-speed-mode", "ac-what", "ac-keep", "ac-double", "ac-repeat-mode", "ac-pos-mode", "ob-hold", "ob-click"].forEach((id) =>
    $(id).addEventListener("click", (e) => {
      const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
      if (!b) return;
      if (id === "ac-speed-mode" && !b.classList.contains("on")) sameSpeed(b.dataset.v === "1");
      setSeg(id, Number(b.dataset.v));
      syncSoft();
      syncOnboard();
    }),
  );
  ["ob-fast", "ob-period"].forEach((id) => $(id).addEventListener("input", syncOnboard));
  ["ac-cps", "ac-h", "ac-m", "ac-s", "ac-ms", "ac-adv", "ac-repeat"].forEach((id) => $(id).addEventListener("input", syncSoft));
}

function initCapture() {
  // hotkey capture: the next key or mouse button (middle / side) pressed; the key to press instead of a click: a key only
  for (const id of ["ac-hotkey", "ac-key"] as const)
    $(id).addEventListener("click", (e) => {
      e.stopPropagation();
      endCapture(null);
      capturing = id;
      $(id).textContent = "Tekan tombol…";
      $(id).classList.add("capturing");
    });
  window.addEventListener("keydown", (e) => {
    if (!capturing) return;
    e.preventDefault();
    e.stopPropagation();
    endCapture(e.key === "Escape" || e.key === "Meta" ? null : e.keyCode);
  }, true);
  window.addEventListener("pointerdown", (e) => {
    if (!capturing || (e.target as HTMLElement).id === capturing) return;
    if (capturing === "ac-key") return endCapture(null); // a click elsewhere: never mind
    const vk = { 1: 4, 3: 5, 4: 6 }[e.button];
    e.preventDefault();
    endCapture(vk ?? null);
    if (vk == null) deps.say("Klik kiri/kanan tidak bisa dipakai sebagai hotkey.", "err");
  }, true);
}

/** Ends the capture; null = nothing was picked. */
function endCapture(vk: number | null) {
  const id = capturing;
  if (!id) return;
  capturing = null;
  $(id).classList.remove("capturing");
  const changed = vk != null && vk !== (id === "ac-key" ? key : hotkey);
  if (changed) id === "ac-key" ? (key = vk) : (hotkey = vk);
  syncSoft();
  if (changed) autoSoft();
}

/** The places to click. */
function initPoints() {
  $("ac-pick").addEventListener("click", async () => {
    const b = $<HTMLButtonElement>("ac-pick");
    b.disabled = true;
    deps.say("Arahkan kursor ke titik yang mau diklik… (3 detik)", "info");
    const [x, y] = await deps.invoke<[number, number]>("pick_position").finally(() => (b.disabled = false));
    points.push({ x, y, wait_ms: 0 });
    drawPoints();
    syncSoft();
    deps.say(`Titik ${points.length} ditambah: ${x}, ${y}.${deps.auto() ? "" : " Tekan Simpan."}`, "ok");
    autoSoft();
  });
  $("ac-pts").addEventListener("input", readPoints);
  $("ac-pts").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-del]");
    if (!b) return;
    points.splice(Number(b.dataset.del), 1);
    drawPoints();
    syncSoft();
    autoSoft();
  });
}

/** The AUTO badge: saved at once, apart from the form. */
function initBadge() {
  const saveBadge = () =>
    deps.invoke<Prefs>("set_ac_badge", { enabled: checked("ac-indicator"), pos: badgePos })
      .then((p) => (deps.onPrefs(p, false), renderBadge(p)))
      .catch((e) => deps.say(String(e), "err"));
  $("ac-indicator").addEventListener("change", saveBadge);
  $("ac-badge-pos").addEventListener("change", () => ((badgePos = $<HTMLSelectElement>("ac-badge-pos").value), saveBadge()));
}

async function saveSoft(auto: boolean) {
  const cfg = readSoft();
  if (auto && !cfg.cps && !pause()) return; // every field is 0: still being filled in
  // a risky speed always asks first, auto save included
  const cps = Math.round(1000 / periodOf(cfg));
  if (cps > 100 && cps !== (saved && Math.round(1000 / periodOf(saved))) && !(await ask(`${cps} klik per detik itu sangat cepat dan bisa bikin aplikasi lambat. Lanjut?`, { title: "Sangat cepat", ok: "Tetap simpan" }))) return;
  try {
    const p = await deps.invoke<Prefs>("set_autoclick", { cfg });
    deps.onPrefs(p);
    const how = auto ? "Tersimpan otomatis." : "Tersimpan.";
    deps.say(cfg.enabled ? `${how} Tekan ${vkName(cfg.hotkey)} untuk mulai.` : `${how} (hotkey nonaktif)`, "ok");
  } catch (e) {
    deps.say(String(e), "err");
  }
}

async function saveOnboard(auto: boolean) {
  const button = Number($<HTMLSelectElement>("ob-button").value);
  const period = $<HTMLInputElement>("ob-fast").checked ? 0 : Math.min(510, Math.max(2, num("ob-period")));
  const hold = seg("ob-hold") === 1;
  if (!(await ask("Simpan autoclicker ke mouse? Macro dari app resmi akan tertimpa (macro dari tab Macro tetap aman), dan tombol yang dipilih berubah jadi pemicu autoclicker.", { title: "Simpan ke mouse", ok: "Simpan" }))) return;
  const st = await deps.run("Menyimpan autoclicker ke mouse…", () =>
    deps.invoke<DevState>("onboard_autoclick", { button, click: seg("ob-click"), periodMs: period, hold }),
  );
  if (st) {
    deps.onDev(st);
    deps.onPrefs(await deps.invoke<Prefs>("get_prefs"));
    deps.say(auto ? "Autoclicker di mouse diperbarui otomatis." : "Autoclicker tersimpan di mouse. Coba tekan tombolnya.", "ok");
  }
}

async function removeOnboard() {
  const st = await deps.run("Melepas autoclicker…", () => deps.invoke<DevState>("onboard_remove"));
  if (st) {
    deps.onDev(st);
    deps.onPrefs(await deps.invoke<Prefs>("get_prefs"));
    deps.say("Tombol kembali ke fungsi aslinya.", "ok");
  }
}

// auto save: a moment after the last change. Software mode only touches this app; onboard only updates a clicker
// that is already on the mouse (the first install stays a button press, since it replaces the official app's macros).
let softT = 0;
let obT = 0;

function autoSoft() {
  if (!deps.auto()) return;
  clearTimeout(softT);
  softT = window.setTimeout(() => saveSoft(true), 600);
}

function autoOnboard() {
  if (!deps.auto() || !onboardInstalled || !deps.live()) return;
  clearTimeout(obT);
  obT = window.setTimeout(() => saveOnboard(true), 800);
}

function initAutoSave() {
  const soft = document.querySelector('[data-ac-panel="soft"]')!;
  const ob = document.querySelector('[data-ac-panel="onboard"]')!;
  soft.addEventListener("change", (e) => (e.target as HTMLElement).closest(".auto-save, #ac-badge-row") || autoSoft());
  soft.addEventListener("click", (e) => (e.target as HTMLElement).closest(".seg button") && autoSoft());
  ob.addEventListener("change", (e) => (e.target as HTMLElement).closest(".auto-save") || autoOnboard());
  ob.addEventListener("click", (e) => (e.target as HTMLElement).closest(".seg button") && autoOnboard());
}

export function showMode(m: string) {
  document.querySelectorAll<HTMLElement>("[data-ac-mode]").forEach((c) => c.classList.toggle("on", c.dataset.acMode === m));
  document.querySelectorAll<HTMLElement>("[data-ac-panel]").forEach((p) => (p.hidden = p.dataset.acPanel !== m));
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
/** ms from one click to the next */
const periodOf = (c: AutoClick) => (c.cps > 0 ? 1000 / c.cps : c.interval_ms);
/** Settings from before Advance mode existed: on when one of its settings was in use (as in autoclick.rs). */
const isAdvanced = (c: AutoClick) => c.advanced ?? (c.jitter_ms > 0 || c.double || c.repeat > 0 || !!c.fixed);

/** ms typed as a time gap */
const pause = () => num("ac-h") * 3600_000 + num("ac-m") * 60_000 + num("ac-s") * 1000 + num("ac-ms");

function readSoft(): AutoClick {
  return {
    enabled: checked("ac-enabled"),
    hotkey,
    hold: seg("ac-hold") === 1,
    interval_ms: Math.max(1, pause()),
    cps: seg("ac-speed-mode") === 1 ? 0 : clamp(Number($<HTMLInputElement>("ac-cps").value) || 10, 0.1, 1000),
    press_ms: Math.min(1000, num("ac-press")),
    button: seg("ac-button"),
    advanced: checked("ac-adv"),
    jitter_ms: num("ac-jitter"),
    double: seg("ac-double") === 1,
    repeat: seg("ac-repeat-mode") === 1 ? Math.max(1, num("ac-repeat")) : 0,
    fixed: null,
    points: seg("ac-pos-mode") === 1 ? points : [],
    key: seg("ac-what") === 1 ? key : 0,
    keep: seg("ac-keep") === 1,
    delay_s: Math.min(3600, num("ac-delay")),
    limit_s: Math.min(86_400, num("ac-lim-m") * 60 + num("ac-lim-s")),
  };
}

function fillTime(ms: number) {
  setVal("ac-h", String(Math.floor(ms / 3600_000)));
  setVal("ac-m", String(Math.floor(ms / 60_000) % 60));
  setVal("ac-s", String(Math.floor(ms / 1000) % 60));
  setVal("ac-ms", String(ms % 1000));
}
/** Switching between clicks per second and a pause keeps the speed. */
function sameSpeed(toPause: boolean) {
  const ms = periodOf(readSoft());
  if (toPause) fillTime(Math.max(1, Math.round(ms)));
  else setVal("ac-cps", String(clamp(Math.round(10_000 / ms) / 10, 0.1, 1000)));
}

const NA: Record<string, string> = { key: "Tidak dipakai saat menekan tombol keyboard", keep: "Tidak dipakai saat \"Tahan terus\"" };

/** Show, hide or grey out what depends on other choices, and the summary line. */
function syncSoft() {
  const c = readSoft();
  const adv = !!c.advanced;
  $("ac-more").classList.toggle("on", adv);
  $("ac-more").inert = !adv;
  if (capturing !== "ac-hotkey") $("ac-hotkey").textContent = vkName(hotkey);
  if (capturing !== "ac-key") $("ac-key").textContent = vkName(key);
  $("ac-by-cps").hidden = c.cps === 0;
  $("ac-by-time").hidden = c.cps > 0;
  $("ac-key").hidden = !c.key;
  $("ac-times").hidden = !c.repeat;
  const spots = seg("ac-pos-mode") === 1 && !c.key;
  $("ac-pick").hidden = $("ac-pts").hidden = !spots;
  // rows with no meaning for what is chosen: grey, and pointing at them says why
  document.querySelectorAll<HTMLElement>("[data-na]").forEach((row) => {
    const why = adv ? row.dataset.na!.split(" ").find((n) => (n === "key" ? c.key : c.keep)) : undefined;
    row.classList.toggle("na", !!why);
    if (why) row.dataset.tip = NA[why];
    else delete row.dataset.tip;
    row.querySelectorAll<HTMLInputElement>("button, input").forEach((el) => (el.disabled = !!why));
  });
  const what = adv && c.key ? vkName(c.key) : ["kiri", "kanan", "tengah"][c.button] + (adv && c.double ? " ganda" : "");
  const parts = [vkName(c.hotkey), c.hold ? "tahan" : "toggle", what, adv && c.keep ? "ditahan terus" : speed(periodOf(c))];
  if (adv && spots && points.length) parts.push(`${points.length} titik`);
  $("ac-summary").textContent = parts.join(" · ");
}

function speed(ms: number): string {
  const n = (v: number) => v.toLocaleString(numLocale(), { maximumFractionDigits: 1 });
  if (ms <= 1000) return `${n(1000 / ms)} klik/dtk`;
  const s = Math.round(ms / 100) / 10;
  if (s < 60) return `tiap ${n(s)} dtk`;
  const two = (v: number) => String(Math.floor(v)).padStart(2, "0");
  return `tiap ${s >= 3600 ? `${Math.floor(s / 3600)}:${two((s / 60) % 60)}` : Math.floor(s / 60)}:${two(s % 60)}`;
}

function readPoints() {
  document.querySelectorAll<HTMLElement>("#ac-pts [data-pt]").forEach((row, i) => {
    const [x, y, wait] = [...row.querySelectorAll("input")].map((el) => Math.round(Number(el.value) || 0));
    points[i] = { x, y, wait_ms: clamp(wait, 0, 86_400_000) };
  });
}
function drawPoints() {
  $("ac-pts").innerHTML = points.length
    ? points
        .map(
          (p, i) => `<div data-pt><b>${i + 1}</b>
            <label>X<input type="number" class="num-in" value="${p.x}" /></label><label>Y<input type="number" class="num-in" value="${p.y}" /></label>
            <label title="Jeda setelah klik di titik ini. Kosong = ikut kecepatan"><span>jeda</span><input type="number" class="num-in" min="0" value="${p.wait_ms || ""}" placeholder="auto" />ms</label>
            <button data-del="${i}" class="danger" title="Hapus titik" aria-label="Hapus titik"><svg class="ico" viewBox="0 0 16 16"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4M6.8 6.5v5M9.2 6.5v5" /></svg></button></div>`,
        )
        .join("")
    : `<p class="hint">Belum ada titik. Klik Tambah titik, lalu arahkan kursor ke tempat yang mau diklik.</p>`;
}

const SPOTS: Record<string, string> = { "top-left": "Kiri atas", top: "Atas tengah", "top-right": "Kanan atas", "bottom-left": "Kiri bawah", bottom: "Bawah tengah", "bottom-right": "Kanan bawah" };
let badgePos = "top-right";

/** The AUTO badge's switch and spot. The popup has priority: its spot can't be chosen, and the badge makes room for it. */
export function renderBadge(p: Prefs) {
  badgePos = p.ac_badge_pos;
  $<HTMLInputElement>("ac-indicator").checked = p.ac_indicator;
  const sel = $<HTMLSelectElement>("ac-badge-pos");
  for (const o of sel.options) {
    o.disabled = o.value === p.osd_pos;
    o.title = o.disabled ? "Popup notifikasi muncul di sini. Kalau mau tanda AUTO di sini, pindahkan dulu popupnya di Pengaturan > Popup > Posisi" : "";
  }
  sel.value = p.ac_badge_at;
  sel.disabled = !p.ac_indicator;
  const moved = p.ac_indicator && p.ac_badge_at !== p.ac_badge_pos;
  $("ac-badge-note").hidden = !moved;
  if (moved) $("ac-badge-note").textContent = `${SPOTS[p.ac_badge_pos]} dipakai popup notifikasi, jadi tanda AUTO pindah ke ${SPOTS[p.ac_badge_at].toLowerCase()}.`;
}

function syncOnboard() {
  const fast = $<HTMLInputElement>("ob-fast").checked;
  $<HTMLInputElement>("ob-period").disabled = fast;
  const p = fast ? 0 : Math.min(510, Math.max(2, num("ob-period")));
  $("ob-cps").textContent = fast ? "≈500 klik/detik (jeda 0, dibatasi polling 1000 Hz)" : `≈${Math.round(1000 / p)} klik/detik`;
}

// skip the field being typed in: an auto save of another field re-renders the form and would wipe that text
function setVal(id: string, v: string) {
  const el = $<HTMLInputElement>(id);
  if (el !== document.activeElement) el.value = v;
}

/** Fill the forms from saved prefs (and show whether the onboard clicker is on a button right now). */
export function renderAutoclick(p: Prefs, dev: DevState | null, running: boolean) {
  const c = p.autoclick;
  saved = c;
  if (!capturing) (hotkey = c.hotkey), (key = c.key || key);
  $<HTMLInputElement>("ac-enabled").checked = c.enabled;
  setSeg("ac-hold", c.hold ? 1 : 0);
  setSeg("ac-button", c.button);
  // settings from before clicks per second existed: shown that way when that is the same speed (700 ms is not 1.4 a second)
  const perSec = Math.round(10_000 / c.interval_ms) / 10;
  const old = c.advanced == null && Math.abs(perSec * c.interval_ms - 1000) <= 5;
  setSeg("ac-speed-mode", c.cps > 0 || old ? 0 : 1);
  setVal("ac-cps", String(c.cps || (old ? perSec : 10)));
  fillTime(c.interval_ms);
  setVal("ac-press", String(c.press_ms));
  $<HTMLInputElement>("ac-adv").checked = isAdvanced(c);
  setSeg("ac-what", c.key ? 1 : 0);
  setSeg("ac-keep", c.keep ? 1 : 0);
  setSeg("ac-double", c.double ? 1 : 0);
  setVal("ac-jitter", String(c.jitter_ms));
  setVal("ac-delay", String(c.delay_s));
  setVal("ac-lim-m", String(Math.floor(c.limit_s / 60)));
  setVal("ac-lim-s", String(c.limit_s % 60));
  setSeg("ac-repeat-mode", c.repeat > 0 ? 1 : 0);
  setVal("ac-repeat", String(c.repeat || 100));
  const pts = c.points.length ? c.points : c.fixed ? [{ x: c.fixed[0], y: c.fixed[1], wait_ms: 0 }] : null;
  // chosen but no point added yet: that is saved as "none", and has to stay chosen here
  setSeg("ac-pos-mode", pts || (seg("ac-pos-mode") === 1 && !points.length) ? 1 : 0);
  if (!$("ac-pts").contains(document.activeElement)) {
    if (pts) points = structuredClone(pts); // none saved: the ones on the page stay, for when they are wanted again
    drawPoints();
  }
  syncSoft();
  renderBadge(p);
  showRunning(heard ?? running);

  const o: Onboard = p.onboard ?? { button: 4, click: 1, period_ms: 20, hold: true };
  $<HTMLSelectElement>("ob-button").value = String(o.button);
  setSeg("ob-hold", o.hold ? 1 : 0);
  setSeg("ob-click", o.click);
  $<HTMLInputElement>("ob-fast").checked = o.period_ms === 0;
  setVal("ob-period", String(o.period_ms || 20));
  syncOnboard();
  renderOnboardState(p, dev);
}

const BTN = ["", "Kanan", "Tengah", "Samping belakang", "Samping depan", "Tombol DPI", "Scroll atas", "Scroll bawah"];
export function renderOnboardState(p: Prefs, dev: DevState | null) {
  const at = dev?.caps?.onboard_autoclick === false ? -1 : dev?.buttons?.findIndex((b) => b[0] === 0x70 && b[1] === ONBOARD_SLOT) ?? -1;
  const on = at > 0;
  onboardInstalled = on;
  $("ob-state").textContent = on ? "TERPASANG" : "BELUM TERPASANG";
  $("ob-state").classList.toggle("on", on);
  const o = p.onboard;
  $("ob-summary").textContent = on
    ? `di tombol ${BTN[at]}${o ? ` · ${o.period_ms === 0 ? "secepat mungkin" : `${o.period_ms} ms`} · ${o.hold ? "tahan" : "toggle"}` : ""}`
    : "";
  // writing needs the mouse: without it the buttons wait (and say why)
  const live = isLive();
  $<HTMLButtonElement>("ob-remove").disabled = !on || !live;
  $<HTMLButtonElement>("ob-save").disabled = !live;
  $("ob-save").title = $("ob-remove").title = live ? "" : "Mouse tidak terhubung";
}

/** The autoclicker started or stopped. */
export const setRunning = (running: boolean) => showRunning((heard = running));

function showRunning(running: boolean) {
  const enabled = !!saved?.enabled;
  setLock(running, saved && vkName(saved.hotkey), !!saved?.hold);
  const s = $("ac-state");
  s.textContent = running ? "BERJALAN" : enabled ? "SIAGA" : "MATI";
  s.classList.toggle("on", running);
  s.classList.toggle("ready", !running && enabled);
  document.querySelectorAll<HTMLElement>(".ac-dot").forEach((d) => (d.hidden = !running)); // on Alat and on Autoclicker
}
