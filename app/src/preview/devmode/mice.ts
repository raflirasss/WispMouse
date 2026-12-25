// The mice connected in the preview, as in Rust's device/mice.rs: plugging, picking and what each one tells the app.
import type { ConnectedMouse, DevState } from "../../core/types";
import { DEV_MOUSE } from "../devmouse";
import { drawPanel, focusUnit, stopRun } from "./panel";
import { batteryKnown, observe, popup } from "./popup";
import { type Ctl, FRESH, isUnknown, KEY, MORE, type Saved, type Sim, type Unit, UNKNOWN } from "./types";

export const plugged = (x: { sim: Sim }) => x.sim.conn !== "off" && x.sim.conn !== "new";
export const awake = (x: { sim: Sim }) => plugged(x) && x.sim.conn !== "sleep";
export const modeOf = (m: Sim) => (m.plug === "cable" ? "Kabel USB" : m.conn === "bt" ? "Bluetooth" : "2.4 GHz");

// options in the address decide the start themselves (links from the other sessions, the test scripts)
export const URL_OPTS = ["state", "try", "charging", "nobat", "unknown", "keep", "cable", "reject", "slow", "stale"];

export const params = new URLSearchParams(location.search);
const byUrl = URL_OPTS.some((k) => params.has(k) && !params.get(k)!.startsWith("onboard")); // onboard is a button here too
const onboardOf = (d: DevState) => !!d.caps && (d.caps.id.startsWith("logitech") || d.caps.id === DEV_MOUSE); // profiles in the mouse, G-Shift

export let ctl!: Ctl;
/** The first one: the mouse of the address. */
export let main!: Unit;
export let units: Unit[] = [];
/** the one in use; `base`, `sim`, `hasBattery` and `hasOnboard` are its own */
export let u!: Unit;
export let base!: DevState;
export let sim!: Sim;
export let hasBattery = false;
export let hasOnboard = false;

export function initMice(c: Ctl) {
  ctl = c;
  base = structuredClone(ctl.get());
  sim = { ...FRESH };
  if (byUrl) {
    sim.conn = base.official_app ? "official" : !base.caps ? "new" : !base.connected ? "off" : !base.responding ? "sleep" : "24";
    sim.plug = base.cable ? "cable" : base.battery?.charging ? "dock" : "none";
    sim.pct = base.battery_none ? -1 : (base.battery?.percent ?? 62);
    sim.reject = params.get("reject") === "1";
    sim.stale = params.get("stale") === "1";
    sim.readonly = !!base.caps?.read_only;
  }
  hasBattery = !!base.caps?.battery;
  hasOnboard = onboardOf(base);
  main = {
    id: "a", driver: ctl.current.id, model: ctl.current.model, name: base.firmware?.model || base.caps?.name || "", battery: hasBattery,
    sim, base, bag: null, kept: { settings: base.settings, buttons: base.buttons, light: base.light, firmware: base.firmware }, known: null, capsKey: "", read: true,
  };
  units = [main];
  u = main;
}

export function build(): DevState {
  const d = structuredClone(ctl.get());
  if (d.caps && u.read) u.kept = { settings: d.settings, buttons: d.buttons, light: d.light, firmware: u.kept!.firmware };
  const seen = sim.conn !== "new";
  d.connected = !["off", "official", "new"].includes(sim.conn);
  d.responding = sim.conn !== "sleep";
  d.official_app = sim.conn === "official";
  d.cable = sim.plug === "cable";
  d.mode = modeOf(sim);
  d.mice = connected();
  d.battery = seen && hasBattery && sim.pct !== -1 ? { percent: sim.pct, charging: sim.plug !== "none", stale: sim.stale && sim.pct != null } : null;
  d.battery_none = sim.pct === -1 || base.battery_none;
  d.error = sim.error ? "Mouse tidak menjawab (contoh error dari dev mode)." : null;
  d.unknown_model = sim.unknown || base.unknown_model;
  d.limits = sim.slow ? { rates_hz: (base.caps?.rates_hz ?? []).filter((r) => r <= 1000), dpi_ranges: null, debounce_opts: null, rates_need_dongle: d.cable ? null : (base.caps?.rates_hz ?? []).filter((r) => r > 1000) } : base.limits;
  fitCaps(d);
  // a mouse that has been asleep since it was plugged in: only its name is known
  if (!u.read) Object.assign(d, d.responding ? { stored: base.stored, profile: base.profile } : { settings: null, buttons: null, light: null, battery: null, stored: null, profile: null });
  u.read ||= d.responding;
  hideValues(d);
  ctl.setReject(sim.reject);
  return d;
}

