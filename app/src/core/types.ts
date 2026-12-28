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

export interface StoredProfile {
  /** what an edit started from: Rust refuses a save when the mouse has another content by then */
  rev: number;
  name: string;
  /** which profiles are enabled, index 0 = profile 1 */
  enabled: boolean[];
  /** the second layer; DevState.buttons is the main one */
  gshift: Button[];
}

export interface DevState {
  connected: boolean;
  responding: boolean;
  mode: string | null;
  cable: boolean;
  firmware: { name: string; receiver: string; mouse: string; model: string; max_dpi: number } | null;
  /** stale: the mouse sent no new level, so percent is the last known one. */
  battery: { percent: number | null; charging: boolean; stale?: boolean } | null;
  settings: Settings | null;
  buttons: Button[] | null;
  official_app: boolean;
  error: string | null;
  /** What the connected (or last connected) mouse supports; null before any mouse was seen. */
  caps: Caps | null;
  /** Per-connection limits read by the driver (cable polling, Logitech's own ranges, ...); null / a null field = use caps. */
  limits?: { rates_hz: number[] | null; dpi_ranges: DpiRange[] | null; debounce_opts: number[] | null; remappable?: number[] | null; /** Rates it has with its 4K/8K receiver, not with the one plugged in. */ rates_need_dongle?: number[] | null } | null;
  /** This mouse has no battery at all (wired Logitech, Razer status 5, SteelSeries Prime). */
  battery_none?: boolean;
  /** Lighting as the mouse has it; null = not read (or the mouse has none, see caps.lighting). */
  light?: Light | null;
  /** Onboard profile in use, from 1; null / 0 = unknown. */
  profile?: number | null;
  /** The mouse runs something that is not saved in that profile: another profile, or switching it off, loses it. */
  unsaved?: boolean;
  /** The running profile of a mouse with caps.buttons_on_save. */
  stored?: StoredProfile | null;
  /** Came in through its protocol family but the exact model is unknown: caps offer only the basic settings. */
  unknown_model?: boolean;
  /** Windows does not run the mouse's own keyboard: keys in macros and on buttons type nothing */
  keys_blocked?: boolean;
  /** The mice to choose from; empty while only one is connected. */
  mice?: ConnectedMouse[];
  /** Counts up when another of them is taken into use. */
  switches?: number;
}

export interface ConnectedMouse {
  id: string;
  /** caps id */
  driver: string;
  name: string;
  mode: string | null;
  battery: number | null;
  /** it answered when it was looked at last */
  answers: boolean;
  active: boolean;
}

/** A null value = the driver could not read it: shown as "?" and sent back as it is. */
export interface Light {
  /** "#rrggbb" per DPI stage */
  colors: (string | null)[];
  /** wire value from caps.lighting.effects */
  effect: number | null;
  brightness: number | null;
  speed: number | null;
}

export interface LightCaps {
  /** one colour per DPI stage; false = light.colors holds the colours of the light itself (none = no colour to set) */
  stage_colors: boolean;
  /** [wire value, label]; "light off" is one of them when the mouse has it */
  effects: [number, string][];
  /** [min, max]; null = the mouse has no such setting. Whether a higher speed is faster is not proven yet. */
  brightness: [number, number] | null;
  speed: [number, number] | null;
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
  /** stages the mouse can have (settings.dpi is 8 long, only the first dpi_count are used; older saved data has 6) */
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
  /** lighting the mouse lets us set; null/missing = none */
  lighting?: LightCaps | null;
  /** button slots the user can change; empty/missing = Spirit's 1..4 */
  remappable?: number[];
  /** macro slots for the user (without the autoclicker's) and events per macro; missing = Spirit's 9 and 200 */
  macro_slots?: number;
  macro_min_events?: number;
  macro_max_events?: number;
  /** ms per event */
  macro_max_delay?: number;
  /** play modes: 0 count, 2 while held, 3 toggle, 4 until any button */
  macro_modes?: number[];
  macro_max_count?: number;
  /** the wheel (slots 6 and 7) takes no DPI action and can't be switched off; true on the Spirit */
  wheel_limited?: boolean;
  /** a macro that plays while held can't go on the wheel */
  wheel_no_hold?: boolean;
  /** the user can change the number of DPI stages, 1..max_stages */
  stages_editable?: boolean;
  /** DPI is shown but never written (unknown ATK Compx model: the sensor, so the DPI code, is unknown) */
  dpi_readonly?: boolean;
  /** the driver only reads this mouse: every setting is shown locked */
  read_only?: boolean;
  /** a button only plays the macro in the slot with its own number */
  macro_slot_is_button?: boolean;
  /** the play mode is kept with the macro: every button on that slot plays it the same way */
  macro_one_mode?: boolean;
  /** a macro goes into the mouse only once it is on a button; at most macro_max_buttons of them (0 = no limit) */
  macro_needs_button?: boolean;
  macro_max_buttons?: number;
  /** the user can make what the mouse has now permanent (save_to_mouse), beta */
  save_permanent?: boolean;
  /** with dpi_readonly: the stage values, their number and the default / shift stage can be edited, but only
   * save_to_mouse writes them (apply_settings refuses them) */
  stages_on_save?: boolean;
  /** buttons, their G-Shift layer, macros and the profile name live in the mouse's profile (DevState.stored); only
   * save_to_mouse writes them (apply_buttons refuses them) */
  buttons_on_save?: boolean;
  /** the polling rate too: written with the stages by save_to_mouse, refused by apply_settings */
  rate_on_save?: boolean;
  /** the lights too: only the light tab's button writes them, with save_to_mouse (apply_light refuses them) */
  light_on_save?: boolean;
  /** what each colour of a light without stage_colors is for; empty/missing = "Warna 1", "Warna 2" */
  light_names?: string[];
  /** [width, height] of the black and white screen on the mouse; null = it has none */
  screen?: [number, number] | null;
  /** when the profile in use is not known, save_to_mouse writes profile 1 */
  save_unknown_to_first?: boolean;
  /** button choices are kept on the PC and only work while Wispmouse runs */
  buttons_on_pc?: boolean;
  /** settings and buttons are, or may be, gone once the mouse is switched off or unplugged */
  settings_volatile?: boolean;
  /** a profile holds only the buttons; DPI and the other settings are the same in every profile */
  profiles_buttons_only?: boolean;
  /** switching may write over the settings of the other profile: only with the user's yes */
  profile_may_overwrite?: boolean;
  /** the macros in the mouse can be read; false = saving over them can't be undone */
  macro_readable?: boolean;
  /** keys held at the same time inside a macro; 0 = no limit */
  macro_max_held?: number;
  /** macros take keyboard keys only */
  macro_keys_only?: boolean;
  /** [total, per macro, per event]: the macros on buttons share this memory, and go into the mouse when bound */
  macro_budget?: [number, number, number] | null;
  /** buttons take no keyboard key directly (only through a macro) */
  no_key_combos?: boolean;
  /** saving replaces the whole macro memory of the mouse; missing = same as onboard_autoclick (Spirit) */
  macro_whole_pool?: boolean;
  /** keys in one keyboard shortcut, modifiers included; 0 or missing = the driver refuses what it can't take */
  combo_max_keys?: number;
  /** every action this mouse takes; empty/missing = the app's own list (ACTIONS) */
  button_actions?: { group: string; label: string; code: Button }[];
  /** onboard profiles; 0/missing = none */
  profiles?: number;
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
  /** a driver exists but never opens the mouse yet: not offered as supported (asked of Rust) */
  hidden?: boolean;
  /** the model has a debounce setting (debounce_max > 0) */
  debounce?: boolean;
  /** the model has a scroll direction setting */
  scroll_reverse?: boolean;
}

