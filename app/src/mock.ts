// Dev-only stand-in for the Rust side, with data shaped like the user's mouse.
// URL options: ?state=off | sleep | charging | official | new (no mouse seen yet: supported-mice list)
import type { AppRule, BatteryInfo, Button, Caps, CursorImg, CursorRole, CursorSet, CursorState, DevState, Prefs, Settings, Snap, Supported, UsageDay } from "./types";
import mockCaps from "./mock-caps.json";

const q = new URLSearchParams(location.search).get("state");

const buttons: Button[] = [
  [0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0],
  [0x20, 16, 0, 0], [0x21, 0x55, 0, 0], [0x21, 0x38, 1, 0], [0x21, 0x38, 0xff, 0],
];
const settings: Settings = { rate_idx: 4, dpi_count: 6, active_stage: 3, dpi: [400, 800, 1600, 3200, 6400, 12000], scroll_reversed: false, debounce_ms: 8 };

// same values as driver::spirit::CAPS
const spiritCaps: Caps = {
  id: "spirit", name: "Spirit", models: ["Spirit 3315", "Spirit 3311"], verified: true, settings: true,
  dpi_min: 100, dpi_max: 12000, dpi_step: 100, rates_hz: [125, 250, 500, 1000], debounce_max: 20,
  scroll_reverse: true, buttons: true, macros: true, onboard_autoclick: true, battery: true, extras: [], reset: true, official_app: "SPIRIT",
};
// same as driver::supported(): every model of every driver, in driver order
const supported: Supported[] = (mockCaps as { caps: Caps }[]).flatMap(({ caps: c }) => c.models.map((name) => ({ name, driver: c.id, verified: c.verified, settings: c.settings })));
// ?mouse=<driver id> (pro = spirit-pro): caps + sample settings straight from the Rust drivers
// (src-tauri: `cargo test export_mock_caps -- --ignored` rewrites mock-caps.json)
const mouseQ = new URLSearchParams(location.search).get("mouse");
const pick = (mockCaps as { caps: Caps; sample_settings: Settings | null }[]).find((d) => d.caps.id === (mouseQ === "pro" ? "spirit-pro" : mouseQ));

let dev: DevState = {
  connected: q !== "off" && q !== "official" && q !== "new",
  responding: q !== "sleep",
  mode: q === "charging" ? "Kabel USB" : "2.4 GHz",
  cable: q === "charging",
  firmware: { name: "YJX.co.mouse", receiver: "273", mouse: "227", model: "Spirit 3315", max_dpi: 16000 },
  battery: { percent: q === "charging" ? 84 : 62, charging: q === "charging" },
  settings: structuredClone(settings),
  buttons: structuredClone(buttons),
  official_app: q === "official",
  error: null,
  caps: q === "new" ? null : spiritCaps,
};
if (pick && pick.caps.id !== "spirit" && q !== "new")
  dev = {
    ...dev,
    firmware: { name: pick.caps.name, receiver: "", mouse: "", model: pick.caps.models[0] ?? pick.caps.name, max_dpi: pick.caps.dpi_max },
    battery: pick.caps.battery ? dev.battery : null,
    settings: pick.sample_settings ? structuredClone(pick.sample_settings) : null,
    buttons: structuredClone(buttons), // stand-in, like the worker does for mice without button remap
    caps: pick.caps,
  };

// ?try=new-caps: preview the caps fields the drivers are about to get (debounce_opts, dpi_ranges, slider extra)
if (new URLSearchParams(location.search).get("try") === "new-caps" && dev.caps && dev.settings) {
  dev.caps = {
    ...dev.caps,
    dpi_min: 50, dpi_max: 42000,
    debounce_opts: [0, 1, 2, 4, 8, 15, 20],
    dpi_ranges: [{ min: 50, max: 10000, step: 10 }, { min: 10100, max: 42000, step: 100 }],
    extras: [...dev.caps.extras, { key: "lift_cal", label: "Kalibrasi lift-off", options: [], kind: { type: "slider", min: 0, max: 100, step: 5, unit: "%" } }],
  };
  dev.firmware = dev.firmware && { ...dev.firmware, max_dpi: 42000 };
  dev.settings = { ...dev.settings, debounce_ms: 8, extras: { ...dev.settings.extras, lift_cal: 40 } };
}

