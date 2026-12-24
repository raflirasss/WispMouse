// "Autoclicker" tab: software mode (hotkey + SendInput, Rust autoclick.rs) and onboard mode (macro slot 10 in the mouse).
import { setLock } from "./aclock";
import { numLocale } from "./i18n";
import type { AutoClick, DevState, Onboard, Prefs } from "./types";
import { ask } from "./dialog";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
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

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  onPrefs: (p: Prefs) => void;
  onDev: (d: DevState) => void;
  live: () => boolean;
  /** "Simpan otomatis" is on */
  auto: () => boolean;
}

let hotkey = 0x75;
let capturing = false;
let onboardInstalled = false;
/** the saved settings: what is running now (the form may hold unsaved ones) */
let saved: AutoClick | null = null;
/** running or not, as the last event said: newer than what came along with the prefs */
let heard: boolean | null = null;
let isLive = () => false;
let autoSoft = () => {};

export function initAutoclick(d: Deps) {
  isLive = d.live;
  // mode cards
  document.querySelectorAll<HTMLButtonElement>("[data-ac-mode]").forEach((card) =>
    card.addEventListener("click", () => showMode(card.dataset.acMode!)),
  );
  // segmented controls
  ["ac-hold", "ac-button", "ac-double", "ac-repeat-mode", "ac-pos-mode", "ob-hold", "ob-click"].forEach((id) =>
    $(id).addEventListener("click", (e) => {
      const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
      if (!b) return;
      setSeg(id, Number(b.dataset.v));
      syncSoft();
      syncOnboard();
    }),
  );
  ["ac-fast", "ob-fast", "ob-period", "ac-h", "ac-m", "ac-s", "ac-ms"].forEach((id) => $(id).addEventListener("input", () => (syncSoft(), syncOnboard())));

  // hotkey capture: next key or mouse button (middle / side) pressed
  const hk = $<HTMLButtonElement>("ac-hotkey");
  hk.addEventListener("click", (e) => {
    e.stopPropagation();
    capturing = true;
    hk.textContent = "Tekan tombol…";
    hk.classList.add("capturing");
  });
  const done = (vk: number | null) => {
    capturing = false;
    if (vk != null && vk !== hotkey) (hotkey = vk), autoSoft();
    hk.textContent = vkName(hotkey);
    hk.classList.remove("capturing");
  };
  window.addEventListener("keydown", (e) => {
    if (!capturing) return;
    e.preventDefault();
    e.stopPropagation();
    done(e.key === "Escape" ? null : e.keyCode);
  }, true);
  window.addEventListener("pointerdown", (e) => {
    if (!capturing || e.target === hk) return;
    const vk = { 1: 4, 3: 5, 4: 6 }[e.button];
    e.preventDefault();
    done(vk ?? null);
    if (vk == null) d.say("Klik kiri/kanan tidak bisa dipakai sebagai hotkey.", "err");
  }, true);

  $("ac-pick").addEventListener("click", async () => {
    d.say("Arahkan kursor ke titik yang mau diklik… (3 detik)", "info");
    const [x, y] = await d.invoke<[number, number]>("pick_position");
    $<HTMLInputElement>("ac-x").value = String(x);
    $<HTMLInputElement>("ac-y").value = String(y);
    setSeg("ac-pos-mode", 1);
    syncSoft();
    d.say(`Posisi diambil: ${x}, ${y}.${d.auto() ? "" : " Tekan Simpan."}`, "ok");
    autoSoft();
  });

  const saveSoft = async (auto: boolean) => {
    const cfg = readSoft();
    // risky changes always ask first, auto save included
    if (cfg.interval_ms < 10 && !(await ask(`Interval ${cfg.interval_ms} ms sangat cepat (±${Math.round(1000 / cfg.interval_ms)} klik/detik) dan bisa bikin aplikasi lambat. Lanjut?`, { title: "Interval sangat cepat", ok: "Tetap simpan" }))) return;
    try {
      const p = await d.invoke<Prefs>("set_autoclick", { cfg });
      d.onPrefs(p);
      const how = auto ? "Tersimpan otomatis." : "Tersimpan.";
      d.say(cfg.enabled ? `${how} Tekan ${vkName(cfg.hotkey)} untuk mulai.` : `${how} (hotkey nonaktif)`, "ok");
    } catch (e) {
      d.say(String(e), "err");
    }
  };
  $("ac-save").addEventListener("click", () => saveSoft(false));

  const saveOnboard = async (auto: boolean) => {
    const button = Number($<HTMLSelectElement>("ob-button").value);
    const period = $<HTMLInputElement>("ob-fast").checked ? 0 : Math.min(510, Math.max(2, num("ob-period")));
    const hold = seg("ob-hold") === 1;
    if (!(await ask("Simpan autoclicker ke mouse? Macro dari app resmi akan tertimpa (macro dari tab Macro tetap aman), dan tombol yang dipilih berubah jadi pemicu autoclicker.", { title: "Simpan ke mouse", ok: "Simpan" }))) return;
    const st = await d.run("Menyimpan autoclicker ke mouse…", () =>
      d.invoke<DevState>("onboard_autoclick", { button, click: seg("ob-click"), periodMs: period, hold }),
    );
    if (st) {
      d.onDev(st);
      d.onPrefs(await d.invoke<Prefs>("get_prefs"));
      d.say(auto ? "Autoclicker di mouse diperbarui otomatis." : "Autoclicker tersimpan di mouse. Coba tekan tombolnya.", "ok");
    }
  };
  $("ob-save").addEventListener("click", () => saveOnboard(false));

  // auto save: a moment after the last change. Software mode only touches this app; onboard only updates a clicker
  // that is already on the mouse (the first install stays a button press, since it replaces the official app's macros).
  let softT = 0;
  let obT = 0;
  autoSoft = () => {
    if (!d.auto()) return;
    clearTimeout(softT);
    softT = window.setTimeout(() => saveSoft(true), 600);
  };
  const autoOnboard = () => {
    if (!d.auto() || !onboardInstalled || !d.live()) return;
    clearTimeout(obT);
    obT = window.setTimeout(() => saveOnboard(true), 800);
  };
  const soft = document.querySelector('[data-ac-panel="soft"]')!;
  const ob = document.querySelector('[data-ac-panel="onboard"]')!;
  soft.addEventListener("change", (e) => (e.target as HTMLElement).closest(".auto-save") || autoSoft());
  soft.addEventListener("click", (e) => (e.target as HTMLElement).closest(".seg button") && autoSoft());
  ob.addEventListener("change", (e) => (e.target as HTMLElement).closest(".auto-save") || autoOnboard());
  ob.addEventListener("click", (e) => (e.target as HTMLElement).closest(".seg button") && autoOnboard());
  $("ob-remove").addEventListener("click", async () => {
    const st = await d.run("Melepas autoclicker…", () => d.invoke<DevState>("onboard_remove"));
    if (st) {
      d.onDev(st);
      d.onPrefs(await d.invoke<Prefs>("get_prefs"));
      d.say("Tombol kembali ke fungsi aslinya.", "ok");
    }
  });
}

