// Dev-only stand-in for the Rust side, with data shaped like the user's mouse.
// URL options: ?mice=2..4 (that many connected, see devmode/), ?state=off | sleep | charging | official | new (no mouse seen yet: supported-mice list)
import { rebaseSettings } from "../core/rebase";
import { badgeSpot, initDev, isUnknown } from "./devmode/devmode";
import { DEV_MOUSE, devMouse } from "./devmouse";
import type { UpdateInfo, AppRule, BatteryInfo, Button, Caps, CursorImg, CursorRole, CursorSet, CursorState, DevState, Prefs, Settings, Snap, Supported, UsageDay, Light } from "../core/types";
import allCaps from "../mock-caps.json";
import log from "../changelog.json";
// one row per driver (model null); variant rows hold one model's own caps, shown with ?model=<name>
const mockCaps = (allCaps as { model?: string | null }[]).filter((x) => !x.model) as typeof allCaps;
const modelQ = new URLSearchParams(location.search).get("model");

const buttons: Button[] = [
  [0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0],
  [0x20, 16, 0, 0], [0x21, 0x55, 0, 0], [0x21, 0x38, 1, 0], [0x21, 0x38, 0xff, 0],
];
const settings: Settings = { rate_idx: 4, dpi_count: 6, active_stage: 3, dpi: [400, 800, 1600, 3200, 6400, 12000], scroll_reversed: false, debounce_ms: 8 };

// same values as driver::spirit::CAPS
const spiritCaps = (mockCaps as unknown as { caps: Caps }[]).find((d) => d.caps.id === "spirit")!.caps;
// same as driver::supported(): every model of every driver, in driver order
// as Rust supported_mice(): a driver that never opens its mouse yet comes with hidden: true
const supported: Supported[] = (mockCaps as { caps: Caps; hidden?: boolean }[]).flatMap(({ caps: c, hidden }) => c.models.map((name) => ({ name, driver: c.id, verified: c.verified, settings: c.settings, hidden: !!hidden, debounce: c.debounce_max > 0, scroll_reverse: c.scroll_reverse })));
// ?mouse=<driver id> (pro = spirit-pro): caps + sample settings straight from the Rust drivers
// (src-tauri: `cargo test export_mock_caps -- --ignored` rewrites mock-caps.json)
const mouseQ = new URLSearchParams(location.search).get("mouse");
type CapsRow = { caps: Caps; sample_settings: Settings | null; model?: string | null };
const wantId = mouseQ === "pro" ? "spirit-pro" : mouseQ;
// a model without its own row uses its driver's row, under its own name
// ?mouse=dev-mouse: made up, every feature at once (devmouse.ts); not in the supported-mice list
const devRow = devMouse(allCaps as unknown as CapsRow[]);
const rowOf = (id: string | null, model: string | null) =>
  id === DEV_MOUSE ? devRow : (allCaps as unknown as CapsRow[]).find((d) => d.caps.id === id && !!model && d.model === model) ?? (mockCaps as unknown as CapsRow[]).find((d) => d.caps.id === id);

// the mouse in use and what this file keeps for it, filled by openMouse()
let dev!: DevState;
let proProfiles: Pick<DevState, "settings" | "buttons" | "light" | "stored">[] = [];
let onbSave = false;
let onbTry = false;
let onbMarks: Record<string, number> = {};
let onbDpi = { dpi: [] as number[], dpi_count: 0 };
let onbKept: Pick<DevState, "buttons" | "stored" | "profile" | "light"> | null = null;
let onbOwn: Caps | null = null; // the caps of a row that has buttons_on_save itself
const tryQ = new URLSearchParams(location.search).get("try");
// ?try=works: every mouse was first seen long ago, so "Semua fitur jalan di mouse ini?" shows (not on SUPPORTED ones)
if (tryQ === "works") localStorage.setItem("spirit-ui", JSON.stringify({ ...JSON.parse(localStorage.getItem("spirit-ui") ?? "{}"), works: Object.fromEntries(supported.map((m) => [m.name, 1])) }));