// ?cable=1: the per-connection limits a driver sets over the USB cable (polling stays at 1000 Hz)
if (new URLSearchParams(location.search).get("cable") === "1" && dev.caps) dev = { ...dev, cable: true, mode: "Kabel USB", limits: { rates_hz: [1000], dpi_ranges: null, debounce_opts: null } };
// ?nobat=1: a mouse without any battery (battery_none)
if (new URLSearchParams(location.search).get("nobat") === "1") dev = { ...dev, battery: null, battery_none: true };
// ?charging=dock: charging on a dock (no cable, the mouse reports it)
if (new URLSearchParams(location.search).get("charging") === "dock" && dev.battery) dev = { ...dev, battery: { ...dev.battery, charging: true } };
// ?keep=1: values the driver could not read (0 = leave as is): the active stage's DPI, polling, active stage
if (new URLSearchParams(location.search).get("keep") === "1" && dev.settings) {
  const dpi = [...dev.settings.dpi];
  dpi[Math.max(0, dev.settings.active_stage - 1)] = 0;
  dev = { ...dev, settings: { ...dev.settings, dpi, rate_idx: 0 } };
}
// ?reject=1: every apply fails, like a mouse that refuses the write
const reject = new URLSearchParams(location.search).get("reject") === "1";

// dev-only: a small model picker in the title bar to flip through every driver
const addPicker = () => {
  const box = document.createElement("div"); // the app's custom select (select.ts) puts its button next to the <select>
  box.className = "mock-pick";
  const sel = document.createElement("select");
  sel.title = "Preview: pilih driver mouse (hanya di mode dev)";
  sel.innerHTML = (mockCaps as { caps: Caps }[])
    .map(({ caps: c }) => `<option value="${c.id}" ${c.id === (pick?.caps.id ?? "spirit") ? "selected" : ""}>${c.id} · ${c.models[0] ?? c.name}</option>`)
    .join("");
  sel.onchange = () => {
    const p = new URLSearchParams(location.search);
    p.set("mouse", sel.value);
    location.search = p.toString();
  };
  box.append(sel);
  document.body.append(box);
};
// the mock loads behind a top-level await, so the page may already be parsed
if (document.readyState === "loading") addEventListener("DOMContentLoaded", addPicker);
else addPicker();

let prefs: Prefs = {
  tray_shows: "battery",
  autostart: true,
  osd: true,
  osd_sound: true,
  notify_full: true,
  notify_low: true,
  low_at: [20, 10],
  full_at: 100,
  crit_repeat: 10,
  osd_charge: true,
  osd_link: true,
  osd_pos: "bottom",
  osd_time: "normal",
  osd_style: "normal",
  osd_opacity: 96,
  ac_indicator: true, // badge while the software autoclicker runs
  unplug_remind: true,
  unplug_after_h: 2,
  weekly: true,
  undo_keep: 30,
  presets: [
    { name: "Kerja", driver: "spirit", settings: { ...settings, active_stage: 2 }, buttons },
    {
      name: "Gaming",
      driver: "spirit",
      settings: { ...settings, active_stage: 1, debounce_ms: 4, dpi: [800, 1600, 1600, 3200, 6400, 12000] },
      buttons: buttons.map((b, i) => (i === 4 ? ([0xf0, 1, 1, 0] as Button) : b)),
    },
  ],
  rules: [{ exe: "VALORANT-Win64-Shipping.exe", preset: "Gaming" }],
  saver: true,
  remind: true,
  remind_at: 21 * 60,
  stats: true,
  autoclick: { enabled: false, hotkey: 0x75, hold: false, interval_ms: 100, jitter_ms: 0, button: 0, double: false, repeat: 0, fixed: null },
  autoclick_running: false,
  onboard: null,
  macros: [
    {
      name: "Copy paste",
      events: [
        { kind: "key", code: 224, down: true, delay: 20 },
        { kind: "key", code: 6, down: true, delay: 15 },
        { kind: "key", code: 6, down: false, delay: 20 },
        { kind: "key", code: 224, down: false, delay: 80 },
        { kind: "key", code: 224, down: true, delay: 20 },
        { kind: "key", code: 25, down: true, delay: 15 },
        { kind: "key", code: 25, down: false, delay: 20 },
        { kind: "key", code: 224, down: false, delay: 10 },
      ],
    },
    null,
    {
      name: "Jump crouch",
      events: [
        { kind: "key", code: 44, down: true, delay: 40 },
        { kind: "key", code: 224, down: true, delay: 120 },
        { kind: "key", code: 44, down: false, delay: 10 },
        { kind: "key", code: 224, down: false, delay: 10 },
      ],
    },
  ],
};

