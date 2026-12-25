// The popups of the real app, played in the preview: the messages of Rust's watch/, drawn like osd/.
import type { DevState } from "../../core/types";
import { ctl } from "./mice";
import { esc } from "../../core/dom";
import { osdColors } from "./text";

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
export const en = () => document.documentElement.lang === "en";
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
export function observe(a: DevState, b: DevState): Msg | null {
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
export function popup(m: Msg, force = false) {
  const p = ctl.prefs();
  const on = { full: p.notify_full, warn: p.notify_low, charge: p.osd_charge, uncharge: p.osd_charge, link: p.osd_link, unlink: p.osd_link, dpi: p.osd, info: p.osd }[m.kind];
  if (!on && !force) return;
  const c = { bg: "#1c1e21", edge: "#34373d", dim: "#464a50", muted: "#8b8e94", text: "#ececE6", accent: "#bef264", red: "#f87171", cyan: "#7dd3fc", ...osdColors() };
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

/** Another mouse is in use now: its battery is not news (Observer::switched). */
export function batteryKnown(d: DevState) {
  const p = ctl.prefs();
  const pct = d.battery?.percent ?? null;
  warned = pct == null || charging(d) ? 0 : Math.min(...p.low_at.filter((x) => x > 0 && pct <= x), 101) % 101;
  fullShown = charging(d) && pct != null && pct >= p.full_at;
}

/** The "Try" buttons of Settings (preview_popup). */
export function sample(kind: string) {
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