export interface Preset {
  name: string;
  settings: Settings;
  buttons: Button[];
  /** caps id of the mouse it was saved on ("" = the old Spirit-only app) */
  driver?: string;
  /** DPI light, only put back on the same model */
  light?: Light | null;
  /** settings.rate_idx in Hz: the index alone means another rate on another mouse. With rate_idx 0: this mouse no longer offers it */
  rate_hz?: number | null;
  /** rate_hz is from the model's own list (saved by 1.0.8 or newer). Before, some models got the Hz of another list; their rate_idx is right */
  own_rate?: boolean;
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
  /** 0..100; missing on builds whose Rust has no popup volume yet (then the slider stays hidden) */
  osd_volume?: number;
  /** Settings > Suara > Suara aplikasi: off = popup sounds and their keep-awake tone off too (osd_sound kept). Missing on older Rust. */
  sound_master?: boolean;
  /** Settings > Update; missing on builds whose Rust has no update settings yet (then those rows stay hidden) */
  auto_update?: boolean;
  update_popup?: boolean;
  /** 0 = never, 1, 6, 24 */
  update_every_h?: number;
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
  /** the AUTO badge, the spot chosen for it, and where it goes now (the popup has priority) */
  ac_indicator: boolean;
  ac_badge_pos: string;
  ac_badge_at: string;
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
  /** played by this PC itself (Rust pcmacro.rs) */
  pc_macros?: { enabled: boolean; list: (PcMacro | null)[] };
}

export interface MacroEvent {
  kind: "key" | "mouse";
  code: number;
  down: boolean;
  /** ms to wait after this event */
  delay: number;
}

export interface Macro {
  name: string;
  events: MacroEvent[];
}

export interface PcMacro extends Macro {
  /** virtual-key code that starts it: a key, or 4 middle / 5 back / 6 forward button; 0 = none yet */
  hotkey: number;
  /** 0 = `count` times, 2 = while held, 3 = until pressed again */
  mode: number;
  count: number;
}

export interface AutoClick {
  enabled: boolean;
  hotkey: number;
  hold: boolean;
  /** counts while cps is 0 */
  interval_ms: number;
  /** clicks per second, 0 = interval_ms */
  cps: number;
  /** how long each click stays down */
  press_ms: number;
  button: number;
  /** "Advance mode"; null in settings from before 1.0.13. Off = everything below is kept but not used */
  advanced: boolean | null;
  jitter_ms: number;
  double: boolean;
  repeat: number;
  /** until 1.0.12: the one point to click at. Now in points */
  fixed: [number, number] | null;
  points: ClickPoint[];
  /** press this key (virtual-key code) instead of a mouse button, 0 = mouse */
  key: number;
  /** press once and keep it down */
  keep: boolean;
  delay_s: number;
  /** 0 = no limit */
  limit_s: number;
}

export interface ClickPoint {
  x: number;
  y: number;
  /** pause after the click here, 0 = the set speed */
  wait_ms: number;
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
  light?: Light | null;
  /** as Preset.rate_hz and own_rate */
  rate_hz?: number | null;
  own_rate?: boolean;
  /** onboard profile it was read from; only goes back into that one */
  profile?: number | null;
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

/** update.rs: where the update stands (update_info, check_update, event "update-status"). */
export interface UpdateInfo {
  current: string;
  /** newest version found on GitHub (may equal current) */
  latest: string | null;
  /** latest is downloaded and its signature checked */
  ready: boolean;
  /** 0..1 while downloading */
  progress: number | null;
  /** latest.json notes: the changelog entry as JSON, or plain text */
  notes: string | null;
  date: string | null;
  /** unix ms */
  last_check: number | null;
  checking: boolean;
  error: string | null;
}