/** What the driver knows about the mouse: nothing, the basic settings only, reading only, or all of it. */
function fitCaps(d: DevState) {
  const seen = sim.conn !== "new";
  const key = `${seen}${sim.unknown}${sim.readonly}`;
  if (key !== u.capsKey || (!u.read && d.responding)) {
    u.capsKey = key;
    if (!seen || !base.caps) Object.assign(d, { caps: null, settings: null, buttons: null, light: null, firmware: null });
    else {
      Object.assign(d, u.kept);
      d.caps = { ...base.caps };
      // like Rust: a model the driver does not know gets the basic settings only
      if (sim.unknown) {
        Object.assign(d.caps, { buttons: false, macros: false, onboard_autoclick: false, lighting: null, profiles: 0, extras: [] });
        if (d.firmware) d.firmware = { ...d.firmware, model: UNKNOWN };
      }
      if (sim.readonly) Object.assign(d.caps, { read_only: true, dpi_readonly: true });
    }
  }
}

/** "Nilai ?": the DPI and the polling rate can't be read; off again, they come back. */
function hideValues(d: DevState) {
  if (d.settings && sim.unread !== !!u.known) {
    const s = d.settings;
    if (sim.unread) {
      u.known = { rate_idx: s.rate_idx, dpi: [...s.dpi] };
      s.dpi = s.dpi.map((v, i) => (i === s.active_stage - 1 ? 0 : v));
      s.rate_idx = 0;
    } else {
      s.dpi = s.dpi.map((v, i) => v || (u.known!.dpi[i] ?? v));
      s.rate_idx ||= u.known!.rate_idx;
      u.known = null;
    }
  }
}

/** The panel changed something: tell the app, pop up what the real app would, remember it for the next mouse. */
export function change(patch: Partial<Sim>) {
  const was = plugged(u);
  Object.assign(sim, patch);
  save();
  push(build());
  if (was !== plugged(u)) settle();
}
export function push(next: DevState) {
  const prev = ctl.get();
  ctl.set(next);
  const m = observe(prev, next);
  if (m) popup(m);
  drawPanel();
}

