// Dev panel of the browser preview: pick any mouse, then plug, charge, drain or break it and watch the app.
// Only mock.ts imports this file, and the mock is only loaded in dev outside Tauri (api.ts): it never gets into a build.
import "./devmode.css";
import { STABLE, brandOf } from "./brands";
import { DEV_MOUSE } from "./devmouse";
import type { Caps, ConnectedMouse, DevState, Prefs, Settings } from "./types";

type Row = { caps: Caps; sample_settings: Settings | null; model?: string | null };
/** `Bag`: all the mock keeps for one mouse. */
interface Ctl<Bag> {
  rows: Row[];
  current: { id: string; model: string | null };
  get(): DevState;
  /** replaces the state and tells the app, like the driver does */
  set(d: DevState): void;
  emit(event: string, payload: unknown): void;
  prefs(): Prefs;
  profiles(): number;
  setProfile(n: number): void;
  setReject(on: boolean): void;
  setClicker(on: boolean): void;
  setUpdate(kind: "none" | "download" | "ready" | "offline"): void;
  bag(): Bag;
  unbag(b: Bag): void;
  /** another mouse becomes the one in use, fresh */
  open(id: string, model: string | null): void;
}

// ---------------------------------------------------------------- the frame
// With the panel open the page holds the app in a frame of its own, with the panel next to it: the app keeps a real
// window size (its narrow layout, menus and tooltips stay right) and nothing is covered. The app in the frame draws
// the panel into the outer page.
const OPEN = "wisp-dev-open";
const PANEL_W = 312;
const MIN_APP_W = 960; // smaller than this the app is shown scaled down
const framed = window !== window.top && !!parent.document.querySelector(".dv-frame");
if (!framed && window === window.top && sessionStorage.getItem(OPEN)) {
  if (document.readyState === "loading") await new Promise((ok) => addEventListener("DOMContentLoaded", ok));
  const frame = document.createElement("iframe");
  frame.className = "dv-frame";
  frame.title = "Wispmouse";
  frame.src = location.href;
  const fit = () => {
    const w = Math.max(300, innerWidth - PANEL_W);
    const k = Math.min(1, w / MIN_APP_W);
    frame.style.cssText = `width:${w / k}px;height:${innerHeight / k}px;transform:scale(${k})`;
  };
  addEventListener("resize", fit);
  fit();
  document.documentElement.classList.add("dv-shell");
  document.body.replaceChildren(frame);
  await new Promise(() => {}); // the app itself only runs inside the frame
}

/** Models the drivers list as "some other mouse of this family". */
export const isUnknown = (name: string) => /belum dikenal|^Mouse .+ lain\b/.test(name);
const UNKNOWN = "WISPMOUSE";

// ---------------------------------------------------------------- what the panel changed (kept while flipping through mice)

interface Sim {
  conn: "24" | "bt" | "sleep" | "off" | "official" | "new";
  plug: "none" | "cable" | "dock";
  /** null = not readable, -1 = the mouse has no battery */
  pct: number | null;
  unknown: boolean;
  readonly: boolean;
  reject: boolean;
  unread: boolean;
  slow: boolean;
  error: boolean;
  /** the battery level is the last known one */
  stale: boolean;
}
const FRESH: Sim = { conn: "24", plug: "none", pct: 62, unknown: false, readonly: false, reject: false, unread: false, slow: false, error: false, stale: false };
const KEY = "wisp-dev-sim";

/** One of the connected mice. The first is the one of the address, chosen in the list; one of them is in use. */
interface Unit<Bag> {
  id: string;
  driver: string;
  model: string | null;
  /** as the app names it */
  name: string;
  battery: boolean;
  sim: Sim;
  /** its state without the changes in `sim`, once it was in use */
  base: DevState | null;
  bag: Bag | null;
  /** what comes back when a change is switched off again */
  kept: Pick<DevState, "settings" | "buttons" | "light" | "firmware"> | null;
  known: { rate_idx: number; dpi: number[] } | null;
  capsKey: string;
  /** it answered at least once: before that nothing is known of its settings */
  read: boolean;
}
/** The other mice, kept like the changes. */
const MORE = "wisp-dev-more";
type Saved = Pick<Unit<unknown>, "driver" | "model" | "sim">;
const plugged = (x: { sim: Sim }) => x.sim.conn !== "off" && x.sim.conn !== "new";
const awake = (x: { sim: Sim }) => plugged(x) && x.sim.conn !== "sleep";
const modeOf = (m: Sim) => (m.plug === "cable" ? "Kabel USB" : m.conn === "bt" ? "Bluetooth" : "2.4 GHz");
// options in the address decide the start themselves (links from the other sessions, the test scripts)
const URL_OPTS = ["state", "try", "charging", "nobat", "unknown", "keep", "cable", "reject", "slow", "stale"];

const SPOTS = ["bottom-left", "bottom", "bottom-right", "top-left", "top", "top-right"];
/** Where the AUTO badge goes (`clear_of` in indicator.rs), as if the preview were the screen, with a popup of usual width. */
export function badgeSpot(p: Prefs): string {
  const [want, popup] = [SPOTS.indexOf(p.ac_badge_pos), SPOTS.indexOf(p.osd_pos)];
  const [row, col, at] = [Math.floor(want / 3), want % 3, popup % 3];
  if (row !== Math.floor(popup / 3)) return p.ac_badge_pos;
  const span = (c: number, w: number, edge: number) => {
    const x = c === 0 ? edge : c === 1 ? (innerWidth - w) / 2 : innerWidth - w - edge;
    return [x, x + w];
  };
  const [l, r] = span(at, 400 * (p.osd_style === "large" ? 1.3 : 1), 24);
  const order = col === 0 ? [0, 1, 2] : col === 2 ? [2, 1, 0] : at === 2 ? [1, 0, 2] : [1, 2, 0];
  const free = order.find((c) => span(c, 272, 12)[1] + 12 <= l || span(c, 272, 12)[0] >= r + 12);
  return SPOTS[free == null ? (1 - row) * 3 + col : row * 3 + free];
}

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const byName = (a: string, b: string) => a.localeCompare(b, "id", { numeric: true, sensitivity: "base" });

