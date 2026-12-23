// Dev panel of the browser preview: pick any mouse, then plug, charge, drain or break it and watch the app.
// Only mock.ts imports this file, and the mock is only loaded in dev outside Tauri (api.ts): it never gets into a build.
import "./devmode.css";
import { brandOf } from "./brands";
import { DEV_MOUSE } from "./devmouse";
import type { Caps, DevState, Prefs, Settings } from "./types";

type Row = { caps: Caps; sample_settings: Settings | null; model?: string | null };
interface Ctl {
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
  setUpdate(kind: "none" | "download" | "ready" | "offline"): void;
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
// options in the address decide the start themselves (links from the other sessions, the test scripts)
const URL_OPTS = ["state", "try", "charging", "nobat", "unknown", "keep", "cable", "reject", "slow", "stale"];

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const byName = (a: string, b: string) => a.localeCompare(b, "id", { numeric: true, sensitivity: "base" });

export function initDev(ctl: Ctl) {
  const params = new URLSearchParams(location.search);
  const byUrl = URL_OPTS.some((k) => params.has(k) && !params.get(k)!.startsWith("onboard")); // onboard is a button here too
  const base = structuredClone(ctl.get());
  const sim: Sim = { ...FRESH };
  if (byUrl) {
    sim.conn = base.official_app ? "official" : !base.caps ? "new" : !base.connected ? "off" : !base.responding ? "sleep" : "24";
    sim.plug = base.cable ? "cable" : base.battery?.charging ? "dock" : "none";
    sim.pct = base.battery_none ? -1 : (base.battery?.percent ?? 62);
    sim.reject = params.get("reject") === "1";
    sim.stale = params.get("stale") === "1";
    sim.readonly = !!base.caps?.read_only;
  }
  const hasBattery = !!base.caps?.battery;
  const hasOnboard = !!base.caps && (base.caps.id.startsWith("logitech") || base.caps.id === DEV_MOUSE); // profiles in the mouse, G-Shift
  // what comes back when a change is switched off again
  let kept = { settings: base.settings, buttons: base.buttons, light: base.light, firmware: base.firmware };
  let known: { rate_idx: number; dpi: number[] } | null = null;
  let capsKey = "";

  function build(): DevState {
    const d = structuredClone(ctl.get());
    if (d.caps) kept = { settings: d.settings, buttons: d.buttons, light: d.light, firmware: kept.firmware };
    const seen = sim.conn !== "new";
    d.connected = !["off", "official", "new"].includes(sim.conn);
    d.responding = sim.conn !== "sleep";
    d.official_app = sim.conn === "official";
    d.cable = sim.plug === "cable";
    d.mode = d.cable ? "Kabel USB" : sim.conn === "bt" ? "Bluetooth" : "2.4 GHz";
    d.battery = seen && hasBattery && sim.pct !== -1 ? { percent: sim.pct, charging: sim.plug !== "none", stale: sim.stale && sim.pct != null } : null;
    d.battery_none = sim.pct === -1 || base.battery_none;
    d.error = sim.error ? "Mouse tidak menjawab (contoh error dari dev mode)." : null;
    d.unknown_model = sim.unknown || base.unknown_model;
    d.limits = sim.slow ? { rates_hz: (base.caps?.rates_hz ?? []).filter((r) => r <= 1000), dpi_ranges: null, debounce_opts: null, rates_need_dongle: d.cable ? null : (base.caps?.rates_hz ?? []).filter((r) => r > 1000) } : base.limits;
    const key = `${seen}${sim.unknown}${sim.readonly}`;
    if (key !== capsKey) {
      capsKey = key;
      if (!seen || !base.caps) Object.assign(d, { caps: null, settings: null, buttons: null, light: null, firmware: null });
      else {
        Object.assign(d, kept);
        d.caps = { ...base.caps };
        // like Rust: a model the driver does not know gets the basic settings only
        if (sim.unknown) {
          Object.assign(d.caps, { buttons: false, macros: false, onboard_autoclick: false, lighting: null, profiles: 0, extras: [] });
          if (d.firmware) d.firmware = { ...d.firmware, model: UNKNOWN };
        }
        if (sim.readonly) Object.assign(d.caps, { read_only: true, dpi_readonly: true });
      }
    }
    if (d.settings && sim.unread !== !!known) {
      const s = d.settings;
      if (sim.unread) {
        known = { rate_idx: s.rate_idx, dpi: [...s.dpi] };
        s.dpi = s.dpi.map((v, i) => (i === s.active_stage - 1 ? 0 : v));
        s.rate_idx = 0;
      } else {
        s.dpi = s.dpi.map((v, i) => v || (known!.dpi[i] ?? v));
        s.rate_idx ||= known!.rate_idx;
        known = null;
      }
    }
    ctl.setReject(sim.reject);
    return d;
  }

  /** The panel changed something: tell the app, pop up what the real app would, remember it for the next mouse. */
  function change(patch: Partial<Sim>) {
    Object.assign(sim, patch);
    sessionStorage.setItem(KEY, JSON.stringify(sim));
    push(build());
  }
  function push(next: DevState) {
    const prev = ctl.get();
    ctl.set(next);
    const m = observe(prev, next);
    if (m) popup(m);
    draw();
  }

  if (!byUrl) {
    try {
      const old = JSON.parse(sessionStorage.getItem(KEY) ?? "null") as Sim | null;
      if (old) {
        Object.assign(sim, old);
        ctl.set(build()); // before the app asks for the first state
      }
    } catch {
      sessionStorage.removeItem(KEY);
    }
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
      <h4>Koneksi</h4>
      <div class="dv-row">${btn("conn:24", "2.4 GHz")}${btn("conn:cable", "Kabel USB-C", "Mouse dicolok langsung ke PC, sekalian mengisi baterai")}${btn("conn:bt", "Bluetooth")}</div>
      <div class="dv-row c4">${btn("conn:sleep", "Tidur")}${btn("conn:off", "Dicabut")}${btn("conn:official", "App resmi", "App resmi mereknya sedang terbuka")}${btn("conn:new", "Belum ada", "Wispmouse belum pernah melihat mouse")}</div>
      <h4>Casan</h4>
      <div class="dv-row">${btn("plug:none", "Lepas")}${btn("plug:cable", "Kabel USB-C")}${btn("plug:dock", "Dock")}</div>
      <h4>Baterai <output></output></h4>
      <input type="range" min="0" max="100" aria-label="Isi baterai">
      <div class="dv-row c4">${btn("pct:5", "Sekarat")}${btn("pct:20", "Lemah")}${btn("pct:50", "50%")}${btn("pct:100", "Penuh")}</div>
      <div class="dv-row c2">${btn("run", "Percepat", "Baterai turun cepat, atau naik cepat kalau sedang dicas")}${btn("t:stale", "Data lama", "Mouse tidak mengirim angka baru, yang tampil angka terakhir")}${btn("pct:null", "Tak terbaca")}${btn("pct:-1", "Tanpa baterai")}</div>
      <h4>Ditekan di mouse</h4>
      <div class="dv-row">${btn("stage", "Tombol DPI")}${btn("dpi:-1", "DPI −")}${btn("dpi:1", "DPI +")}${btn("rate", "Polling")}${btn("profile", "Profil")}${btn("onboard", "Onboard", "Logitech memakai profil di dalam mouse")}${btn("onboard-save", "Onboard+", "Logitech yang stage DPI, tombol, macro dan profilnya bisa disimpan permanen")}${btn("swap", "Ganti stage", "Daftar stage di mouse diubah aplikasi lain")}</div>
      <h4>Kondisi</h4>
      <div class="dv-row">${btn("t:unknown", UNKNOWN, "Modelnya belum dikenal: cuma setting dasar")}${btn("t:readonly", "Cuma baca")}${btn("t:reject", "Tolak ubah", "Semua perubahan ditolak mouse")}${btn("t:unread", "Nilai ?", "DPI dan polling tidak terbaca")}${btn("t:slow", "Maks 1000 Hz", "Koneksi ini membatasi polling")}${btn("t:error", "Error")}</div>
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

  function drawList() {
    const f = fold(search.value);
    let brand = "";
    const hits = mice.map((m, i) => ({ m, i })).filter(({ m }) => fold(m.brand + m.shown + m.id).includes(f) || fold(m.brand + m.sub).includes(f));
    const count = new Map<string, number>();
    hits.forEach(({ m }) => count.set(m.brand, (count.get(m.brand) ?? 0) + 1));
    list.innerHTML =
      hits
        .map(({ m, i }) => {
          const head = m.brand === brand ? "" : `<h4>${esc((brand = m.brand))}<i>${count.get(m.brand)}</i></h4>`;
          return `${head}<button type="button" data-i="${i}" class="${i === at ? "on" : ""}" title="${esc(m.shown)}"><span>${esc(m.shown)}</span><small>${esc(m.sub)}</small></button>`;
        })
        .join("") || "<p>Tidak ada yang cocok.</p>";
    if (!f) list.querySelector(".on")?.scrollIntoView({ block: "center" });
    else list.scrollTop = 0;
  }

  let run = 0;
  let upd = "none";
  function draw() {
    const d = ctl.get();
    const s = d.settings;
    const seen = sim.conn !== "new";
    const live = d.connected && d.responding && !!s;
    const on: Record<string, boolean> = { [`conn:${sim.conn === "24" && sim.plug === "cable" ? "cable" : sim.conn}`]: true, [`plug:${sim.plug}`]: true, [`pct:${sim.pct}`]: hasBattery, [`upd:${upd}`]: true, run: !!run, onboard: params.get("try") === "onboard", "onboard-save": params.get("try") === "onboard-save" };
    for (const k of ["unknown", "readonly", "reject", "unread", "slow", "error", "stale"] as const) on[`t:${k}`] = sim[k];
    const off: Record<string, boolean> = {
      stage: !live || s!.dpi_count < 2, "dpi:-1": !live, "dpi:1": !live, rate: !live || rates().length < 2, profile: !live || ctl.profiles() < 2 || !d.profile,
      onboard: !hasOnboard, "onboard-save": !hasOnboard, swap: !live, run: !hasBattery || !seen || sim.pct == null || sim.pct === -1, "plug:dock": !hasBattery,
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
    panel.querySelector("output")!.textContent = !hasBattery || sim.pct === -1 ? "tidak ada" : sim.pct == null ? "?" : `${sim.pct}%`;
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
    } else if (k === "pop") sample(v);
    else if (k === "reset") {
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
    if (b?.dataset.i) go(Number(b.dataset.i));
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
  // the mock loads behind a top-level await, so the page may already be parsed
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", mount);
  else mount();
  return { sample };
}