/** What the app gets to choose from: nothing while only one is connected. */
export function connected(): ConnectedMouse[] {
  const here = units.filter(plugged);
  if (here.length < 2 || sim.conn === "new") return [];
  return here.map((x) => ({
    id: x.id, driver: x.driver, name: x.name, mode: awake(x) ? modeOf(x.sim) : null,
    battery: x.battery && x.sim.pct !== -1 ? x.sim.pct : null, answers: awake(x), active: x === u,
  }));
}
export function save() {
  sessionStorage.setItem(KEY, JSON.stringify(main.sim));
  sessionStorage.setItem(MORE, JSON.stringify(units.filter((x) => x !== main).map(({ driver, model, sim }): Saved => ({ driver, model, sim }))));
}
function make(driver: string, model: string | null, set: Partial<Sim> = {}): Unit | null {
  const caps = (ctl.rows.find((r) => r.caps.id === driver && r.model === model) ?? ctl.rows.find((r) => r.caps.id === driver))?.caps;
  if (!caps) return null;
  const id = "abcdefghijklmnopqrstuvwxyz".split("").find((c) => units.every((x) => x.id !== c))!;
  const name = model && isUnknown(model) ? UNKNOWN : (model ?? caps.models[0] ?? caps.name);
  return { id, driver, model, name, battery: caps.battery, sim: { ...FRESH, ...set }, base: null, bag: null, kept: null, known: null, capsKey: "", read: false };
}
export function connect(driver: string, model: string | null, set?: Partial<Sim>) {
  const x = make(driver, model, set);
  if (x) units.push(x);
}
/** Another model in the place of `x`, with the same connection and battery. */
export function swap(x: Unit, m: { id: string; model: string }) {
  const y = make(m.id, m.model, x.sim);
  if (!y) return;
  units = units.map((o) => (o === x ? y : o));
  if (choice === x.id) choice = y.id;
  if (x === u) enter(y);
  moved();
  focusUnit(y.id);
}
/** The mouse the user picked in the app; it is taken again when it comes back. */
let choice = "";
/** Takes `x` into use. Only a mouse that takes the place of one that was pulled out gets the popup. */
function enter(x: Unit) {
  const before = ctl.get();
  if (x !== u) {
    stopRun();
    u.bag = ctl.bag();
    u = x;
    if (x.bag) ctl.unbag(x.bag);
    else ctl.open(x.driver, x.model);
    base = x.base ??= structuredClone(ctl.get());
    x.kept ??= { settings: base.settings, buttons: base.buttons, light: base.light, firmware: base.firmware };
    sim = x.sim;
    [hasBattery, hasOnboard] = [!!base.caps?.battery, onboardOf(base)];
  }
  const next = { ...build(), switches: (before.switches ?? 0) + 1 };
  ctl.set(next);
  const m = before.connected ? null : observe(before, next);
  if (m) popup(m);
  batteryKnown(next);
  drawPanel();
}
let moveT = 0;
/** use_mouse: picked in the app, or here. */
export function use(id: string) {
  const x = units.find((x) => x.id === id && plugged(x));
  if (!x) throw "Mouse itu sudah tidak terhubung.";
  choice = id;
  clearTimeout(moveT);
  if (x !== u) enter(x);
}
/** After a plug change: the picked mouse when it is back, else one that answers instead of one that is gone or silent. */
export function settle(now = false) {
  clearTimeout(moveT);
  const here = units.filter(plugged);
  const picked = here.find((x) => x.id === choice);
  const gone = !here.includes(u);
  const to = picked && awake(picked) ? picked : gone || (!picked && !awake(u)) ? (here.find(awake) ?? (gone ? (here[0] ?? (units.includes(u) ? undefined : main)) : undefined)) : undefined;
  if (!to || to === u) return;
  if (now) enter(to);
  else moveT = window.setTimeout(() => enter(to), gone ? 900 : 2500);
}
/** Something changed on a mouse that may not be the one in use. */
export function changeUnit(x: Unit, patch: Partial<Sim>) {
  if (x === u) return change(patch);
  const was = plugged(x);
  Object.assign(x.sim, patch);
  save();
  push(build());
  if (was !== plugged(x)) settle();
}
export function more(kind: string) {
  if (kind === "same") connect(u.driver, u.model ?? u.name);
  else {
    units = [main];
    choice = "";
  }
  moved();
}
/** The list of mice got longer or shorter. */
export function moved() {
  // the address no longer says how many there are
  const q = new URLSearchParams(location.search);
  if (q.has("mice")) q.delete("mice"), [window, parent].forEach((w) => w.history.replaceState(null, "", `?${q}`));
  save();
  if (units.includes(u)) push(build());
  settle(!units.includes(u));
}

export function remove(x: Unit) {
  units = units.filter((o) => o !== x);
  moved();
}
/** Only the mouse of the address is left. */
export function onlyMain() {
  units = [main];
  moved(); // also takes ?mice= out of the address
}

/** Before the app asks for the first state: what the panel had before this page was loaded, or ?mice=2..4. */
export function restore() {
  const many = Number(params.get("mice"));
  if (many > 1)
    [["inno-x1", "Inno X1", { pct: 85 }], ["inno-x1", "Inno X1", { pct: 40 }], ["logitech", "PRO X Superlight", { conn: "sleep", pct: null }]]
      .slice(0, many - 1)
      .forEach(([driver, model, set]) => connect(driver as string, model as string, set as Partial<Sim>));
  if (!byUrl)
    try {
      const old = JSON.parse(sessionStorage.getItem(KEY) ?? "null") as Sim | null;
      if (old) Object.assign(sim, old);
      if (many < 2) for (const m of JSON.parse(sessionStorage.getItem(MORE) ?? "[]") as Saved[]) connect(m.driver, m.model, m.sim);
      if (old || units.length > 1) ctl.set(build());
    } catch {
      sessionStorage.removeItem(KEY);
      sessionStorage.removeItem(MORE);
    }
  else if (many > 1) ctl.set({ ...ctl.get(), mice: connected() });
  if (units.length > 1 && !plugged(u)) settle(true);
}
