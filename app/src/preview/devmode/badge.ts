// The AUTO badge of the autoclicker, drawn like Rust's indicator.rs.
import type { Prefs } from "../../core/types";
import { ctl } from "./mice";
import { en } from "./popup";
import { esc } from "../../core/dom";
import { osdColors } from "./text";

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

let badge: HTMLElement | null = null;
let badgeT = 0;
let since = 0;
let vkName = (vk: number) => `Key ${vk}`;
const BADGE_EN: Record<string, string> = { contoh: "sample", ditahan: "held down", lepas: "release", tiap: "every", "Mulai dalam": "Starts in", klik: "clicks", dtk: "s", "Klik kiri": "Left button", "Klik kanan": "Right button", "Klik tengah": "Middle button" };
/** `sample`: for a moment, to see where it goes; else for as long as the autoclicker runs. */
export function acBadge(sample = false) {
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
  const look = osdColors();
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

export function initBadge() {
  import("../../pages/autoclick").then((m) => (vkName = m.vkName)); // later: the app itself waits for the mock
}