export function initDev<Bag>(ctl: Ctl<Bag>) {
  const params = new URLSearchParams(location.search);
  const byUrl = URL_OPTS.some((k) => params.has(k) && !params.get(k)!.startsWith("onboard")); // onboard is a button here too
  let base = structuredClone(ctl.get());
  let sim: Sim = { ...FRESH };
  if (byUrl) {
    sim.conn = base.official_app ? "official" : !base.caps ? "new" : !base.connected ? "off" : !base.responding ? "sleep" : "24";
    sim.plug = base.cable ? "cable" : base.battery?.charging ? "dock" : "none";
    sim.pct = base.battery_none ? -1 : (base.battery?.percent ?? 62);
    sim.reject = params.get("reject") === "1";
    sim.stale = params.get("stale") === "1";
    sim.readonly = !!base.caps?.read_only;
  }
  let hasBattery = !!base.caps?.battery;
  const onboardOf = (d: DevState) => !!d.caps && (d.caps.id.startsWith("logitech") || d.caps.id === DEV_MOUSE); // profiles in the mouse, G-Shift
  let hasOnboard = onboardOf(base);
  const main: Unit<Bag> = {
    id: "a", driver: ctl.current.id, model: ctl.current.model, name: base.firmware?.model || base.caps?.name || "", battery: hasBattery,
    sim, base, bag: null, kept: { settings: base.settings, buttons: base.buttons, light: base.light, firmware: base.firmware }, known: null, capsKey: "", read: true,
  };
  let units = [main];
  /** the one in use; `base`, `sim`, `hasBattery` and `hasOnboard` are its own */
  let u = main;

  function build(): DevState {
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
    // a mouse that has been asleep since it was plugged in: only its name is known
    if (!u.read) Object.assign(d, d.responding ? { stored: base.stored, profile: base.profile } : { settings: null, buttons: null, light: null, battery: null, stored: null, profile: null });
    u.read ||= d.responding;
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
    ctl.setReject(sim.reject);
    return d;
  }

  /** The panel changed something: tell the app, pop up what the real app would, remember it for the next mouse. */
  function change(patch: Partial<Sim>) {
    const was = plugged(u);
    Object.assign(sim, patch);
    save();
    push(build());
    if (was !== plugged(u)) settle();
  }
  function push(next: DevState) {
    const prev = ctl.get();
    ctl.set(next);
    const m = observe(prev, next);
    if (m) popup(m);
    draw();
  }

  // ---------------------------------------------------------------- popup: the messages of watch.rs, drawn like osd.rs

  type Kind = "dpi" | "info" | "warn" | "charge" | "uncharge" | "full" | "link" | "unlink";
  interface Msg { kind: Kind; label: string; value: string; pct?: number; stage?: [number, number]; detail?: string }
  const EN: Record<string, string> = {
    "Mengisi daya": "Charging", "Berhenti mengisi": "Charging stopped", "Baterai lemah": "Battery low", "segera isi daya": "charge it soon",
    "Baterai penuh": "Battery full", "Sudah cukup terisi": "Charged enough", "kabel boleh dicabut": "you can unplug it",
    "Mouse terhubung": "Mouse connected", "Mouse terputus": "Mouse disconnected", "dongle atau kabel dicabut": "dongle or cable unplugged",
    "Kabel USB": "USB cable", "lewat kabel USB": "over the USB cable", "lewat dock / charger": "on the dock / charger",
    "angkat dari dock supaya baterai awet": "lift it off the dock to spare the battery", "Masih di dock": "Still on the dock",
    "angkat supaya baterai awet": "take it off to spare the battery", "Minggu lalu": "Last week", klik: "clicks", jam: "h", Contoh: "Sample",
  };
  const en = () => document.documentElement.lang === "en";
  const t = (s: string) => (en() ? (EN[s] ?? s) : s);
  const charging = (d: DevState) => !!d.battery?.charging || (d.cable && !!d.battery && !d.battery_none);
  const lowMsg = (p: number): Msg => ({ kind: "warn", label: `${t("Baterai lemah")} · ${t("segera isi daya")}`, value: `${p}%`, pct: p });
  const fullMsg = (p: number): Msg => ({ kind: "full", label: `${t(p >= 100 ? "Baterai penuh" : "Sudah cukup terisi")} · ${t("kabel boleh dicabut")}`, value: `${p}%`, pct: p, detail: t("angkat dari dock supaya baterai awet") });
  const hzOf = (d: DevState) => d.caps?.rates_hz[(d.settings?.rate_idx ?? 0) - 1];
  function dpiMsg(d: DevState): Msg {
    const s = d.settings!;
    const dpi = s.dpi[Math.max(0, s.active_stage - 1)];
    return { kind: "dpi", label: `Stage ${s.active_stage}`, value: `${dpi || "?"} DPI`, stage: [s.active_stage, s.dpi_count], detail: `Stage ${s.active_stage}/${s.dpi_count} · ${hzOf(d) ?? "?"} Hz` };
  }
  let warned = 0;
  let fullShown = false;
  /** Same order and rules as Observer::on_state. */
  function observe(a: DevState, b: DevState): Msg | null {
    const p = ctl.prefs();
    if (a.connected !== b.connected && !a.official_app && !b.official_app)
      return b.connected
        ? { kind: "link", label: t("Mouse terhubung"), value: t(b.mode ?? ""), detail: b.firmware?.model || b.caps?.name }
        : { kind: "unlink", label: t("Mouse terputus"), value: t("dongle atau kabel dicabut") };
    if (!a.connected || !b.connected) return null;
    const [was, now] = [charging(a), charging(b)];
    const pct = b.battery?.percent ?? null;
    if (now && !was) {
      warned = 0;
      fullShown = false;
      return { kind: "charge", label: t("Mengisi daya"), value: pct == null ? "USB" : `${pct}%`, pct: pct ?? 100, detail: t(b.cable ? "lewat kabel USB" : "lewat dock / charger") };
    }
    if (!now && was) return { kind: "uncharge", label: t("Berhenti mengisi"), value: pct == null ? "–" : `${pct}%`, pct: pct ?? undefined };
    if (!now) fullShown = false;
    else if (pct != null && pct >= p.full_at && !fullShown) return (fullShown = true), fullMsg(pct);
    if (!now && pct != null) {
      if (pct > p.low_at[0] + 5) warned = 0;
      const th = [...p.low_at].reverse().find((x) => x > 0 && pct <= x);
      if (th && (!warned || th < warned)) return (warned = th), lowMsg(pct);
    }
    const [o, s] = [a.settings, b.settings];
    if (!o || !s) return null;
    const dpi = s.dpi[s.active_stage - 1];
    if (s.active_stage >= 1 && (s.active_stage !== o.active_stage || (dpi && dpi !== o.dpi[o.active_stage - 1]))) return dpiMsg(b);
    if (s.rate_idx !== o.rate_idx && hzOf(b)) return { kind: "info", label: "Polling rate", value: `${hzOf(b)} Hz` };
    return null;
  }

  let osd: HTMLElement | null = null;
  let osdT = 0;
  function popup(m: Msg, force = false) {
    const p = ctl.prefs();
    const on = { full: p.notify_full, warn: p.notify_low, charge: p.osd_charge, uncharge: p.osd_charge, link: p.osd_link, unlink: p.osd_link, dpi: p.osd, info: p.osd }[m.kind];
    if (!on && !force) return;
    const look = ((window as unknown as { osdLook?: Record<string, string> }).osdLook ?? {}) as Record<string, string>;
    const c = { bg: "#1c1e21", edge: "#34373d", dim: "#464a50", muted: "#8b8e94", text: "#ececE6", accent: "#bef264", red: "#f87171", cyan: "#7dd3fc", ...look };
    const color = { dpi: c.accent, info: c.text, warn: c.red, charge: c.cyan, uncharge: c.muted, full: c.accent, link: c.accent, unlink: c.muted }[m.kind];
    const detail = p.osd_style === "detail" && !!m.detail;
    osd?.remove();
    osd = document.createElement("div");
    osd.dataset.noTr = "";
    osd.className = `dv-osd ${m.kind} ${p.osd_style === "detail" ? (detail ? "detail" : "") : p.osd_style}`;
    const [row, col] = p.osd_pos === "top" || p.osd_pos === "bottom" ? [p.osd_pos, "mid"] : p.osd_pos === "corner" ? ["bottom", "right"] : p.osd_pos.split("-");
    const zoom = p.osd_style === "large" ? 1.3 : p.osd_style === "mini" ? 0.8 : 1; // zoom scales the offsets too
    const px = (n: number) => `${n / zoom}px`;
    osd.style.cssText =
      `--o-bg:${c.bg};--o-edge:${c.edge};--o-dim:${c.dim};--o-muted:${c.muted};--o-text:${c.text};--c:${color};--o-op:${p.osd_opacity / 100};--from:${row === "top" ? -18 : 18}px;` +
      `${row}:${px(col === "mid" ? 56 : 24)};` + (col === "left" ? `left:${px(24)}` : col === "right" ? `right:${px(24)}` : `left:0;right:0;margin:0 auto;width:fit-content`);
    const dots = m.stage && m.stage[1] > 1 ? `<span class="o-dots">${Array.from({ length: m.stage[1] }, (_, i) => `<i class="${i + 1 === m.stage![0] ? "now" : i + 1 < m.stage![0] ? "past" : ""}"></i>`).join("")}</span>` : "";
    const bat = m.pct != null ? `<span class="o-bat"><i style="width:${Math.max(6, m.pct)}%"></i></span>` : "";
    const gap = m.kind === "link" ? 0 : 12;
    const plug = m.kind === "link" || m.kind === "unlink" ? `<svg class="o-plug" viewBox="0 0 64 24"><path d="M${6 - gap / 2} 6h18v3h7v2h-7v3h7v2h-7v3h-18z M${31 + gap / 2} 3h22v18h-22z"/></svg>` : "";
    osd.innerHTML = `<i class="o-bar"></i><span class="o-txt"><small>${esc(m.label)}</small><b>${esc(m.value)}</b>${detail ? `<em>${esc(m.detail!)}</em>` : ""}</span>${dots}${bat}${plug}`;
    document.body.append(osd);
    const el = osd;
    void el.offsetWidth;
    el.classList.add("in");
    const ms = { warn: 6000, full: 6000, charge: 2800, uncharge: 2200, link: 2200, unlink: 2200, dpi: 1800, info: 1800 }[m.kind];
    clearTimeout(osdT);
    osdT = window.setTimeout(() => (el.classList.remove("in"), setTimeout(() => el.remove(), 300)), ms * ({ short: 0.6, long: 1.8 }[p.osd_time as string] ?? 1));
  }
  // ---------------------------------------------------------------- the AUTO badge, drawn like indicator.rs
  let badge: HTMLElement | null = null;
  let badgeT = 0;
  let since = 0;
  let vkName = (vk: number) => `Key ${vk}`;
  import("./autoclick").then((m) => (vkName = m.vkName)); // later: the app itself waits for the mock
  /** `sample`: for a moment, to see where it goes; else for as long as the autoclicker runs. */
  const BADGE_EN: Record<string, string> = { contoh: "sample", ditahan: "held down", lepas: "release", tiap: "every", "Mulai dalam": "Starts in", klik: "clicks", dtk: "s", "Klik kiri": "Left button", "Klik kanan": "Right button", "Klik tengah": "Middle button" };
  function acBadge(sample = false) {
    const t = (s: string) => (en() ? BADGE_EN[s] : s);
    const p = ctl.prefs();
    if (!p.autoclick_running) since = 0;
    else if (!since) since = Date.now();
    clearInterval(badgeT);
    badge?.remove();
    if (!p.ac_indicator || !(sample || since)) return;
    const c = p.autoclick;
    const adv = !!c.advanced;
    const ms = c.cps > 0 ? 1000 / c.cps : c.interval_ms;
    const n = (v: number, digits = 0) => v.toLocaleString(en() ? "en" : "id", { maximumFractionDigits: digits });
    const clock = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
    const what = (adv && c.key ? vkName(c.key) : t(["Klik kiri", "Klik kanan", "Klik tengah"][c.button])) + (adv && c.keep ? ` ${t("ditahan")}` : "");
    const does = !since ? t("contoh") : adv && c.keep ? what : `${what} · ${ms <= 1000 ? `${n(1000 / ms, 1)}/${t("dtk")}` : `${t("tiap")} ${n(ms / 1000, 1)} ${t("dtk")}`}`;
    const stop = since && c.hold ? `${t("lepas")} ${vkName(c.hotkey)}` : `${vkName(c.hotkey)} = stop`;
    const line = () => {
      if (!since) return `${n(1234)} ${t("klik")} · 2:03 · ${stop}`;
      const s = (Date.now() - since) / 1000 - (adv ? c.delay_s : 0);
      if (s < 0) return `${t("Mulai dalam")} ${Math.ceil(-s)} ${t("dtk")} · ${stop}`;
      const count = Math.floor((s * 1000) / ms) + 1;
      if (adv && ((c.repeat && count >= c.repeat && !c.keep) || (c.limit_s && s >= c.limit_s))) setTimeout(() => ctl.setClicker(false));
      const clicks = `${n(count)}${adv && c.repeat ? ` / ${n(c.repeat)}` : ""}${adv && c.key ? "×" : ` ${t("klik")}`} · `;
      return `${adv && c.keep ? "" : clicks}${clock(s)}${adv && c.limit_s ? ` / ${clock(c.limit_s)}` : ""} · ${stop}`;
    };
    const look = ((window as unknown as { osdLook?: Record<string, string> }).osdLook ?? {}) as Record<string, string>;
    badge = document.createElement("div");
    badge.dataset.noTr = "";
    badge.className = `dv-badge ${badgeSpot(p)}`;
    for (const k of ["bg", "edge", "muted", "text", "accent"]) if (look[k]) badge.style.setProperty(`--b-${k}`, look[k]);
    badge.innerHTML = `<i></i><span><b><em>AUTO</em>${esc(does)}</b><small></small></span>`;
    const small = badge.querySelector("small")!;
    document.body.append(badge);
    small.textContent = line();
    if (since) badgeT = window.setInterval(() => (small.textContent = line()), 50);
    else badgeT = window.setTimeout(() => badge?.remove(), 2600);
  }

  /** The "Try" buttons of Settings (preview_popup). */
  function sample(kind: string) {
    const p = ctl.prefs();
    const all: Record<string, Msg> = {
      low: lowMsg(p.low_at[0]),
      full: fullMsg(p.full_at),
      charge: { kind: "charge", label: t("Mengisi daya"), value: "84%", pct: 84 },
      uncharge: { kind: "uncharge", label: t("Berhenti mengisi"), value: "84%", pct: 84 },
      link: { kind: "link", label: t("Mouse terhubung"), value: "2.4 GHz" },
      unplug: { kind: "full", label: `${t("Masih di dock")} · ${t("angkat supaya baterai awet")}`, value: `100% · ${p.unplug_after_h} ${t("jam")}`, pct: 100 },
      weekly: { kind: "info", label: `${t("Minggu lalu")} · ${en() ? "3.24" : "3,24"} km`, value: `${en() ? "45,210" : "45.210"} ${t("klik")}` },
    };
    const m = all[kind] ?? { kind: "dpi", label: "Stage 3", value: "1600 DPI", stage: [3, 6] };
    popup({ ...m, label: `${t("Contoh")} · ${m.label}` }, true);
  }

  // ---------------------------------------------------------------- the list of mice

  const seenModel = new Set<string>();
  const mice = ctl.rows
    .flatMap(({ caps: c, model }) => (model ? [model] : c.models.length ? c.models : [c.name]).map((name) => ({ id: c.id, model: name, detectOnly: !c.settings })))
    .filter((m) => !seenModel.has(`${m.id}|${m.model}`) && !!seenModel.add(`${m.id}|${m.model}`))
    .map((m) => ({ ...m, brand: isUnknown(m.model) ? UNKNOWN : brandOf(m.id) }))
    .map((m) => ({ ...m, brand: m.brand === "Lainnya" ? UNKNOWN : m.brand, shown: isUnknown(m.model) ? UNKNOWN : m.model, sub: isUnknown(m.model) ? `mirip ${m.id}` : m.id }))
    .map((m) => (m.id === DEV_MOUSE ? { ...m, brand: "Semua fitur", sub: "bukan mouse asli" } : m))
    .sort((a, b) => Number(b.id === DEV_MOUSE) - Number(a.id === DEV_MOUSE) || byName(a.brand, b.brand) || byName(a.shown, b.shown) || byName(a.id, b.id));
  // ---------------------------------------------------------------- several mice connected, as in device/mice.rs

  /** What the app gets to choose from: nothing while only one is connected. */
  function connected(): ConnectedMouse[] {
    const here = units.filter(plugged);
    if (here.length < 2 || sim.conn === "new") return [];
    return here.map((x) => ({
      id: x.id, driver: x.driver, name: x.name, mode: awake(x) ? modeOf(x.sim) : null,
      battery: x.battery && x.sim.pct !== -1 ? x.sim.pct : null, answers: awake(x), active: x === u,
    }));
  }
  function save() {
    sessionStorage.setItem(KEY, JSON.stringify(main.sim));
    sessionStorage.setItem(MORE, JSON.stringify(units.filter((x) => x !== main).map(({ driver, model, sim }): Saved => ({ driver, model, sim }))));
  }
  function make(driver: string, model: string | null, set: Partial<Sim> = {}): Unit<Bag> | null {
    const caps = (ctl.rows.find((r) => r.caps.id === driver && r.model === model) ?? ctl.rows.find((r) => r.caps.id === driver))?.caps;
    if (!caps) return null;
    const id = "abcdefghijklmnopqrstuvwxyz".split("").find((c) => units.every((x) => x.id !== c))!;
    const name = model && isUnknown(model) ? UNKNOWN : (model ?? caps.models[0] ?? caps.name);
    return { id, driver, model, name, battery: caps.battery, sim: { ...FRESH, ...set }, base: null, bag: null, kept: null, known: null, capsKey: "", read: false };
  }
  function connect(driver: string, model: string | null, set?: Partial<Sim>) {
    const x = make(driver, model, set);
    if (x) units.push(x);
  }
  /** Another model in the place of `x`, with the same connection and battery. */
  function swap(x: Unit<Bag>, m: { id: string; model: string }) {
    const y = make(m.id, m.model, x.sim);
    if (!y) return;
    units = units.map((o) => (o === x ? y : o));
    if (choice === x.id) choice = y.id;
    if (x === u) enter(y);
    moved();
    panel.querySelector<HTMLElement>(`[data-unit="${y.id}"][data-do="swap"]`)?.focus({ preventScroll: true });
  }
  /** The mouse the user picked in the app; it is taken again when it comes back. */
  let choice = "";
  /** Takes `x` into use. Only a mouse that takes the place of one that was pulled out gets the popup. */
  function enter(x: Unit<Bag>) {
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
    // its battery is not news (Observer::switched)
    const p = ctl.prefs();
    const pct = next.battery?.percent ?? null;
    warned = pct == null || charging(next) ? 0 : Math.min(...p.low_at.filter((x) => x > 0 && pct <= x), 101) % 101;
    fullShown = charging(next) && pct != null && pct >= p.full_at;
    draw();
  }
  let moveT = 0;
  /** use_mouse: picked in the app, or here. */
  function use(id: string) {
    const x = units.find((x) => x.id === id && plugged(x));
    if (!x) throw "Mouse itu sudah tidak terhubung.";
    choice = id;
    clearTimeout(moveT);
    if (x !== u) enter(x);
  }
  /** After a plug change: the picked mouse when it is back, else one that answers instead of one that is gone or silent. */
  function settle(now = false) {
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
  function changeUnit(x: Unit<Bag>, patch: Partial<Sim>) {
    if (x === u) return change(patch);
    const was = plugged(x);
    Object.assign(x.sim, patch);
    save();
    push(build());
    if (was !== plugged(x)) settle();
  }
  function more(kind: string) {
    if (kind === "same") connect(u.driver, u.model ?? u.name);
    else {
      units = [main];
      choice = "";
    }
    moved();
  }
  /** The list of mice got longer or shorter. */
  function moved() {
    // the address no longer says how many there are
    const q = new URLSearchParams(location.search);
    if (q.has("mice")) q.delete("mice"), [window, parent].forEach((w) => w.history.replaceState(null, "", `?${q}`));
    save();
    if (units.includes(u)) push(build());
    settle(!units.includes(u));
  }

  const brands = new Set(mice.map((m) => m.brand)).size - 1; // without DEV MOUSE
  const firstOf = ctl.rows.find((r) => r.caps.id === ctl.current.id && !r.model)?.caps.models[0];
  const curModel = ctl.current.model ?? firstOf;
  const at = Math.max(0, mice.findIndex((m) => m.id === ctl.current.id && m.model === curModel));
  const cur = mice[at];
  function go(i: number) {
    const m = mice[(i + mice.length) % mice.length];
    const p = new URLSearchParams(location.search);
    URL_OPTS.forEach((k) => p.delete(k));
    p.set("mouse", m.id);
    p.set("model", m.model);
    sessionStorage.setItem("wisp-dev-tab", document.body.dataset.tab ?? "mouse");
    reload(p);
  }
  function reload(p: URLSearchParams) {
    // the outer page keeps the same address, so F5 stays on this mouse
    if (framed) parent.history.replaceState(null, "", `?${p}`);
    location.search = p.toString();
  }

  // ---------------------------------------------------------------- panel

  const panel = document.createElement("aside");
  panel.className = "dv-panel";
  panel.dataset.noTr = "";
  const btn = (act: string, label: string, tip = "") => `<button type="button" data-act="${act}"${tip ? ` title="${esc(tip)}"` : ""}>${label}</button>`;
  panel.innerHTML = `
    <div class="dv-head">
      <div class="dv-title"><b>Dev mode</b>${btn("prev", "‹", "Mouse sebelumnya")}${btn("next", "›", "Mouse berikutnya")}${btn("close", "×", "Tutup panel")}</div>
      <div class="dv-now"><strong>${esc(cur.shown)}</strong><small>${esc(cur.brand)} · ${cur.id === DEV_MOUSE ? "bukan mouse asli" : `${at} dari ${mice.length - 1} mouse, ${brands} merek`}</small></div>
      <input type="search" placeholder="Cari merek atau model" aria-label="Cari merek atau model" spellcheck="false">
    </div>
    <div class="dv-list"></div>
    <div class="dv-ctl">
      <h4>Mouse tersambung <output data-o="count"></output></h4>
      <div class="dv-units"></div>
      <div class="dv-row">${btn("pick", "+ Mouse lain", "Pilih mouse yang mau dicolok lagi")}${btn("more:same", "+ Model sama", "Dua mouse dengan model yang sama: di aplikasi diberi #1 dan #2")}${btn("more:one", "Satu saja", "Cabut semua mouse tambahan")}</div>
      <h4>Koneksi <output data-o="who"></output></h4>
      <div class="dv-row">${btn("conn:24", "2.4 GHz")}${btn("conn:cable", "Kabel USB-C", "Mouse dicolok langsung ke PC, sekalian mengisi baterai")}${btn("conn:bt", "Bluetooth")}</div>
      <div class="dv-row c4">${btn("conn:sleep", "Tidur")}${btn("conn:off", "Dicabut")}${btn("conn:official", "App resmi", "App resmi mereknya sedang terbuka")}${btn("conn:new", "Belum ada", "Wispmouse belum pernah melihat mouse")}</div>
      <h4>Casan</h4>
      <div class="dv-row">${btn("plug:none", "Lepas")}${btn("plug:cable", "Kabel USB-C")}${btn("plug:dock", "Dock")}</div>
      <h4>Baterai <output data-o="pct"></output></h4>
      <input type="range" min="0" max="100" aria-label="Isi baterai">
      <div class="dv-row c4">${btn("pct:5", "Sekarat")}${btn("pct:20", "Lemah")}${btn("pct:50", "50%")}${btn("pct:100", "Penuh")}</div>
      <div class="dv-row c2">${btn("run", "Percepat", "Baterai turun cepat, atau naik cepat kalau sedang dicas")}${btn("t:stale", "Data lama", "Mouse tidak mengirim angka baru, yang tampil angka terakhir")}${btn("pct:null", "Tak terbaca")}${btn("pct:-1", "Tanpa baterai")}</div>
      <h4>Ditekan di mouse</h4>
      <div class="dv-row">${btn("stage", "Tombol DPI")}${btn("dpi:-1", "DPI −")}${btn("dpi:1", "DPI +")}${btn("rate", "Polling")}${btn("profile", "Profil")}${btn("onboard", "Onboard", "Logitech memakai profil di dalam mouse")}${btn("onboard-save", "Onboard+", "Logitech yang stage DPI, tombol, macro dan profilnya bisa disimpan permanen")}${btn("swap", "Ganti stage", "Daftar stage di mouse diubah aplikasi lain")}</div>
      <h4>Kondisi</h4>
      <div class="dv-row">${btn("t:unknown", UNKNOWN, "Modelnya belum dikenal: cuma setting dasar")}${btn("t:readonly", "Cuma baca")}${btn("t:reject", "Tolak ubah", "Semua perubahan ditolak mouse")}${btn("t:unread", "Nilai ?", "DPI dan polling tidak terbaca")}${btn("clicker", "Autoclicker", "Autoclicker software menyala atau mati: selama menyala, jendela terkunci")}${btn("t:slow", "Maks 1000 Hz", "Koneksi ini membatasi polling")}${btn("t:error", "Error")}</div>
      <h4>Update app</h4>
      <div class="dv-row c4">${btn("upd:none", "Terbaru")}${btn("upd:download", "Unduh")}${btn("upd:ready", "Siap")}${btn("upd:offline", "Offline")}</div>
      <h4>Contoh popup</h4>
      <div class="dv-row c4">${btn("pop:low", "Lemah")}${btn("pop:full", "Penuh")}${btn("pop:charge", "Dicas")}${btn("pop:uncharge", "Lepas")}${btn("pop:link", "Nyambung")}${btn("pop:dpi", "DPI")}${btn("pop:unplug", "Di dock")}${btn("pop:weekly", "Mingguan")}</div>
      <h4></h4>
      <div class="dv-row c2">${btn("reset", "Kembalikan semua")}${btn("copy", "Salin link", "Link ke mouse ini")}</div>
    </div>`;
  const opener = document.createElement("button");
  opener.className = "dv-open";
  opener.dataset.noTr = "";
  opener.title = "Buka dev mode (cuma ada di preview)";
  opener.innerHTML = `<b>DEV</b><span>${esc(cur.shown)}</span>`;
  const list = panel.querySelector<HTMLElement>(".dv-list")!;
  const search = panel.querySelector<HTMLInputElement>("input[type=search]")!;
  const range = panel.querySelector<HTMLInputElement>("input[type=range]")!;
  const fold = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

  /** The mice that match, by brand. `row`: one of them as HTML. */
  function rowsOf(text: string, row: (m: (typeof mice)[number], i: number) => string) {
    const f = fold(text);
    let brand = "";
    const hits = mice.map((m, i) => ({ m, i })).filter(({ m }) => fold(m.brand + m.shown + m.id).includes(f) || fold(m.brand + m.sub).includes(f));
    const count = new Map<string, number>();
    hits.forEach(({ m }) => count.set(m.brand, (count.get(m.brand) ?? 0) + 1));
    return hits.map(({ m, i }) => (m.brand === brand ? "" : `<h4>${esc((brand = m.brand))}<i>${count.get(m.brand)}</i></h4>`) + row(m, i)).join("") || "<p>Tidak ada yang cocok.</p>";
  }
  const label = (m: (typeof mice)[number]) => `<span>${esc(m.shown)}</span><small>${esc(m.sub)}</small>`;
  function drawList() {
    list.innerHTML = rowsOf(search.value, (m, i) => `<div class="dv-item"><button type="button" data-i="${i}" class="${i === at ? "on" : ""}" title="${esc(m.shown)}">${label(m)}</button><button type="button" data-add="${i}" title="Colok juga, jadi ada dua mouse atau lebih" aria-label="Colok juga ${esc(m.shown)}">+</button></div>`);
    if (!fold(search.value)) list.querySelector(".on")?.scrollIntoView({ block: "center" });
    else list.scrollTop = 0;
  }

  // the picker: which mouse to add, or to put in the place of `forUnit`
  const picker = document.createElement("div");
  picker.className = "dv-pick";
  picker.hidden = true;
  picker.innerHTML = `<b></b><input type="search" placeholder="Cari merek atau model" aria-label="Cari merek atau model" spellcheck="false"><div class="dv-list"></div>`;
  panel.append(picker);
  const pickText = picker.querySelector("input")!;
  const pickList = picker.querySelector<HTMLElement>(".dv-list")!;
  let forUnit: Unit<Bag> | null = null;
  const tested = [...STABLE].map((name) => mice.findIndex((m) => m.model === name)).filter((i) => i >= 0);
  function drawPick() {
    const row = (m: (typeof mice)[number], i: number) => `<button type="button" data-pick="${i}" class="${forUnit && forUnit.driver === m.id && forUnit.name === m.shown ? "on" : ""}" title="${esc(m.shown)}">${label(m)}</button>`;
    const own = pickText.value ? "" : `<h4>Sudah dites<i>${tested.length}</i></h4>${tested.map((i) => row(mice[i], i)).join("")}`;
    pickList.innerHTML = own + rowsOf(pickText.value, row);
    pickList.scrollTop = 0;
  }
  function openPick(from: HTMLElement, x: Unit<Bag> | null) {
    forUnit = x;
    picker.querySelector("b")!.textContent = x ? `Ganti ${x.name} dengan` : "Tambah mouse";
    pickText.value = "";
    drawPick();
    picker.hidden = false;
    // under what was clicked, or as low as the window allows
    picker.style.top = `${Math.max(8, Math.min((from.closest(".dv-unit") ?? from).getBoundingClientRect().bottom + 4, panel.clientHeight - picker.offsetHeight - 8))}px`;
    pickText.focus({ preventScroll: true });
  }
  function closePick(back = true) {
    if (picker.hidden) return;
    picker.hidden = true;
    if (back) panel.querySelector<HTMLElement>(forUnit ? `[data-unit="${forUnit.id}"][data-do="swap"]` : '[data-act="pick"]')?.focus({ preventScroll: true });
  }
  function picked(i: number) {
    const [m, x] = [mice[i], forUnit];
    closePick();
    if (x === main) return go(i); // the first mouse is the one of the address
    if (x) return swap(x, m);
    connect(m.id, m.model);
    moved();
  }
  pickText.addEventListener("input", drawPick);
  picker.addEventListener("keydown", (e) => {
    const rows = [...pickList.querySelectorAll<HTMLButtonElement>("[data-pick]")];
    const i = rows.indexOf(picker.ownerDocument.activeElement as HTMLButtonElement);
    if (e.key === "Escape") closePick();
    else if (e.key === "Enter" && e.target === pickText) rows[0]?.click();
    else if (e.key === "ArrowDown") rows[Math.min(rows.length - 1, i + 1)]?.focus();
    else if (e.key === "ArrowUp") i > 0 ? rows[i - 1].focus() : pickText.focus();
    else return;
    e.preventDefault();
    e.stopPropagation();
  });
  panel.addEventListener("pointerdown", (e) => !picker.contains(e.target as Node) && closePick(false), true);
  document.addEventListener("pointerdown", () => closePick(false), true); // the app next to it

  let run = 0;
  let upd = "none";
  function drawUnits() {
    const twin = (x: Unit<Bag>) => (units.filter((o) => o.name === x.name).length > 1 ? ` #${units.filter((o) => o.name === x.name).indexOf(x) + 1}` : "");
    const b = (act: string, id: string, label: string, tip: string) => `<button type="button" data-unit="${id}" data-do="${act}" title="${esc(tip)}">${label}</button>`;
    const focus = (panel.ownerDocument.activeElement as HTMLElement | null)?.dataset;
    const box = panel.querySelector(".dv-units")!;
    box.innerHTML = units
      .map((x) => {
        const on = plugged(x);
        const says = !on ? "Dicabut" : x.sim.conn === "sleep" ? "Tidur" : x.sim.conn === "official" ? "App resmi terbuka" : `${modeOf(x.sim)}${x.battery && x.sim.pct != null && x.sim.pct >= 0 ? ` · ${x.sim.pct}%` : ""}`;
        return `<div class="dv-unit${x === u ? " on" : ""}${awake(x) ? "" : " off"}" data-row="${x.id}"${x === u ? "" : ' title="Klik untuk memakai mouse ini"'}><button type="button" class="nm" data-unit="${x.id}" data-do="swap" title="${esc(x.name)} · klik untuk ganti mouse"><span>${esc(x.name)}${twin(x)}</span></button><small>${x === u ? "Dipakai · " : ""}${says}</small>${
          on ? b(x.sim.conn === "sleep" ? "wake" : "sleep", x.id, x.sim.conn === "sleep" ? "Bangun" : "Tidur", "Mouse tidur atau dibangunkan") : ""
        }${b(on ? "out" : "in", x.id, on ? "Cabut" : "Colok", on ? "Dongle atau kabelnya dicabut" : "Colok lagi")}${x === main ? "" : b("gone", x.id, "×", "Hapus dari daftar ini")}</div>`;
      })
      .join("");
    if (focus?.unit) box.querySelector<HTMLElement>(`[data-unit="${focus.unit}"][data-do="${focus.do}"]`)?.focus();
    out("count", String(units.filter(plugged).length));
    out("who", units.length > 1 ? u.name + twin(u) : "");
  }
  const out = (o: string, text: string) => (panel.querySelector(`[data-o="${o}"]`)!.textContent = text);
  function draw() {
    drawUnits();
    const d = ctl.get();
    const s = d.settings;
    const seen = sim.conn !== "new";
    const live = d.connected && d.responding && !!s;
    const on: Record<string, boolean> = { [`conn:${sim.conn === "24" && sim.plug === "cable" ? "cable" : sim.conn}`]: true, [`plug:${sim.plug}`]: true, [`pct:${sim.pct}`]: hasBattery, [`upd:${upd}`]: true, run: !!run, clicker: ctl.prefs().autoclick_running, onboard: u === main && params.get("try") === "onboard", "onboard-save": u === main && params.get("try") === "onboard-save" };
    for (const k of ["unknown", "readonly", "reject", "unread", "slow", "error", "stale"] as const) on[`t:${k}`] = sim[k];
    const off: Record<string, boolean> = {
      stage: !live || s!.dpi_count < 2, "dpi:-1": !live, "dpi:1": !live, rate: !live || rates().length < 2, profile: !live || ctl.profiles() < 2 || !d.profile,
      "more:one": units.length < 2, onboard: !hasOnboard || u !== main, "onboard-save": !hasOnboard || u !== main, swap: !live, run: !hasBattery || !seen || sim.pct == null || sim.pct === -1, "plug:dock": !hasBattery,
      "t:slow": !base.caps || base.caps.rates_hz.every((r) => r <= 1000), "t:readonly": !base.settings, "t:unread": !base.settings, "t:reject": !base.settings, "t:stale": !hasBattery || !seen || sim.pct == null || sim.pct === -1,
    };
    panel.querySelectorAll<HTMLButtonElement>(".dv-ctl [data-act]").forEach((b) => {
      const a = b.dataset.act!;
      b.classList.toggle("on", !!on[a]);
      b.disabled = !!off[a] || (a.startsWith("pct:") && !hasBattery);
    });
    range.disabled = !hasBattery || sim.pct === -1;
    range.value = String(Math.max(0, sim.pct ?? 0));
    range.style.setProperty("--p", `${range.value}%`);
    out("pct", !hasBattery || sim.pct === -1 ? "tidak ada" : sim.pct == null ? "?" : `${sim.pct}%`);
  }

  const rates = () => {
    const c = ctl.get().caps;
    const lim = ctl.get().limits?.rates_hz;
    return (c?.rates_hz ?? []).map((hz, i) => ({ hz, idx: i + 1 })).filter((r) => !lim || lim.includes(r.hz));
  };
  function stopRun() {
    clearInterval(run);
    run = 0;
  }
  function tick() {
    const p = sim.pct ?? 0;
    const up = sim.plug !== "none";
    if (up ? p >= 100 : p <= 0) return stopRun(), draw();
    const n = p + (up ? 1 : -1);
    change(n === 0 ? { pct: 0, conn: "sleep" } : { pct: n }); // empty: the mouse stops answering
  }
  /** Something done on the mouse itself. */
  function onMouse(fn: (s: Settings, d: DevState) => void) {
    const d = structuredClone(ctl.get());
    fn(d.settings!, d);
    push(d);
  }
  function act(a: string) {
    const [k, v] = a.split(":");
    const c = ctl.get().caps;
    if (k === "prev") go(at - 1);
    else if (k === "next") go(at + 1);
    else if (k === "close") open(false);
    else if (a === "conn:cable") change({ conn: "24", plug: "cable", ...(sim.pct === 0 ? { pct: 1 } : {}) }); // the cable is a connection and a charger
    else if (a === "conn:24") change({ conn: "24", ...(sim.plug === "cable" ? { plug: "none" as const } : {}) });
    else if (k === "conn") change({ conn: v as Sim["conn"], ...(v === "bt" && sim.plug === "cable" ? { plug: "none" as const } : {}) });
    // power on a mouse that ran empty wakes it
    else if (k === "plug") change({ plug: v as Sim["plug"], ...(sim.conn === "sleep" && sim.pct === 0 && v !== "none" ? { conn: "24" as const, pct: 1 } : {}) });
    else if (k === "pct") stopRun(), change({ pct: v === "null" ? null : Number(v) });
    else if (k === "run") {
      if (run) stopRun();
      else run = window.setInterval(tick, 250);
      draw();
    } else if (k === "stage") {
      onMouse((s) => (s.active_stage = (Math.max(0, s.active_stage) % s.dpi_count) + 1));
      ctl.emit("dpi-button", ctl.get().settings!.active_stage);
    } else if (k === "dpi")
      onMouse((s, d) => {
        const i = Math.max(0, s.active_stage - 1);
        const r = c!.dpi_ranges?.find((x) => s.dpi[i] >= x.min && s.dpi[i] <= x.max);
        const step = Math.max(100, r?.step ?? c!.dpi_step);
        s.dpi[i] = Math.min(d.firmware?.max_dpi || c!.dpi_max, Math.max(c!.dpi_min, (Math.round(s.dpi[i] / step) + Number(v)) * step));
      });
    else if (k === "rate")
      onMouse((s) => {
        const r = rates();
        s.rate_idx = r[(r.findIndex((x) => x.idx === s.rate_idx) + 1) % r.length].idx;
      });
    else if (k === "profile") {
      // the mouse only goes to an enabled profile
      const on = ctl.get().stored?.enabled;
      let n = ctl.get().profile ?? 0;
      do n = (n % ctl.profiles()) + 1;
      while (on && !on[n - 1] && n !== ctl.get().profile);
      ctl.setProfile(n);
      draw();
    } else if (k === "swap")
      onMouse((s) => (s.dpi = s.dpi.map((v, i) => (i < s.dpi_count ? 400 * (i + 1) : v))));
    else if (k === "onboard" || k === "onboard-save") {
      const p = new URLSearchParams(location.search);
      if (p.get("try") === k) p.delete("try");
      else p.set("try", k);
      reload(p);
    } else if (k === "t") change({ [v]: !sim[v as "unknown"] });
    else if (k === "upd") {
      upd = v;
      ctl.setUpdate(v as "none");
      draw();
    } else if (k === "clicker") ctl.setClicker(!ctl.prefs().autoclick_running);
    else if (k === "more") more(v);
    else if (k === "pick") openPick(panel.querySelector<HTMLElement>('[data-act="pick"]')!, null);
    else if (k === "pop") sample(v);
    else if (k === "reset") {
      units = [main];
      moved(); // also takes ?mice= out of the address
      sessionStorage.removeItem(KEY);
      go(at);
    } else if (k === "copy") navigator.clipboard?.writeText(`${location.origin}/?mouse=${encodeURIComponent(cur.id)}&model=${encodeURIComponent(cur.model)}`).catch(() => {});
  }

  function open(on: boolean) {
    if (on) sessionStorage.setItem(OPEN, "1");
    else sessionStorage.removeItem(OPEN);
    (framed ? parent : window).location.reload();
  }
  panel.addEventListener("click", (e) => {
    e.stopPropagation(); // the app closes its menus on clicks of its own only
    const b = (e.target as Element).closest<HTMLButtonElement>("button");
    const x = units.find((x) => x.id === b?.dataset.unit);
    const what = b?.dataset.do;
    const row = units.find((o) => o.id === (e.target as Element).closest<HTMLElement>("[data-row]")?.dataset.row);
    if (b?.dataset.pick) picked(Number(b.dataset.pick));
    else if (x && what === "swap") openPick(b!, x);
    else if (!b && row && row !== u) {
      if (!plugged(row)) row.sim.conn = "24";
      use(row.id);
      save();
    } else if (b?.dataset.add) {
      const m = mice[Number(b.dataset.add)];
      connect(m.id, m.model);
      moved();
    } else if (x && what === "gone") {
      units = units.filter((o) => o !== x);
      moved();
    } else if (x) changeUnit(x, { conn: what === "sleep" ? "sleep" : what === "out" ? "off" : "24", ...(what === "wake" && x.sim.pct === 0 ? { pct: 1 } : {}) });
    else if (b?.dataset.i) go(Number(b.dataset.i));
    else if (b?.dataset.act) act(b.dataset.act);
  });
  panel.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Escape") search.value ? ((search.value = ""), drawList()) : open(false);
    if (e.key === "Enter" && e.target === search) list.querySelector<HTMLButtonElement>("button")?.click();
  });
  search.addEventListener("input", drawList);
  range.addEventListener("input", () => (stopRun(), change({ pct: Number(range.value) })));
  opener.addEventListener("click", () => open(true));

  const mount = () => {
    if (framed) {
      // take over from the panel of the mouse before: its search and scroll position stay
      const old = parent.document.querySelector(".dv-panel");
      const from = old?.querySelector<HTMLInputElement>("input[type=search]");
      search.value = from?.value ?? "";
      const y = [".dv-list", ".dv-ctl"].map((q) => old?.querySelector(q)?.scrollTop ?? 0);
      const typing = !!from && parent.document.activeElement === from;
      if (old) old.replaceWith(panel);
      else parent.document.body.append(panel);
      drawList();
      draw();
      if (search.value) list.scrollTop = y[0];
      panel.querySelector(".dv-ctl")!.scrollTop = y[1];
      if (typing) search.focus();
    } else document.body.append(opener);
    // back to the tab that was open before the mouse was changed
    const tab = sessionStorage.getItem("wisp-dev-tab");
    sessionStorage.removeItem("wisp-dev-tab");
    if (tab && tab !== "mouse")
      setTimeout(() => {
        const b = document.querySelector<HTMLElement>(`button[data-tab="${tab}"]`);
        if (b?.offsetParent) b.click();
      }, 150);
  };
  // before the app asks for the first state: what the panel had before this page was loaded, or ?mice=2..4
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
  // the mock loads behind a top-level await, so the page may already be parsed
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", mount);
  else mount();
  return {
    sample, draw, use, badge: acBadge,
    /** find_mice: the app looks at the others again */
    look: () => settle(),
  };
}
