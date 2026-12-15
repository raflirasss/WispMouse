// Mirrors the Rust structs in src-tauri/src/{device,protocol}.rs.

export type Button = [number, number, number, number];

export interface Settings {
  rate_idx: number;
  dpi_count: number;
  active_stage: number;
  dpi: number[];
  scroll_reversed: boolean;
  debounce_ms: number;
  /** mouse-specific settings by key (Caps.extras); empty for the Spirit */
  extras?: Record<string, number>;
}

export interface DevState {
  connected: boolean;
  responding: boolean;
  mode: string | null;
  cable: boolean;
  firmware: { name: string; receiver: string; mouse: string; model: string; max_dpi: number } | null;
  battery: { percent: number | null; charging: boolean } | null;
  settings: Settings | null;
  buttons: Button[] | null;
  official_app: boolean;
  error: string | null;
  /** What the connected (or last connected) mouse supports; null before any mouse was seen. */
  caps: Caps | null;
  /** Per-connection limits read by the driver (cable polling, Logitech's own ranges, ...); null / a null field = use caps. */
  limits?: { rates_hz: number[] | null; dpi_ranges: DpiRange[] | null; debounce_opts: number[] | null } | null;
  /** This mouse has no battery at all (wired Logitech, Razer status 5, SteelSeries Prime). */
  battery_none?: boolean;
}

export interface DpiRange {
  min: number;
  max: number;
  step: number;
}

/** Mirrors driver::Caps (src-tauri/src/driver/mod.rs). rate_idx is a 1-based index into rates_hz. */
export interface Caps {
  id: string;
  name: string;
  models: string[];
  verified: boolean;
  /** settings can be read/written; false = detected only so far */
  settings: boolean;
  dpi_min: number;
  dpi_max: number;
  dpi_step: number;
  rates_hz: number[];
  /** DPI steps that differ per range (sorted, no overlap); empty/missing = dpi_min..dpi_max in dpi_step */
  dpi_ranges?: DpiRange[];
  /** stages the mouse can have (settings.dpi stays 6 long for now) */
  max_stages?: number;
  debounce_max: number;
  /** fixed debounce values (ascending); empty/missing = free slider 0..debounce_max */
  debounce_opts?: number[];
  scroll_reverse: boolean;
  buttons: boolean;
  macros: boolean;
  onboard_autoclick: boolean;
  battery: boolean;
  /** mouse-specific settings: [wire value, label] choices each */
  extras: Extra[];
  /** label per button slot (index = Button slot, 8 long, "" = no such button); empty/missing = Spirit's labels */
  button_labels?: string[];
  reset: boolean;
  official_app: string | null;
}

/** A mouse-specific setting: choices from options, or a slider (options empty, value in settings.extras[key]). */
export interface Extra {
  key: string;
  label: string;
  options: [number, string][];
  kind?: { type: "choice" } | { type: "slider"; min: number; max: number; step: number; unit: string };
}

/** One row of the supported-mice list (driver::Supported). */
export interface Supported {
  name: string;
  driver: string;
  verified: boolean;
  /** false = detected only, settings cannot be changed yet */
  settings?: boolean;
}

export interface Preset {
  name: string;
  settings: Settings;
  buttons: Button[];
  /** caps id of the mouse it was saved on ("" = the old Spirit-only app) */
  driver?: string;
}

export interface AppRule {
  exe: string;
  preset: string;
}

export interface Prefs {
  tray_shows: "battery" | "stage";
  autostart: boolean;
  osd: boolean;
  osd_sound: boolean;
  notify_full: boolean;
  notify_low: boolean;
  low_at: [number, number];
  full_at: number;
  crit_repeat: number;
  osd_charge: boolean;
  osd_link: boolean;
  osd_pos: string;
  osd_time: string;
  osd_style: string;
  osd_opacity: number;
  ac_indicator: boolean;
  unplug_remind: boolean;
  unplug_after_h: number;
  weekly: boolean;
  undo_keep: number;
  presets: Preset[];
  rules: AppRule[];
  saver: boolean;
  remind: boolean;
  remind_at: number;
  stats: boolean;
  autoclick: AutoClick;
  autoclick_running: boolean;
  onboard: Onboard | null;
  macros: (Macro | null)[];
}

export interface MacroEvent {
  kind: "key" | "mouse";
  code: number;
  down: boolean;
  /** ms to wait after this event, 0..255 */
  delay: number;
}

export interface Macro {
  name: string;
  events: MacroEvent[];
}

export interface AutoClick {
  enabled: boolean;
  hotkey: number;
  hold: boolean;
  interval_ms: number;
  jitter_ms: number;
  button: number;
  double: boolean;
  repeat: number;
  fixed: [number, number] | null;
}

export interface Onboard {
  button: number;
  click: number;
  period_ms: number;
  hold: boolean;
}

export interface Snap {
  t: number;
  settings: Settings;
  buttons: Button[];
  /** caps id of the mouse it was read from ("" = the old Spirit-only app) */
  driver?: string;
}

export interface UsageDay {
  date: string;
  left: number;
  right: number;
  middle: number;
  side: number;
  meters: number;
}

export interface UsageHour {
  h: number; // Unix time / 3600
  left: number;
  right: number;
  middle: number;
  side: number;
  meters: number;
}

export interface Usage {
  days: UsageDay[];
  hours: UsageHour[];
}

export interface BatteryInfo {
  samples: { t: number; p: number | null; c: boolean }[];
  estimate_hours: number | null;
  /** progress of the estimate while it is not ready (null while charging) */
  calib: { used_min: number; drop: number } | null;
}

/** Spirit values, used only before a mouse (and its caps) was seen. */
export const RATES_HZ = [125, 250, 500, 1000];
export const DPI_MIN = 100;
export const DPI_STEP = 100;

/** Windows cursor roles (names of the values under HKCU\Control Panel\Cursors). */
export type CursorRole =
  | "Arrow" | "Hand" | "IBeam" | "Wait" | "AppStarting" | "Crosshair"
  | "SizeAll" | "No" | "SizeWE" | "SizeNS" | "SizeNWSE" | "SizeNESW";

/** One cursor image stored by Wispmouse (Rust converts PNG to .cur; .ani stays animated). */
export interface CursorImg {
  /** stored file name in the app's cursor folder */
  file: string;
  kind: "cur" | "ani" | "png";
  /** click point in image pixels */
  hotspot: [number, number];
  w: number;
  h: number;
  /** data URL for the window (PNG or the .cur itself); null = no picture yet (.ani) */
  preview: string | null;
}

/** A cursor set: images per role (a missing role keeps the Windows cursor). Built-in sets ship with the app and are read-only. */
export interface CursorSet {
  id: string;
  name: string;
  builtin?: boolean;
  roles: Partial<Record<CursorRole, CursorImg>>;
}

export interface CursorState {
  /** built-in sets first, then the user's own */
  sets: CursorSet[];
  /** set now on Windows; null = the Windows default (Aero) cursors */
  active: string | null;
  /** cursor size in px for every cursor (Windows CursorBaseSize: 32..256) */
  size: number;
}