const nowS = () => Math.floor(Date.now() / 1000);
let undo: Snap[] = [
  { t: nowS() - 3600, driver: "spirit", settings: { ...settings, active_stage: 2 }, buttons },
  { t: nowS() - 86400, driver: "spirit", settings: { ...settings, rate_idx: 3, debounce_ms: 4 }, buttons },
];

function usage() {
  const nowH = Math.floor(Date.now() / 3600_000);
  const hours = Array.from({ length: 30 }, (_, i) => {
    const h = nowH - 29 + i;
    const hr = new Date(h * 3600_000).getHours();
    const k = hr < 8 ? 0 : 0.3 + (((h * 53) % 10) / 10) * 1.2;
    return { h, left: Math.round(420 * k), right: Math.round(90 * k), middle: Math.round(4 * k), side: Math.round(12 * k), meters: 31 * k };
  }).filter((x) => x.left);
  return { days: days(), hours };
}

function days(): UsageDay[] {
  return Array.from({ length: 24 }, (_, i) => {
    const d = new Date(Date.now() - (23 - i) * 86400_000);
    const date = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
    const k = 0.5 + ((i * 37) % 10) / 10;
    return { date, left: Math.round(4200 * k), right: Math.round(900 * k), middle: 40, side: Math.round(120 * k), meters: 310 * k };
  });
}