// ?try=onboard: a Logitech mouse on its onboard profile (stages shown, values locked) until Mode profil is "Dari PC"
// ?try=onboard-save: the same, on a mouse whose stages can be saved into its memory (stages_on_save)
// ?model=PRO X Superlight, G PRO Wireless and G703 do the same by themselves: their rows in mock-caps.json have buttons_on_save
// ?try=pc-mode with one of those: G HUB left it in "Dari PC", so only one DPI and the polling show until "Pakai memori mouse"
const stageOpts = [1, 2, 3, 4, 5].map((n): [number, string] => [n, `Stage ${n}`]);
// as ONBOARD_ACTIONS in logitech.rs
const ONB_ACTIONS: [string, string, Button][] = [
  ["Mouse", "Klik kiri", [0x20, 1, 0, 0]],
  ["Mouse", "Klik kanan", [0x20, 2, 0, 0]],
  ["Mouse", "Klik tengah", [0x20, 4, 0, 0]],
  ["Mouse", "Back", [0x20, 8, 0, 0]],
  ["Mouse", "Forward", [0x20, 16, 0, 0]],
  ["Mouse", "Nonaktif", [0, 0, 0, 0]],
  ["DPI", "DPI +", [0xF0, 1, 1, 0]],
  ["DPI", "DPI −", [0xF0, 1, 2, 0]],
  ["DPI", "Ganti stage DPI", [0xF0, 1, 3, 0]],
  ["DPI", "DPI Shift (tahan)", [0xC0, 0x90, 7, 0]],
  ["DPI", "DPI bawaan", [0xC0, 0x90, 6, 0]],
  ["Media", "Volume +", [0x30, 0xE9, 0, 0]],
  ["Media", "Volume −", [0x30, 0xEA, 0, 0]],
  ["Media", "Mute", [0x30, 0xE2, 0, 0]],
  ["Media", "Play / Pause", [0x30, 0xCD, 0, 0]],
  ["Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]],
  ["Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]],
  ["Khusus", "G-Shift (lapis kedua)", [0xC0, 0x90, 0x0B, 0]],
  ["Khusus", "Profil berikutnya", [0xC0, 0x90, 8, 0]],
  ["Khusus", "Profil sebelumnya", [0xC0, 0x90, 9, 0]],
  ["Khusus", "Ganti profil", [0xC0, 0x90, 0x0A, 0]],
];
const onbCaps = (host: boolean): Caps => onbOwn && !host ? onbOwn : ({
  ...dev.caps!, lighting: null, light_on_save: false, rate_on_save: false, dpi_readonly: !host, max_stages: host ? 1 : 5, save_permanent: onbSave && !host, stages_on_save: onbSave && !host,
  buttons_on_save: false, buttons: false, macros: false, profiles: 0,
  ...(onbSave && !host
    ? { buttons_on_save: true, buttons: true, macros: true, no_key_combos: false, profiles: 5, remappable: [0, 1, 2, 3, 4], button_labels: ["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "", "", ""],
        button_actions: ONB_ACTIONS.map(([group, label, code]) => ({ group, label, code })), macro_slots: 10, macro_max_events: 40, macro_max_delay: 65535, macro_modes: [0, 2], macro_max_count: 1, macro_keys_only: true, macro_readable: true, macro_needs_button: true }
    : {}),
  extras: [
    { key: "profile_mode", label: "Mode profil", options: [[1, "Onboard"], [2, "Dari PC"]] },
    ...(onbSave && !host ? [{ key: "default_stage", label: "Stage DPI bawaan", options: stageOpts }, { key: "shift_stage", label: "Stage DPI shift", options: stageOpts }] : []),
  ],
}) as Caps;
// the profiles in the memory of ?try=onboard-save: profile 1 in use, 2 enabled, 3..5 off
const off8 = (): Button[] => Array.from({ length: 8 }, () => [0, 0, 0, 0]);
const revOf = (d: DevState) => [...JSON.stringify([d.profile, d.settings?.dpi, d.settings?.dpi_count, d.settings?.extras, d.settings?.rate_idx, d.light, d.buttons, d.stored && { ...d.stored, rev: 0 }])].reduce((h, c) => (Math.imul(h, 31) + c.charCodeAt(0)) >>> 0, 7);
const onbRev = () => {
  if (dev.stored) dev = { ...dev, stored: { ...dev.stored, rev: revOf(dev) } };
};
const stagePart = (s: Settings) => JSON.stringify([s.dpi_count, s.dpi, s.extras?.default_stage, s.extras?.shift_stage, !!dev.caps?.rate_on_save && s.rate_idx]);
function onbSwitch() {
  const s = dev.settings!;
  const host = s.extras?.profile_mode === 2;
  if (!onbTry || host === !dev.caps!.dpi_readonly) return;
  if (onbSave && host) (onbKept = { buttons: dev.buttons, stored: dev.stored, profile: dev.profile, light: dev.light }), (dev = { ...dev, buttons: structuredClone(buttons), stored: null, profile: null, light: null });
  else if (onbSave) dev = { ...dev, ...onbKept };
  dev = { ...dev, caps: onbCaps(host), settings: host ? { ...s, dpi: [s.dpi[s.active_stage - 1], 0, 0, 0, 0, 0, 0, 0], dpi_count: 1, active_stage: 1, extras: { profile_mode: 2 } } : { ...s, ...structuredClone(onbDpi), active_stage: 3, extras: { profile_mode: 1, ...onbMarks } } };
}
/** Makes mouse `id` (caps id) the one in use, fresh from its row in mock-caps.json. `url`: the options for it in the address. */
function openMouse(id: string | null, modelQ: string | null, url: URLSearchParams) {
  const tryQ = url.get("try");
  plugIn(id, modelQ, url.get("state"));
  tryCaps(url);
  tryExample(tryQ);
  tryLimits(tryQ);
  fillProfiles(tryQ, url.get("keep") === "1");
  setConnection(url);
  fillOnboard(tryQ);
  // ?try=readonly: a mouse the driver only reads
  if (url.get("try") === "readonly" && dev.caps) dev = { ...dev, caps: { ...dev.caps, read_only: true, dpi_readonly: true } };
  // ?charging=dock: charging on a dock (no cable, the mouse reports it)
  if (url.get("charging") === "dock" && dev.battery) dev = { ...dev, battery: { ...dev.battery, charging: true } };
  // ?keep=1: values the driver could not read (0 = leave as is): the active stage's DPI, polling, active stage
  if (url.get("keep") === "1" && dev.settings) {
    const dpi = [...dev.settings.dpi];
    dpi[Math.max(0, dev.settings.active_stage - 1)] = 0;
    dev = { ...dev, settings: { ...dev.settings, dpi, rate_idx: 0 } };
  }
  if (modelQ && isUnknown(modelQ)) dev = { ...dev, unknown_model: true, firmware: dev.firmware && { ...dev.firmware, model: "WISPMOUSE" } };
}

/** The mouse itself; `q`: ?state=. */
function plugIn(id: string | null, modelQ: string | null, q: string | null) {
  const pick = rowOf(id, modelQ);

  dev = {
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
      firmware: { name: pick.caps.name, receiver: "", mouse: "", model: modelQ ?? pick.caps.models[0] ?? pick.caps.name, max_dpi: pick.caps.dpi_max },
      battery: pick.caps.battery ? dev.battery : null,
      settings: pick.sample_settings ? structuredClone(pick.sample_settings) : null,
      buttons: structuredClone(buttons), // stand-in, like the worker does for mice without button remap
      caps: pick.caps,
    };
}

function tryCaps(url: URLSearchParams) {
  // ?try=no-fw: a driver that does not know the model or the highest DPI (max_dpi 0, model "")
  if (url.get("try") === "no-fw" && dev.firmware) dev.firmware = { ...dev.firmware, name: "", model: "", max_dpi: 0 };
  // ?try=new-caps: preview the caps fields the drivers are about to get (debounce_opts, dpi_ranges, slider extra)
  if (url.get("try") === "new-caps" && dev.caps && dev.settings) {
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
}

function tryExample(tryQ: string | null) {
  // ?try=max / plain-light / no-read: made-up mice for what the next drivers may have (not real models)
  if (dev.caps && dev.settings && ["max", "plain-light", "no-read", "one-key"].includes(tryQ ?? "")) {
    const c = dev.caps;
    const light = c.lighting ?? { stage_colors: true, effects: [[0, "Mati"], [1, "Menyala"], [2, "Bernapas"]] as [number, string][], brightness: [1, 10] as [number, number], speed: [1, 5] as [number, number] };
    if (tryQ === "max") {
      const rates_hz = [125, 250, 500, 1000, 2000, 4000];
      dev.caps = { ...c, name: "Contoh Max", rates_hz, max_stages: 8, profiles: 8, remappable: [1, 2, 3, 4, 5, 6, 7], macro_slots: 10, macro_min_events: 1, macro_max_events: 12, macro_whole_pool: true, lighting: light };
      dev.settings = { ...dev.settings, dpi_count: 8, dpi: [400, 800, 1600, 3200, 6400, 12000, 18000, 26000], active_stage: 7 };
    } else if (tryQ === "one-key") {
      dev.caps = { ...c, name: "Contoh", combo_max_keys: 1, macro_max_count: 1, lighting: { ...light, brightness: [1, 3], speed: [1, 3] } };
    } else if (tryQ === "plain-light") {
      const effects = ["Mati", "Menyala", "Bernapas", "Pelangi", "Gelombang", "Reaktif", "Neon", "Komet"].map((l, i): [number, string] => [i, l]);
      dev.caps = { ...c, name: "Contoh", profiles: 5, lighting: { stage_colors: false, effects, brightness: [1, 4], speed: null } };
    } else {
      // a mouse that takes settings but does not tell them, with buttons named by its driver
      dev.caps = { ...c, name: "Contoh", profiles: 5, button_labels: ["Kiri", "Kanan", "Tengah", "Samping bawah tambahan", "Samping depan", "", "", ""], remappable: [1, 2, 3, 4], macro_modes: [2, 3], combo_max_keys: 2, lighting: light };
      dev.buttons = Array.from({ length: 8 }, () => [0xc0, 0xff, 0xff, 0xff]);
      dev.settings = { ...dev.settings, extras: {} };
    }
  }
}

function tryLimits(tryQ: string | null) {
  // ?try=save-perm: a mouse whose settings can be made permanent from its button
  if (tryQ === "save-perm" && dev.caps) dev = { ...dev, caps: { ...dev.caps, save_permanent: true } };

  // ?try=pc-buttons: button choices kept by the app (Dell MS900)
  if (tryQ === "pc-buttons" && dev.caps) dev = { ...dev, caps: { ...dev.caps, buttons_on_pc: true } };

  // ?try=limits: a connected mouse that allows fewer buttons than its model, and forgets its settings when switched off
  if (tryQ === "limits" && dev.caps) dev = { ...dev, caps: { ...dev.caps, settings_volatile: true }, limits: { rates_hz: null, dpi_ranges: null, debounce_opts: null, remappable: [1, 2, 3, 4] } };
}

function fillProfiles(tryQ: string | null, KEEP: boolean) {
  // Spirit Pro: sample light and one set of values per onboard profile (the caps come from mock-caps.json).
  proProfiles = [];
  if (dev.caps?.lighting && dev.settings) {
    const l = dev.caps.lighting!;
    const light: Light = {
      colors: ["#ff3b30", "#0a84ff", "#34c759", "#ffd60a", "#bf5af2", "#ffffff", "#ff9500", "#00c7be"].slice(0, l.stage_colors ? dev.settings.dpi_count : dev.caps.light_names?.length || 1),
      effect: l.effects[1]?.[0] ?? null, brightness: l.brightness?.[1] ?? null, speed: l.speed?.[0] ?? null,
    };
    const btns = structuredClone(dev.buttons!);
    if (KEEP) {
      light.colors[1] = null;
      light.effect = light.speed = null;
      btns[3] = [0xc0, 1, 2, 3]; // an action Wispmouse does not know
    }
    if (tryQ === "no-read") Object.assign(light, { colors: light.colors.map(() => null), effect: null, brightness: null, speed: null });
    proProfiles = Array.from({ length: dev.caps.profiles! || 1 }, (_, i) => ({
      settings: { ...dev.settings!, active_stage: i ? Math.min(i + 1, dev.settings!.dpi_count) : dev.settings!.active_stage },
      buttons: structuredClone(btns),
      light: { ...structuredClone(light), effect: i && tryQ !== "no-read" ? (l.effects[i % l.effects.length]?.[0] ?? null) : light.effect },
    }));
    dev = { ...dev, ...structuredClone(proProfiles[0]), profile: KEEP || tryQ === "no-read" ? null : 1 };
  }

  // Spirit: profiles that hold only the buttons
  if (dev.caps?.profiles && !dev.caps.lighting && dev.settings) {
    proProfiles = Array.from({ length: dev.caps.profiles }, () => ({ settings: dev.settings, buttons: structuredClone(dev.buttons) }));
    if (proProfiles[1]) proProfiles[1].buttons![2] = [0x20, 1, 0, 0];
    dev = { ...dev, profile: 1 };
  }
}

function setConnection(url: URLSearchParams) {
  // ?cable=1: the per-connection limits a driver sets over the USB cable (polling stays at 1000 Hz)
  if (url.get("cable") === "1" && dev.caps) dev = { ...dev, cable: true, mode: "Kabel USB", limits: { rates_hz: [1000], dpi_ranges: null, debounce_opts: null } };
  // ?stale=1: the mouse sends no new battery level, the last known one is shown
  if (url.get("stale") === "1" && dev.battery) dev = { ...dev, battery: { ...dev.battery, stale: true } };
  // ?nobat=1: a mouse without any battery (battery_none)
  if (url.get("nobat") === "1") dev = { ...dev, battery: null, battery_none: true };
  // ?unknown=1: a mouse of a known family whose model isn't in the list yet
  if (url.get("unknown") === "1") dev = { ...dev, unknown_model: true };
  // ?try=keys-blocked: Windows does not run the mouse's own keyboard
  if (url.get("try") === "keys-blocked") dev = { ...dev, keys_blocked: true };
  // ?try=atk-unknown: an ATK Compx mouse whose model is unknown (like device.rs: no DPI writes, basic settings only)
  if (url.get("try") === "atk-unknown" && dev.caps)
    dev = { ...dev, unknown_model: true, firmware: { ...dev.firmware!, model: "ATK (model belum dikenal)" }, caps: { ...dev.caps, id: "atk-unknown", name: "ATK (model belum dikenal)", dpi_readonly: true, buttons: false, macros: false, lighting: null, profiles: 0, extras: [] } as unknown as Caps };
}

/** Logitech: what is stored in the mouse. */
function fillOnboard(tryQ: string | null) {
  const own = !tryQ || tryQ === "pc-mode";
  onbOwn = own && dev.caps?.buttons_on_save ? dev.caps : null;
  onbSave = tryQ === "onboard-save" || (own && !!dev.caps?.buttons_on_save);
  onbTry = (!!tryQ?.startsWith("onboard") || onbSave) && !!dev.caps;
  onbMarks = onbSave ? { default_stage: 2, shift_stage: 1 } : {};
  onbDpi = { dpi: [800, 1200, 1600, 2400, 3200, 0, 0, 0], dpi_count: 5 };
  if (onbTry) dev = { ...dev, caps: onbCaps(false), settings: { ...dev.settings!, ...structuredClone(onbDpi), active_stage: 3, extras: { ...(onbOwn ? dev.settings!.extras : {}), profile_mode: 1, ...onbMarks } } };
  if (onbSave && dev.caps) {
    // left, right, middle, back, forward, the DPI button, then the two on the right side
    const more: Button[] = [[0xf0, 1, 3, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0]];
    const btns = off8().map((b, i) => (dev.caps!.remappable!.includes(i) ? [...structuredClone(buttons.slice(0, 5)), ...more][i] : b));
    const gshift = off8();
    gshift[1] = [0x30, 0xe9, 0, 0];
    gshift[3] = [0xc0, 0xfd, 7, 0]; // a macro made by G HUB
    const enabled = [true, true, false, false, false];
    proProfiles = enabled.map((_, i) => structuredClone({ settings: dev.settings, buttons: btns, light: dev.light, stored: { rev: 0, name: i ? "" : "Kerja", enabled, gshift } }));
    dev = { ...dev, ...structuredClone(proProfiles[0]), profile: 1 };
    onbRev();
  }
  onbKept = null;
  // the two Logitechs with a stored rate go up to 1000 Hz
  if (onbOwn?.rate_on_save) dev = { ...dev, limits: { rates_hz: [125, 250, 500, 1000], dpi_ranges: null, debounce_opts: null } };
  if (tryQ === "pc-mode" && onbTry) (dev = { ...dev, settings: { ...dev.settings!, extras: { ...dev.settings!.extras, profile_mode: 2 } } }), onbSwitch();
}
openMouse(wantId, modelQ, new URLSearchParams(location.search));
/** Puts the mouse in use aside with all it has, and takes such a one back (several mice connected). */
const bag = () => ({ dev, proProfiles, onbSave, onbTry, onbMarks, onbDpi, onbKept, onbOwn, macros: prefs.macros });
function unbag(b: ReturnType<typeof bag>) {
  ({ dev, proProfiles, onbSave, onbTry, onbMarks, onbDpi, onbKept, onbOwn } = b);
  prefs = { ...prefs, macros: b.macros };
}
// ?reject=1: every apply fails, like a mouse that refuses the write
/** ?try=consent: macros on the mouse can't be read, so writing over them needs a yes; window.mockAsked lists every try. */
const asked: string[] = ((window as unknown as { mockAsked: string[] }).mockAsked = []);
function needsYes(cmd: string, confirmed: unknown) {
  if (tryQ !== "consent") return;
  asked.push(`${cmd}:${confirmed === true}`);
  if (!confirmed) throw "Macro lama di slot 1 tidak bisa dibaca atau dikembalikan. Setujui dulu untuk menimpanya.";
}
let reject = new URLSearchParams(location.search).get("reject") === "1";

let prefs: Prefs = {
  tray_shows: "battery",
  autostart: true,
  osd: true,
  osd_sound: true,
  osd_volume: 100,
  sound_master: true,
  auto_update: true,
  update_popup: true,
  update_every_h: 1,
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
  ac_badge_pos: "top-right",
  ac_badge_at: "top-right",
  unplug_remind: true,
  unplug_after_h: 2,
  weekly: true,
  undo_keep: 30,
  presets: [
    { name: "Kerja", driver: "spirit", rate_hz: 1000, settings: { ...settings, active_stage: 2 }, buttons },
    {
      name: "Gaming",
      driver: "spirit",
      rate_hz: 1000,
      settings: { ...settings, active_stage: 1, debounce_ms: 4, dpi: [800, 1600, 1600, 3200, 6400, 12000] },
      buttons: buttons.map((b, i) => (i === 4 ? ([0xf0, 1, 1, 0] as Button) : b)),
    },
  ],
  rules: [{ exe: "VALORANT-Win64-Shipping.exe", preset: "Gaming" }],
  saver: true,
  remind: true,
  remind_at: 21 * 60,
  stats: true,
  autoclick: {
    enabled: false, hotkey: 0x75, hold: false, interval_ms: 100, cps: 10, press_ms: 20, button: 0,
    advanced: false, jitter_ms: 0, double: false, repeat: 0, fixed: null, points: [], key: 0, keep: false, delay_s: 0, limit_s: 0,
  },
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
  { t: nowS() - 3600, driver: "spirit", rate_hz: 1000, settings: { ...settings, active_stage: 2 }, buttons },
  { t: nowS() - 86400, driver: "spirit", rate_hz: 500, settings: { ...settings, rate_idx: 3, debounce_ms: 4 }, buttons },
];
// ?try=rates: setups stored on mice with another polling list, and one whose rate Razer no longer offers
if (tryQ === "rates") {
  const n = dev.settings!;
  const on = (name: string, driver: string, rate_idx: number, rate_hz: number) => ({ name, driver, rate_hz, settings: { ...n, rate_idx }, buttons });
  prefs = { ...prefs, presets: [on("ATK 2000", "atk-3395", 5, 2000), on("Razer 500", "razer", 2, 500), on("Razer 250", "razer", 0, 250), { ...on("Razer 125, moved", "razer", 4, 125), own_rate: true }, { ...on("Razer 500, moved", "razer", 1, 500), own_rate: true }, { ...on("Logi deb 99", "logitech", 4, 1000), settings: { ...n, rate_idx: 4, debounce_ms: 99 } }, { ...on("ATK deb 99", "atk-3395", 4, 1000), settings: { ...n, rate_idx: 4, debounce_ms: 99 } }, { ...on("ATK deb 255", "atk-3395", 4, 1000), settings: { ...n, rate_idx: 4, debounce_ms: 255 } }] };
  // a model with its own list (MCHOSE 500..4000): 1.0.7 stored the Hz of the brand's list next to the right index
  if (dev.caps?.id === "mchose") {
    dev = { ...dev, caps: { ...dev.caps, rates_hz: [500, 1000, 2000, 4000] }, settings: { ...n, rate_idx: 1 }, limits: null };
    prefs.presets.unshift(on("old 1000", "mchose", 2, 500), { ...on("new 1000", "mchose", 2, 1000), own_rate: true }, { ...on("new 2000, moved", "mchose", 5, 2000), own_rate: true }, on("old 4000", "mchose", 4, 2000));
  }
  undo = prefs.presets.map((p, i) => ({ t: nowS() - i * 600, driver: p.driver, rate_hz: p.rate_hz, own_rate: p.own_rate, settings: p.settings, buttons }));
  if (new URLSearchParams(location.search).has("slow")) dev = { ...dev, limits: { rates_hz: [125, 250], dpi_ranges: null, debounce_opts: null } };
}
// Spirit Pro: history entries belong to an onboard profile
if (dev.caps?.id === "spirit-pro" && proProfiles.length)
  undo = [1, 2].map((n) => ({ t: nowS() - n * 600, driver: "spirit-pro", settings: dev.settings!, buttons: dev.buttons!, light: { ...dev.light!, brightness: 3 }, profile: n })).concat(
    // saved before the app could read this mouse's buttons: no light, the button table is only filler
    [{ t: nowS() - 90000, driver: "spirit-pro", settings: dev.settings!, buttons: Array(8).fill([0, 0, 0, 0]) } as never],
  );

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
  // the dev panel moved the battery: the graph ends at that level
  if (dev.battery?.percent != null && ![62, 84].includes(dev.battery.percent)) samples.push({ t: now, p: dev.battery.percent, c: dev.battery.charging });
  return { samples, estimate_hours: localStorage.getItem("mock-calib") ? null : Math.max(1, Math.round((26 * (dev.battery?.percent ?? 62)) / 62)), calib: { used_min: 25, drop: 1 } };
}

/** What the mouse with a screen shows at first: a frame and as many squares as the number of the profile. */
const screens: Record<number, number[]> = {};
function testPicture(n: number): number[] {
  const [w, h] = dev.caps!.screen!;
  const lit = (x: number, y: number) => !x || !y || x === w - 1 || y === h - 1 || (y >= 12 && y < 24 && x >= 8 && x < 8 + n * 20 && (x - 8) % 20 < 12);
  return Array.from({ length: (w * h) / 8 }, (_, i) => Array.from({ length: 8 }, (_, b) => lit((i * 8 + b) % w, Math.floor((i * 8) / w))).reduce((v, on) => (v << 1) | (on ? 1 : 0), 0));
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

// the newest real entry that is long enough to scroll, as if it were the next version
// this preview "runs" the newest entry of the changelog; an update is one version further
const NOW_V = log[0].version;
const NEXT_V = NOW_V.replace(/\d+$/, (n) => String(Number(n) + 1));
const UPD_NOTES = JSON.stringify({ ...(log.find((e) => e.added.length > 3) ?? log[0]), version: NEXT_V, date: "2026-12-27" });
let upd: UpdateInfo = tryQ === "update"
  ? { current: NOW_V, latest: NEXT_V, ready: true, progress: null, notes: UPD_NOTES, date: "2026-12-27T10:00:00Z", last_check: Date.now() - 12 * 60_000, checking: false, error: null }
  : { current: NOW_V, latest: NOW_V, ready: false, progress: null, notes: null, date: null, last_check: Date.now() - 3 * 3600_000, checking: false, error: null };
let offline = tryQ === "offline";
/** fake download: progress events, then ready */
function mockDownload() {
  let p = 0;
  upd = { ...upd, progress: 0 };
  const t = setInterval(() => {
    if (upd.progress == null) return clearInterval(t); // the dev panel chose another state meanwhile
    p = Math.min(1, p + 0.12);
    upd = p < 1 ? { ...upd, progress: p } : { ...upd, progress: null, ready: true };
    subs["update-status"]?.forEach((cb) => cb({ payload: structuredClone(upd) }));
    if (p >= 1) clearInterval(t);
  }, 250);
}
const handlers: Record<string, (a: any) => unknown> = {
  get_state: () => dev,
  // ?try=update: an update is downloaded and waiting; "Cek update" otherwise finds the next version and downloads it
  update_ready: () => (upd.ready ? upd.latest : null),
  update_info: () => upd,
  check_update: async () => {
    await wait(900);
    upd = { ...upd, checking: false, last_check: Date.now(), latest: NEXT_V, notes: UPD_NOTES, date: "2026-12-27T10:00:00Z", error: offline ? "offline" : null };
    if (offline) upd = { ...upd, latest: null };
    else if (!upd.ready) mockDownload();
    return upd;
  },
  update_install: async () => { await wait(800); throw new Error("mock: no installer in the preview"); },
  set_update_prefs: ({ cfg }) => (prefs = { ...prefs, ...cfg }),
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
  find_mice: () => devMode.look(),
  use_mouse: async ({ id }) => (await wait(500), devMode.use(id as string), dev),
  apply_settings: async ({ settings, base, profile }) => {
    onProfile(profile);
    (window as unknown as { mockSent: unknown }).mockSent = { settings, base };
    await wait(400);
    if (reject) throw ((dev = { ...dev, error: "Mouse menolak setting (tes ?reject=1)." }), dev.error);
    if (dev.caps?.stages_on_save && stagePart(settings as Settings) !== stagePart(dev.settings!)) throw dev.caps.rate_on_save && (settings as Settings).rate_idx !== dev.settings!.rate_idx ? 'Polling rate disimpan di memori mouse: pakai tombol "Simpan permanen di mouse". Tidak ada yang ditulis.' : 'Stage DPI disimpan di memori mouse: pakai tombol "Simpan permanen di mouse". Tidak ada yang ditulis.';
    return (dev = { ...dev, settings: base ? rebaseSettings(settings as Settings, base as Settings, dev.settings!) : settings, error: null, unsaved: !!dev.caps?.screen }), onbSwitch(), dev;
  },
  apply_buttons: async ({ buttons, base, profile, confirmed }) => {
    (window as unknown as { mockSentB: unknown }).mockSentB = { buttons, base };
    needsYes("apply_buttons", confirmed);
    onProfile(profile);
    await wait(300);
    if (reject) throw "Mouse menolak tombol (tes ?reject=1).";
    if (dev.caps?.buttons_on_save && JSON.stringify(buttons) !== JSON.stringify(dev.buttons)) throw 'Tombol disimpan di memori mouse: pakai tombol "Simpan permanen di mouse". Tidak ada yang ditulis.';
    return (dev = { ...dev, buttons, unsaved: !!dev.caps?.screen }), dev;
  },
  save_to_mouse: async ({ settings, base, draft }) => {
    await wait(400);
    if (reject && !draft) throw "Hubungkan mouse dengan kabel untuk menyimpan permanen.";
    if (dev.caps?.screen) return (dev = { ...dev, unsaved: false, profile: dev.profile ?? 1 }), dev;
    if (dev.caps?.buttons_on_save && draft) {
      (window as unknown as { mockSaved: unknown }).mockSaved = { settings, base, draft };
      const d = draft as { rev?: number; buttons?: Button[]; gshift?: Button[]; name?: string; enabled?: boolean[]; light?: Light };
      onbRev();
      if (d.rev !== dev.stored!.rev) throw "Profil di mouse sudah berubah sejak dibaca. Periksa lagi nilainya, lalu simpan. Tidak ada yang ditulis.";
      if (d.buttons && !d.buttons.some((b) => b.join() === "32,1,0,0")) throw "Minimal satu tombol harus tetap Klik kiri. Tidak ada yang ditulis.";
      if (d.enabled) throw "Mengaktifkan atau menonaktifkan profil belum bisa dari aplikasi ini. Tidak ada yang ditulis.";
      if (reject) throw "Gagal menyimpan (tes ?reject=1). Isi lama sudah dipulihkan dan dicek ulang. Cadangan: C:/Users/contoh/AppData/Roaming/Wispmouse/cadangan/logitech-profil-1-20261222.bin";
      const lost = [...(d.buttons ?? []), ...(d.gshift ?? [])].find((b) => b[0] === 0x70 && !prefs.macros?.[b[1]]);
      if (lost) throw `Macro slot ${lost[1] + 1} belum disimpan di aplikasi. Tidak ada yang ditulis.`;
      const st = dev.stored!;
      const store = () => ((dev = { ...dev, buttons: d.buttons ?? dev.buttons, light: d.light ?? dev.light, stored: { rev: 0, name: d.name?.trim() ?? st.name, enabled: d.enabled ?? st.enabled, gshift: d.gshift ?? st.gshift } }), proProfiles.forEach((p) => (p.stored!.enabled = dev.stored!.enabled)), onbRev());
      if (!settings) return store(), emit("state", dev), dev;
      store();
    }
    if (!dev.caps?.stages_on_save || !settings) return dev;
    (window as unknown as { mockSaved: unknown }).mockSaved = { settings, base, draft };
    const [s, b, now] = [settings as Settings, base as Settings | undefined, dev.settings!];
    if (!b) throw "Stage DPI tidak bisa disimpan tanpa setting awalnya. Tidak ada yang ditulis.";
    if (stagePart(b) !== stagePart(now)) throw "Profil di mouse sudah berubah sejak dibaca. Periksa lagi nilainya, lalu simpan. Tidak ada yang ditulis.";
    const rest = (x: Settings) => JSON.stringify([!dev.caps?.rate_on_save && x.rate_idx, x.scroll_reversed, x.extras?.profile_mode]);
    if (rest(s) !== rest(b)) throw "Terapkan dulu perubahan selain stage DPI, lalu Simpan permanen. Tidak ada yang ditulis.";
    onbDpi = { dpi: s.dpi.map((d, i) => (i < s.dpi_count ? d : 0)), dpi_count: s.dpi_count };
    Object.assign(onbMarks, { default_stage: s.extras!.default_stage, shift_stage: s.extras!.shift_stage });
    return (dev = { ...dev, settings: { ...now, ...(dev.caps.rate_on_save ? { rate_idx: s.rate_idx } : {}), ...structuredClone(onbDpi), active_stage: s.active_stage, extras: { ...now.extras, ...onbMarks } } }), onbRev(), emit("state", dev), dev;
  },
  apply_light: async ({ light, base, profile }) => {
    (window as unknown as { mockSentL: unknown }).mockSentL = { light, base };
    onProfile(profile);
    await wait(400);
    if (dev.caps?.light_on_save) throw "Lampu mouse ini hanya bisa diubah lewat tombol simpan di tab Lampu. Tidak ada yang ditulis.";
    if (reject) throw "Mouse menolak lampu (tes ?reject=1).";
    return (dev = { ...dev, light, unsaved: !!dev.caps?.screen }), dev;
  },
  // the picture on the mouse's screen, one per profile
  mouse_screen: async () => {
    await wait(150);
    if (reject) throw "baca gambar layar gagal: mouse tidak menjawab (tes ?reject=1).";
    return screens[dev.profile ?? 0] ?? testPicture(dev.profile ?? 0);
  },
  set_mouse_screen: async ({ picture, profile }) => {
    onProfile(profile);
    await wait(300);
    if (reject) throw "Mouse menolak gambar (tes ?reject=1).";
    screens[dev.profile ?? 0] = picture as number[];
    return (dev = { ...dev, unsaved: true }), dev;
  },
  set_profile: async ({ profile: n, confirmed }) => {
    if (dev.unsaved && !confirmed) throw "Ada perubahan yang belum disimpan permanen di mouse. Kalau pindah profil sekarang, perubahannya hilang. Setujui dulu.";
    if (dev.caps?.profile_may_overwrite && !confirmed) throw "Pindah profil di mouse ini mungkin menimpa setting profil tujuan. Setujui dulu.";
    await wait(400);
    if (reject) throw "Mouse menolak pindah profil (tes ?reject=1).";
    if (dev.stored && !dev.stored.enabled[(n as number) - 1]) throw `Profil ${n} nonaktif di mouse, jadi tidak bisa dipilih.`;
    if (dev.profile) proProfiles[dev.profile - 1] = { settings: dev.settings, buttons: dev.buttons, light: dev.light, stored: dev.stored };
    const p = structuredClone(proProfiles[(n as number) - 1]);
    return (dev = { ...dev, ...(dev.caps?.profiles_buttons_only ? { buttons: p.buttons } : p), profile: n as number, unsaved: false }), onbRev(), dev;
  },
  export_profile: () => "C:\\Users\\you\\Downloads\\wispmouse-profile-1765700000.json",
  get_prefs: () => prefs,
  set_autostart: ({ enabled }) => (prefs = { ...prefs, autostart: enabled }),
  set_tray_shows: ({ value }) => (prefs = { ...prefs, tray_shows: value }),
  set_osd: ({ enabled }) => (prefs = { ...prefs, osd: enabled }),
  set_osd_sound: ({ enabled }) => (prefs = { ...prefs, osd_sound: enabled }),
  set_osd_volume: ({ volume }) => (prefs = { ...prefs, osd_volume: volume }),
  test_osd_sound: () => null,
  record_state: () => recNow(),
  record_start: async () => {
    await wait(400);
    recFrom = Date.now();
    recT = window.setTimeout(() => recSet("done", "time"), REC_MAX * 1000);
    return recSet("recording");
  },
  record_stop: async () => (recState === "recording" && recSet("done", "user"), await wait(1500), "Rekaman Wispmouse (mock)\n+0.012  >> 08 10 00 00 01\n+0.019  << 08 10 00 00 01 5A\n".repeat(20)),
  record_cancel: () => recSet("idle"),
  record_save: () => "C:\\Users\\you\\Downloads\\wispmouse-laporan-1765700000.txt",
  // the mouse tests: ten times a second, as if the mouse was moved and its wheel turned; a click ends it, like in the app.
  // ?poll=low / high: another rate than set, still: nobody moves it, away: another window comes in front, other: a mouse
  // Wispmouse does not know. ?wheel=bad: it jumps back, ?dpi=0.9: the real DPI is 90% of what is set (for 10 cm)
  mouse_test_start: ({ secs }) => {
    const q = new URLSearchParams(location.search);
    const how = q.get("poll");
    const set = dev.caps?.rates_hz[(dev.settings?.rate_idx ?? 1) - 1] ?? 1000;
    const hz = how === "low" ? set / 2 : how === "high" ? set * 2 : set;
    const far = ((dev.settings?.dpi[dev.settings.active_stage - 1] || 1600) / 2.54) * 10 * Number(q.get("dpi") ?? 0.985);
    let k = 0;
    let clicked = false;
    const click = (e: Event) => ((clicked = true), e.preventDefault(), e.stopPropagation());
    testEnd();
    window.addEventListener("click", click, true);
    testEnd = () => (clearInterval(testT), window.removeEventListener("click", click, true));
    testT = window.setInterval(() => {
      k++;
      const ms = how === "still" || k < 4 || k % 9 === 0 ? 0 : 70 + Math.random() * 30;
      const real = hz * (Math.random() < 0.25 ? 0.6 + Math.random() * 0.35 : 0.97 + Math.random() * 0.04);
      const wheel = how === "still" || k < 4 || (k > 20 && k < 26) || k > 44 ? [] : k < 26 ? [-120, -120] : [120, 120];
      if (q.get("wheel") === "bad" && k % 7 === 0 && wheel.length) wheel.push(-wheel[0]);
      const done = clicked ? "click" : how === "away" && k > 9 ? "away" : k > secs * 10 ? "time" : null;
      if (done) testEnd();
      const x = how === "still" ? 0 : Math.round(far * Math.min(1, k / 25));
      subs["mouse-test"]?.forEach((cb) => cb({ payload: { id: ms ? "373B:10C9" : "", supported: how !== "other", n: Math.round((ms * real) / 1000), ms, wheel, x, y: Math.round(x / 40), done } }));
    }, 100);
  },
  mouse_test_stop: () => testEnd(),
  // ?copy=0: Windows refuses the file, ?copy=00: the plain text too
  report_copy: async ({ text }) => {
    await wait(150);
    const q = new URLSearchParams(location.search).get("copy");
    if (q === "00") navigator.clipboard.writeText = () => Promise.reject(new Error("no"));
    if (q) throw "Laporan tidak bisa disalin.";
    (window as unknown as { reportFile: unknown }).reportFile = text;
  },
  mouse_report: async () => (await wait(1500), "Wispmouse mouse report (read-only, mock)\n373B:1293  \"Wireless Mouse\"\n  if 1  page 0x0001 usage 0x02  in 8 out 0 feat 0\n  if 2  page 0xFF02 usage 0x02  in 32 out 32 feat 0\n"),
  set_osd_look: ({ look }) => ((window as unknown as { osdLook: unknown }).osdLook = look, null),
  set_sound_master: ({ enabled }) => (prefs = { ...prefs, sound_master: enabled }),
  set_lang: () => null,
  set_notify_cfg: ({ cfg }) => {
    const old = prefs;
    prefs = { ...prefs, ...(cfg as object) };
    prefs.ac_badge_at = badgeSpot(prefs);
    if ((["osd_pos", "osd_time", "osd_style", "osd_opacity"] as const).some((k) => old[k] !== prefs[k])) devMode.sample("dpi");
    return prefs;
  },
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
  open_donate: () => void window.open("https://wispmouse.rafliras.site/donate/", "_blank", "noreferrer"),
  export_app_settings: () => "C:\\Users\\you\\Downloads\\wispmouse-app-settings-1.json",
  import_app_settings: ({ json }) => JSON.parse(json as string).window ?? null,
  delete_presets: () => (prefs = { ...prefs, presets: [], rules: [] }),
  preview_popup: ({ kind }) => (devMode.sample(kind as string), null), // the real one shows a popup on the desktop
  set_notify: ({ which, enabled }) => (prefs = { ...prefs, [which === "full" ? "notify_full" : "notify_low"]: enabled }),
  save_preset: ({ name }) => (prefs = { ...prefs, presets: [...prefs.presets.filter((p) => p.name !== name), { name, driver: dev.caps?.id, rate_hz: dev.caps?.rates_hz[dev.settings!.rate_idx - 1], own_rate: true, settings: dev.settings!, buttons: dev.buttons! }] }),
  add_preset: ({ preset }) => {
    const p = preset as Prefs["presets"][number];
    if (prefs.presets.some((x) => x.name === p.name)) throw "Sudah ada preset dengan nama itu.";
    return (prefs = { ...prefs, presets: [...prefs.presets, p] });
  },
  open_old_version: ({ version }) => (window.open(`https://github.com/raflirasss/WispMouse/releases/tag/v${version}`, "_blank", "noreferrer"), (prefs = { ...prefs, auto_update: false })),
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
  set_autoclick: ({ cfg }) => {
    const c = cfg as Prefs["autoclick"];
    if (c.key && c.key === c.hotkey) throw "tombol yang ditekan tidak boleh sama dengan hotkey";
    return (prefs = { ...prefs, autoclick: c });
  },
  set_ac_badge: ({ enabled, pos }) => {
    prefs = { ...prefs, ac_indicator: enabled as boolean, ac_badge_pos: pos as string };
    prefs.ac_badge_at = badgeSpot(prefs);
    devMode.badge(true);
    return prefs;
  },
  pick_position: async () => (await wait(3000), [Math.round(200 + Math.random() * 1500), Math.round(150 + Math.random() * 800)]),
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
    if (reject) throw "Mouse menolak macro (tes ?reject=1).";
    prefs = { ...prefs, macros };
    const defaults: Button[] = [[0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0]];
    const filled = (s: number) => (s === 9 ? !!prefs.onboard : !!macros[s]);
    dev = { ...dev, buttons: dev.buttons!.map((b, i) => (!dev.caps?.buttons_on_save && b[0] === 0x70 && !filled(b[1]) ? defaults[i] : b)) };
    return dev;
  },
  set_pc_macros: ({ cfg }) => {
    const c = structuredClone(cfg) as NonNullable<Prefs["pc_macros"]>;
    const hot = c.list.flatMap((m) => (m?.hotkey ? [m] : []));
    const twin = hot.find((m, i) => hot.findIndex((o) => o.hotkey === m.hotkey) < i);
    if (twin) throw `pemicu macro "${twin.name}" sudah dipakai macro "${hot.find((o) => o.hotkey === twin.hotkey)!.name}"`;
    return (prefs = { ...prefs, pc_macros: c });
  },
  bind_macro: async ({ button, slot, mode, count, confirmed }) => {
    needsYes("bind_macro", confirmed);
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

/** Like Rust: an edit made on another onboard profile is refused (null = not checked). */
function onProfile(p: unknown) {
  if (p != null && p !== dev.profile) throw "Profil di mouse baru berganti; cek lagi lalu terapkan.";
}

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const h = handlers[cmd];
  if (!h) throw new Error(`mock: no handler for ${cmd}`);
  return structuredClone(await h(args)) as T;
}

// the problem recorder; ?rec=5 = it stops by itself after 5 s
const REC_MAX = Number(new URLSearchParams(location.search).get("rec")) || 180;
let recState = "idle";
let recFrom = 0;
let recT = 0;
let testT = 0;
let testEnd = () => {};
let recEnded: string | null = null;
const recNow = () => ({ state: recState, secs: recState === "recording" ? Math.floor((Date.now() - recFrom) / 1000) : 0, max_secs: REC_MAX, ended: recEnded });
function recSet(s: string, ended: string | null = null) {
  recState = s;
  recEnded = ended;
  if (s !== "recording") clearTimeout(recT);
  subs.recording?.forEach((cb) => cb({ payload: recNow() }));
  return recNow();
}

const subs: Record<string, ((e: { payload: unknown }) => void)[]> = {};
// "mouse-press" while recording, from this page's own events: Rust hears every mouse, also outside the window
{
  const names = ["left", "middle", "right", "back", "forward"];
  let moved = 0, turned = "", at = 0;
  const press = (what: string) => {
    if (recState !== "recording") return void (moved = 0);
    subs["mouse-press"]?.forEach((cb) => cb({ payload: { id: dev.connected ? "373B:10C9" : "1234:5678", what } }));
  };
  window.addEventListener("mousedown", (e) => press(names[e.button]), true);
  window.addEventListener("mousemove", (e) => {
    const was = moved;
    moved += Math.abs(e.movementX) + Math.abs(e.movementY);
    if (was < 300 && moved >= 300) press("move");
  }, true);
  window.addEventListener("wheel", (e) => {
    const what = e.deltaY < 0 ? "up" : "down";
    if (what !== turned || e.timeStamp - at > 300) press(what);
    (turned = what), (at = e.timeStamp);
  }, { capture: true, passive: true });
}
export async function listen<T>(event: string, cb: (e: { payload: T }) => void) {
  (subs[event] ??= []).push(cb as (e: { payload: unknown }) => void);
  return () => {};
}
// preview only: mockPlug(false) / mockPlug(true) in the console simulates pulling out / plugging in the dongle
(window as unknown as { mockPlug: (on: boolean) => void }).mockPlug = (on: boolean) => {
  dev = { ...dev, connected: on };
  subs.state?.forEach((cb) => cb({ payload: structuredClone(dev) }));
};
// preview only: mockState((d) => (d.settings.rate_idx = 2)) = the mouse changed by itself
(window as unknown as { mockState: (fn: (d: DevState) => void) => void }).mockState = (fn) => {
  dev = structuredClone(dev);
  fn(dev);
  onbRev();
  subs.state?.forEach((cb) => cb({ payload: structuredClone(dev) }));
};
// preview only: mockProfile(2) simulates the profile button on the mouse; mockProfile(2, true) = before the app noticed
(window as unknown as { mockProfile: (n: number, quiet?: boolean) => void }).mockProfile = (n, quiet) => {
  const p = structuredClone(proProfiles[n - 1]);
  dev = { ...dev, ...(dev.caps?.profiles_buttons_only ? { buttons: p.buttons } : p), profile: n };
  onbRev();
  if (!quiet) subs.state?.forEach((cb) => cb({ payload: structuredClone(dev) }));
};

// the dev panel (devmode/): picks a mouse and plays what happens to it. Only reached from here, so never in a build.
const emit = (event: string, payload: unknown) => subs[event]?.forEach((cb) => cb({ payload: structuredClone(payload) }));
/** The software autoclicker started / stopped, as Rust tells it. */
const setClicker = (on: boolean) => ((prefs = { ...prefs, autoclick_running: on }), emit("autoclick", on), devMode.badge(), devMode.draw());
for (const type of ["keydown", "keyup"] as const)
  window.addEventListener(type, (e) => {
    const c = prefs.autoclick;
    if (!c.enabled || e.repeat || e.keyCode !== c.hotkey) return;
    if (c.hold) setClicker(type === "keydown");
    else if (type === "keydown") setClicker(!prefs.autoclick_running);
  }, true);
const devMode = initDev({
  rows: [devRow, ...(allCaps as unknown as CapsRow[])],
  current: { id: rowOf(wantId, modelQ)?.caps.id ?? "spirit", model: modelQ },
  get: () => dev,
  set: (d) => ((dev = d), onbRev(), emit("state", dev)),
  bag,
  unbag,
  open: (id, model) => (openMouse(id, model, new URLSearchParams()), (prefs = { ...prefs, macros: [] })),
  emit,
  prefs: () => prefs,
  profiles: () => proProfiles.length,
  setProfile: (n) => (window as unknown as { mockProfile: (n: number) => void }).mockProfile(n),
  setReject: (on) => (reject = on),
  setClicker,
  setUpdate: (kind) => {
    offline = kind === "offline";
    const t = Date.now();
    upd =
      kind === "ready" ? { ...upd, latest: NEXT_V, ready: true, progress: null, notes: UPD_NOTES, date: "2026-12-27T10:00:00Z", last_check: t, error: null }
      : kind === "download" ? { ...upd, latest: NEXT_V, ready: false, progress: 0, notes: UPD_NOTES, date: "2026-12-27T10:00:00Z", last_check: t, error: null }
      : { ...upd, latest: offline ? null : upd.current, ready: false, progress: null, notes: null, date: null, last_check: t, error: offline ? "offline" : null };
    emit("update-status", upd);
    if (kind === "download") mockDownload();
  },
});