export function showMode(m: string) {
  document.querySelectorAll<HTMLElement>("[data-ac-mode]").forEach((c) => c.classList.toggle("on", c.dataset.acMode === m));
  document.querySelectorAll<HTMLElement>("[data-ac-panel]").forEach((p) => (p.hidden = p.dataset.acPanel !== m));
}

function readSoft(): AutoClick {
  const fast = $<HTMLInputElement>("ac-fast").checked;
  const total = num("ac-h") * 3600_000 + num("ac-m") * 60_000 + num("ac-s") * 1000 + num("ac-ms");
  const fixed = seg("ac-pos-mode") === 1 ? ([Math.round(Number($<HTMLInputElement>("ac-x").value) || 0), Math.round(Number($<HTMLInputElement>("ac-y").value) || 0)] as [number, number]) : null;
  return {
    enabled: $<HTMLInputElement>("ac-enabled").checked,
    hotkey,
    hold: seg("ac-hold") === 1,
    interval_ms: fast ? 1 : Math.max(1, total),
    jitter_ms: num("ac-jitter"),
    button: seg("ac-button"),
    double: seg("ac-double") === 1,
    repeat: seg("ac-repeat-mode") === 1 ? Math.max(1, num("ac-repeat")) : 0,
    fixed,
  };
}

/** Enable/disable inputs that depend on other choices, and the summary line. */
function syncSoft() {
  const fast = $<HTMLInputElement>("ac-fast").checked;
  ["ac-h", "ac-m", "ac-s", "ac-ms"].forEach((id) => ($<HTMLInputElement>(id).disabled = fast));
  $<HTMLInputElement>("ac-repeat").disabled = seg("ac-repeat-mode") !== 1;
  const fixed = seg("ac-pos-mode") === 1;
  ["ac-x", "ac-y"].forEach((id) => ($<HTMLInputElement>(id).disabled = !fixed));
  const c = readSoft();
  const cps = 1000 / c.interval_ms;
  $("ac-summary").textContent = `${vkName(c.hotkey)} · ${c.hold ? "tahan" : "toggle"} · ${["kiri", "kanan", "tengah"][c.button]}${c.double ? " double" : ""} · ${
    c.interval_ms >= 1000 ? `${(c.interval_ms / 1000).toLocaleString(numLocale())} dtk` : `${c.interval_ms} ms`
  } (≈${cps >= 10 ? Math.round(cps) : cps.toFixed(1)} klik/dtk)`;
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
  if (!capturing) hotkey = c.hotkey;
  $<HTMLInputElement>("ac-enabled").checked = c.enabled;
  $("ac-hotkey").textContent = vkName(hotkey);
  setSeg("ac-hold", c.hold ? 1 : 0);
  const fast = c.interval_ms <= 1;
  $<HTMLInputElement>("ac-fast").checked = fast;
  const ms = c.interval_ms;
  setVal("ac-h", String(Math.floor(ms / 3600_000)));
  setVal("ac-m", String(Math.floor(ms / 60_000) % 60));
  setVal("ac-s", String(Math.floor(ms / 1000) % 60));
  setVal("ac-ms", String(ms % 1000));
  setVal("ac-jitter", String(c.jitter_ms));
  setSeg("ac-button", c.button);
  setSeg("ac-double", c.double ? 1 : 0);
  setSeg("ac-repeat-mode", c.repeat > 0 ? 1 : 0);
  setVal("ac-repeat", String(c.repeat || 100));
  setSeg("ac-pos-mode", c.fixed ? 1 : 0);
  setVal("ac-x", c.fixed ? String(c.fixed[0]) : "");
  setVal("ac-y", c.fixed ? String(c.fixed[1]) : "");
  syncSoft();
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
  s.textContent = running ? "BERJALAN" : enabled ? "SIAGA" : "OFF";
  s.classList.toggle("on", running);
  s.classList.toggle("ready", !running && enabled);
  document.querySelectorAll<HTMLElement>(".ac-dot").forEach((d) => (d.hidden = !running)); // on Alat and on Autoclicker
}