function history(): BatteryInfo {
  const now = Date.now() / 1000;
  const samples: BatteryInfo["samples"] = [];
  let p = 95;
  let charging = false;
  for (let t = now - 30 * 86400; t < now; t += 600) {
    const hour = new Date(t * 1000).getHours();
    if (hour < 8) continue; // PC off at night
    if (p < 20) charging = true;
    if (p >= 100) charging = false;
    p = charging ? Math.min(100, p + 6) : Math.max(5, p - 0.35);
    samples.push({ t, p: Math.round(p), c: charging });
  }
  return { samples, estimate_hours: localStorage.getItem("mock-calib") ? null : 26, calib: { used_min: 25, drop: 1 } };
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

// ---- custom cursors (stage 1): sets live in memory here; Rust will keep them in the app folder and the registry
const svgCur = (body: string, w = 32) =>
  `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${w}" viewBox="0 0 32 32">${body}</svg>`)}`;
// built-in sets: one original shape per role, drawn in a few colour themes (fill F, outline O).
// The real app will ship these as .cur files made from the same drawings.
type Shape = { hot: [number, number]; draw: string };
const fillP = (d: string, extra = "") => `<path d="${d}" fill="{F}" stroke="{O}" stroke-width="1.6" stroke-linejoin="round"${extra}/>`;
const lineP = (d: string, w = 3, extra = "") =>
  `<path d="${d}" fill="none" stroke="{O}" stroke-width="${w + 3}" stroke-linecap="round"${extra}/><path d="${d}" fill="none" stroke="{F}" stroke-width="${w}" stroke-linecap="round"${extra}/>`;
const ARROW = "M5 3L5 25L10.5 20.2L14.2 28.4L17.8 26.8L14.2 18.8L21.8 18.8Z";
const WE = "M2 16L9 9V13H23V9L30 16L23 23V19H9V23Z";
const SHAPES: Record<CursorRole, Shape> = {
  Arrow: { hot: [5, 3], draw: fillP(ARROW) },
  Hand: { hot: [13, 3], draw: fillP("M11.5 4.5a1.8 1.8 0 0 1 3.6 0V14h.6v-2.4a1.8 1.8 0 0 1 3.6 0V14h.6v-1.4a1.8 1.8 0 0 1 3.6 0V14.6h.4a1.8 1.8 0 0 1 3.6 0V22c0 4-3 7-7 7h-2.8c-2.2 0-4.2-1.1-5.4-2.9L6.6 19.6a1.9 1.9 0 0 1 3-2.3L11.5 19.6Z") },
  IBeam: { hot: [16, 16], draw: fillP("M10.5 4H21.5V7.5H18V24.5H21.5V28H10.5V24.5H14V7.5H10.5Z") },
  Wait: { hot: [16, 16], draw: `<circle cx="16" cy="16" r="12" fill="{F}" stroke="{O}" stroke-width="1.6"/><path d="M16 8.5V16L21 19" fill="none" stroke="{O}" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>` },
  AppStarting: { hot: [4, 2], draw: fillP(ARROW, ' transform="translate(-1 -1) scale(.82)"') + `<circle cx="23.5" cy="23.5" r="6.5" fill="{F}" stroke="{O}" stroke-width="1.6"/><path d="M23.5 19.5V23.5L26 25" fill="none" stroke="{O}" stroke-width="2" stroke-linecap="round"/>` },
  Crosshair: { hot: [16, 16], draw: lineP("M16 3V11.5M16 20.5V29M3 16H11.5M20.5 16H29", 2.6) + `<circle cx="16" cy="16" r="2.4" fill="{F}" stroke="{O}" stroke-width="1.4"/>` },
  SizeAll: { hot: [16, 16], draw: fillP("M16 2L21.5 7.5H18V14H24.5V10.5L30 16L24.5 21.5V18H18V24.5H21.5L16 30L10.5 24.5H14V18H7.5V21.5L2 16L7.5 10.5V14H14V7.5H10.5Z") },
  No: { hot: [16, 16], draw: lineP("M16 5.5A10.5 10.5 0 1 1 15.99 5.5Z", 3.2) + lineP("M8.6 8.6L23.4 23.4", 3.2) },
  SizeWE: { hot: [16, 16], draw: fillP(WE) },
  SizeNS: { hot: [16, 16], draw: fillP(WE, ' transform="rotate(90 16 16)"') },
  SizeNWSE: { hot: [16, 16], draw: fillP(WE, ' transform="rotate(45 16 16)"') },
  SizeNESW: { hot: [16, 16], draw: fillP(WE, ' transform="rotate(-45 16 16)"') },
};
const THEMES: [id: string, name: string, fill: string, outline: string][] = [
  ["wisp-green", "Wisp hijau", "#b6f36b", "#0d0f0c"],
  ["snow", "Salju", "#ffffff", "#16181a"],
  ["ink", "Tinta", "#141414", "#ffffff"],
  ["neon-pink", "Neon pink", "#ff5fd2", "#1d0a18"],
  ["sky", "Langit", "#5ec8ff", "#06131c"],
  ["marker", "Stabilo", "#ffe14d", "#1c1700"],
];
const builtinSet = ([id, name, f, o]: (typeof THEMES)[number]): CursorSet => ({
  id,
  name,
  builtin: true,
  roles: Object.fromEntries(
    (Object.keys(SHAPES) as CursorRole[]).map((r) => [
      r,
      { file: `${id}-${r}.cur`, kind: "cur", hotspot: SHAPES[r].hot, w: 32, h: 32, preview: svgCur(SHAPES[r].draw.replaceAll("{F}", f).replaceAll("{O}", o)) } as CursorImg,
    ]),
  ),
});
// active null = the Windows default (Aero) cursors
let cursors: CursorState = { active: null, size: 32, sets: THEMES.map(builtinSet) };
const b64ToBytes = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const imgSize = (src: string) =>
  new Promise<[number, number]>((res) => {
    const im = new Image();
    im.onload = () => res([im.naturalWidth, im.naturalHeight]);
    im.onerror = () => res([0, 0]);
    im.src = src;
  });
async function importCursor(name: string, data: string): Promise<CursorImg> {
  const ext = name.toLowerCase().split(".").pop() ?? "";
  if (!["cur", "ani", "png"].includes(ext)) throw "Format tidak didukung. Pakai .cur, .ani, atau .png.";
  const bytes = b64ToBytes(data);
  if (bytes.length > 512 * 1024) throw "File terlalu besar (maksimal 512 KB).";
  const file = `${Date.now().toString(36)}.${ext === "png" ? "cur" : ext}`;
  if (ext === "ani") return { file, kind: "ani", hotspot: [0, 0], w: 32, h: 32, preview: null };
  const preview = `data:${ext === "png" ? "image/png" : "image/x-icon"};base64,${data}`;
  const [w, h] = await imgSize(preview);
  if (!w || !h) throw "File ini bukan gambar kursor yang valid.";
  if (w > 256 || h > 256) throw "Gambar terlalu besar (maksimal 256 × 256 piksel).";
  // a .cur keeps its own click point (ICONDIRENTRY: hotspot x at byte 10, y at byte 12)
  const dv = new DataView(bytes.buffer);
  const raw: [number, number] = ext === "cur" && bytes.length >= 14 ? [dv.getUint16(10, true), dv.getUint16(12, true)] : [0, 0];
  const hotspot: [number, number] = [Math.min(w - 1, raw[0]), Math.min(h - 1, raw[1])];
  return { file, kind: ext as "cur" | "png", hotspot, w, h, preview };
}


const handlers: Record<string, (a: any) => unknown> = {
  get_state: () => dev,
  cursor_state: () => cursors,
  cursor_import: ({ name, data }) => importCursor(name as string, data as string),
  cursor_save: async ({ set }) => {
    await wait(200);
    const st = set as CursorSet;
    if (!st.name.trim()) throw "Beri nama set dulu.";
    if (cursors.sets.some((x) => x.id === st.id && x.builtin)) throw "Set bawaan tidak bisa diubah. Buat salinannya dulu.";
    const i = cursors.sets.findIndex((x) => x.id === st.id);
    const sets = [...cursors.sets];
    if (i >= 0) sets[i] = { ...st, builtin: false };
    else sets.push({ ...st, builtin: false });
    return (cursors = { ...cursors, sets });
  },
  cursor_delete: ({ id }) => {
    if (cursors.sets.some((x) => x.id === id && x.builtin)) throw "Set bawaan tidak bisa dihapus.";
    return (cursors = { ...cursors, active: cursors.active === id ? null : cursors.active, sets: cursors.sets.filter((x) => x.id !== id) });
  },
  cursor_apply: async ({ id }) => (await wait(300), (cursors = { ...cursors, active: id as string })),
  // back to the Windows default (Aero) cursors
  cursor_reset: async () => (await wait(300), (cursors = { ...cursors, active: null })),
  // one size for every cursor (CursorBaseSize); Windows redraws at once, the active set is re-applied
  cursor_size: async ({ size }) => (await wait(150), (cursors = { ...cursors, size: size as number })),
  supported_mice: () => supported,
  refresh: () => dev,
  apply_settings: async ({ settings }) => {
    await wait(400);
    if (reject) throw ((dev = { ...dev, error: "Mouse menolak setting (tes ?reject=1)." }), dev.error);
    return (dev = { ...dev, settings, error: null }), dev;
  },
  apply_buttons: async ({ buttons }) => (await wait(300), (dev = { ...dev, buttons }), dev),
  export_profile: () => "C:\\Users\\you\\Downloads\\wispmouse-profile-1765700000.json",
  get_prefs: () => prefs,
  set_autostart: ({ enabled }) => (prefs = { ...prefs, autostart: enabled }),
  set_tray_shows: ({ value }) => (prefs = { ...prefs, tray_shows: value }),
  set_osd: ({ enabled }) => (prefs = { ...prefs, osd: enabled }),
  set_osd_sound: ({ enabled }) => (prefs = { ...prefs, osd_sound: enabled }),
  set_lang: () => null,
  set_notify_cfg: ({ cfg }) => (prefs = { ...prefs, ...(cfg as object) }),
  reset_mouse: async () => (
    await wait(500),
    (dev = {
      ...dev,
      settings: { rate_idx: 4, dpi_count: 6, active_stage: 3, dpi: [400, 800, 1600, 3200, 6400, 12000], scroll_reversed: false, debounce_ms: 8 },
      buttons: [[32, 1, 0, 0], [32, 2, 0, 0], [32, 4, 0, 0], [32, 8, 0, 0], [32, 16, 0, 0], [33, 85, 0, 0], [33, 56, 1, 0], [33, 56, 255, 0]],
    }),
    dev
  ),
  reset_app: () => prefs,
  clear_data: () => null,
  export_app_settings: () => "C:\\Users\\you\\Downloads\\wispmouse-app-settings-1.json",
  import_app_settings: ({ json }) => JSON.parse(json as string).window ?? null,
  delete_presets: () => (prefs = { ...prefs, presets: [], rules: [] }),
  preview_popup: () => null, // the real one shows a popup on the desktop
  set_notify: ({ which, enabled }) => (prefs = { ...prefs, [which === "full" ? "notify_full" : "notify_low"]: enabled }),
  save_preset: ({ name }) => (prefs = { ...prefs, presets: [...prefs.presets.filter((p) => p.name !== name), { name, settings: dev.settings!, buttons: dev.buttons! }] }),
  delete_preset: ({ name }) => (prefs = { ...prefs, presets: prefs.presets.filter((p) => p.name !== name), rules: prefs.rules.filter((r) => r.preset !== name) }),
  apply_preset: async ({ name }) => {
    await wait(400);
    const p = prefs.presets.find((x) => x.name === name)!;
    dev = { ...dev, settings: p.settings };
    return dev;
  },
  set_rules: ({ rules }: { rules: AppRule[] }) => (prefs = { ...prefs, rules }),
  open_apps: () => ["chrome.exe", "Code.exe", "Discord.exe", "Spotify.exe", "VALORANT-Win64-Shipping.exe"],
  battery_info: () => history(),
  set_feature: ({ which, enabled }) => (prefs = { ...prefs, [which]: enabled }),
  set_remind_at: ({ minutes }) => (prefs = { ...prefs, remind_at: minutes }),
  undo_list: () => undo,
  undo_restore: async ({ index }) => {
    await wait(400);
    const s = undo[index];
    undo = [{ t: nowS(), settings: dev.settings!, buttons: dev.buttons! }, ...undo];
    dev = { ...dev, settings: s.settings, buttons: s.buttons };
    return dev;
  },
  usage_stats: () => usage(),
  undo_clear: () => ((undo.length = 0), []),
  set_undo_keep: ({ keep }) => ((prefs = { ...prefs, undo_keep: keep }), undo.splice(keep as number), undo),
  set_autoclick: ({ cfg }) => (prefs = { ...prefs, autoclick: cfg }),
  pick_position: async () => (await wait(3000), [960, 540]),
  onboard_autoclick: async ({ button, click, periodMs, hold }) => {
    await wait(600);
    const b = structuredClone(dev.buttons!);
    b[button] = [0x70, 9, 1, hold ? 2 : 3];
    dev = { ...dev, buttons: b };
    prefs = { ...prefs, onboard: { button, click, period_ms: periodMs, hold } };
    return dev;
  },
  save_macros: async ({ macros }) => {
    await wait(700);
    prefs = { ...prefs, macros };
    const defaults: Button[] = [[0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0]];
    const filled = (s: number) => (s === 9 ? !!prefs.onboard : !!macros[s]);
    dev = { ...dev, buttons: dev.buttons!.map((b, i) => (b[0] === 0x70 && !filled(b[1]) ? defaults[i] : b)) };
    return dev;
  },
  bind_macro: async ({ button, slot, mode, count }) => {
    await wait(300);
    const b = structuredClone(dev.buttons!);
    b[button] = [0x70, slot, count, mode];
    dev = { ...dev, buttons: b };
    return dev;
  },
  onboard_remove: async () => {
    await wait(300);
    const defaults: Button[] = [[0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0]];
    dev = { ...dev, buttons: dev.buttons!.map((b, i) => (b[0] === 0x70 && b[1] === 9 ? defaults[i] : b)) };
    prefs = { ...prefs, onboard: null };
    return dev;
  },
};

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const h = handlers[cmd];
  if (!h) throw new Error(`mock: no handler for ${cmd}`);
  return structuredClone(await h(args)) as T;
}

const subs: Record<string, ((e: { payload: unknown }) => void)[]> = {};
export async function listen<T>(event: string, cb: (e: { payload: T }) => void) {
  (subs[event] ??= []).push(cb as (e: { payload: unknown }) => void);
  return () => {};
}
// preview only: mockPlug(false) / mockPlug(true) in the console simulates pulling out / plugging in the dongle
(window as unknown as { mockPlug: (on: boolean) => void }).mockPlug = (on: boolean) => {
  dev = { ...dev, connected: on };
  subs.state?.forEach((cb) => cb({ payload: structuredClone(dev) }));
};
