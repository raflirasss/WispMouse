// Usage counters from the Rust side (Statistik > Pemakaian) and a double-click (chatter) test (Alat > Tes klik).
import { numLocale } from "../i18n"; // numbers follow the chosen language
import type { Usage } from "../core/types";

const fmt = (n: number) => n.toLocaleString(numLocale());
const dist = (m: number) => (m >= 1000 ? `${(m / 1000).toLocaleString(numLocale(), { maximumFractionDigits: 2 })} km` : `${Math.round(m)} m`);
type Counts = { left: number; right: number; middle: number; side: number; meters: number };
const clicks = (d: Counts) => d.left + d.right + d.middle + d.side;
const tile = (label: string, value: string, sub = "") => `<div class="tile"><span>${label}</span><b>${value}</b><small>${sub}</small></div>`;

function localDate(t: Date) {
  return `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, "0")}-${String(t.getDate()).padStart(2, "0")}`;
}

/** The ranges of the filter on the Stats and Battery tabs (one choice per tab, remembered in the window settings). */
export const RANGES = ["5h", "24h", "7d", "30d"] as const;
export type Range = (typeof RANGES)[number];
export const RANGE_SECS: Record<Range, number> = { "5h": 5 * 3600, "24h": 24 * 3600, "7d": 7 * 86400, "30d": 30 * 86400 };
export const rangeLabel: Record<Range, string> = { "5h": "5 jam", "24h": "24 jam", "7d": "7 hari", "30d": "30 hari" };

/** Segmented filter buttons; `data-range` carries the value, `data-for` which tab it belongs to. */
export const rangeSeg = (target: string, cur: string) =>
  RANGES.map((r) => `<button data-range="${r}" data-for="${target}" class="${r === cur ? "on" : ""}">${rangeLabel[r]}</button>`).join("");

const hh = (h: number) => `${String(new Date(h * 3600_000).getHours()).padStart(2, "0")}:00`;
const empty: Counts = { left: 0, right: 0, middle: 0, side: 0, meters: 0 };

/** Buckets of the chosen range: hours for 5 h / 24 h, days for 7 / 30 days (including empty ones). */
function buckets(u: Usage, range: Range, back = 0): { label: string; tick: boolean; full: string; c: Counts }[] {
  // back = 1: the same-length period right before (for the "vs previous" badge)
  if (range === "5h" || range === "24h") {
    const n = range === "5h" ? 5 : 24;
    const byH = new Map(u.hours.map((h) => [h.h, h]));
    const now = Math.floor(Date.now() / 3600_000);
    return Array.from({ length: n }, (_, i) => {
      const h = now - (n - 1 - i) - back * n;
      return { label: hh(h), tick: n === 5 || i % 4 === 3 || i === n - 1, full: hh(h), c: byH.get(h) ?? empty };
    });
  }
  const n = range === "7d" ? 7 : 30;
  const byD = new Map(u.days.map((d) => [d.date, d]));
  return Array.from({ length: n }, (_, i) => {
    const t = new Date(Date.now() - (n - 1 - i + back * n) * 86400_000);
    const day = t.toLocaleDateString(numLocale(), { weekday: "short" });
    const full = `${day} ${t.getDate()}/${t.getMonth() + 1}`;
    return { label: n === 7 ? day : String(t.getDate()), tick: n === 7 || i % 5 === 4 || i === n - 1, full, c: byD.get(localDate(t)) ?? empty };
  });
}

export function renderUsage(tiles: HTMLElement, chart: HTMLElement, u: Usage, enabled: boolean, range: Range) {
  if (!enabled && !u.days.length && !u.hours.length) {
    tiles.innerHTML = "";
    chart.innerHTML = `<p class="empty">Penghitung mati. Nyalakan "Hitung klik &amp; jarak" di Pengaturan.</p>`;
    return;
  }
  const b = buckets(u, range);
  const sum = (f: (c: Counts) => number) => b.reduce((a, x) => a + f(x.c), 0);
  const total = sum(clicks);
  const perHour = range === "5h" || range === "24h";
  const busiest = b.reduce((m, x) => (clicks(x.c) > clicks(m.c) ? x : m), b[0]);
  const prev = buckets(u, range, 1);
  const prevSum = (f: (c: Counts) => number) => prev.reduce((a, x) => a + f(x.c), 0);
  // ▲ / ▼ against the period before; the info box tells the number it is compared with
  const delta = (cur: number, before: number, shown: string) => {
    if (!before || !cur) return "";
    const p = Math.round(((cur - before) / before) * 100);
    const cls = p > 0 ? "up" : p < 0 ? "down" : "";
    return ` <em class="delta ${cls}" data-tip="${rangeLabel[range]} sebelumnya: ${shown}">${p > 0 ? "▲" : p < 0 ? "▼" : "="} ${Math.abs(p)}%</em>`;
  };
  const meters = sum((c) => c.meters);
  tiles.innerHTML =
    tile("Klik", fmt(total) + delta(total, prevSum(clicks), fmt(prevSum(clicks))), `kiri ${fmt(sum((c) => c.left))} · kanan ${fmt(sum((c) => c.right))}`) +
    tile("Jarak", dist(meters) + delta(meters, prevSum((c) => c.meters), dist(prevSum((c) => c.meters))), enabled ? "gerakan mouse di meja" : "penghitung sedang mati") +
    tile("Rata-rata", fmt(Math.round(total / b.length)), perHour ? "klik per jam" : "klik per hari") +
    tile("Paling sibuk", clicks(busiest.c) ? busiest.full : "–", clicks(busiest.c) ? `${fmt(clicks(busiest.c))} klik` : "");

  const max = Math.max(1, ...b.map((x) => clicks(x.c)));
  chart.innerHTML =
    `<div class="cols" style="--n:${b.length}">` +
    b
      .map((x) => {
        const c = clicks(x.c);
        const h = c ? Math.max(3, (c / max) * 100) : 0;
        // the info box belongs to the bar itself, not the empty space above it; empty hours / days get none
        const tip = c ? ` data-tip="${x.full}: ${fmt(c)} klik · ${dist(x.c.meters)}"` : "";
        return `<div class="col${x === busiest && c ? " top" : ""}"><i style="height:${h}%"${tip}></i><span>${x.tick ? x.label : ""}</span></div>`;
      })
      .join("") +
    `</div>`;
}

// ---------------------------------------------------------------- double-click test

/** Two presses of the same button closer than this are almost certainly switch chatter, not a person. */
const CHATTER_MS = 80;
const NAMES = () => // button names follow the language
 (numLocale() === "en-US" ? ["left", "middle", "right"] : ["kiri", "tengah", "kanan"]);

/** Finished tests (20+ clicks), newest last, kept on this PC: shows whether a switch starts to chatter over time. */
const HIST_KEY = "spirit-tests";
const HIST_MAX = 12;
type TestRun = { t: number; presses: number; chatter: number; fastest: number | null };
let runId = 0; // this test's entry in the history (0 = not saved yet)

function loadHist(): TestRun[] {
  try {
    return JSON.parse(localStorage.getItem(HIST_KEY) || "[]");
  } catch {
    return [];
  }
}

function saveRun() {
  const list = loadHist().filter((r) => r.t !== runId);
  runId ||= Date.now();
  list.push({ t: runId, presses, chatter: chatter.length, fastest: Number.isFinite(fastest) ? fastest : null });
  localStorage.setItem(HIST_KEY, JSON.stringify(list.slice(-HIST_MAX)));
}

function renderHist() {
  const el = document.getElementById("test-hist");
  if (!el) return;
  const list = loadHist();
  if (!list.length) return void (el.innerHTML = "");
  const day = (t: number) => new Date(t).toLocaleDateString(numLocale(), { day: "numeric", month: "short" });
  const rows = list
    .slice(-5)
    .reverse()
    .map((r) => `<li class="${r.chatter ? "warn" : "ok"}"><span>${day(r.t)}</span><b>${r.chatter ? `${fmt(r.chatter)} klik ganda` : "aman"}</b><small>${fmt(r.presses)} klik</small></li>`)
    .join("");
  // a switch that was clean before and chatters now is wearing out
  const last = list[list.length - 1];
  const cleanBefore = list.slice(0, -1).some((r) => !r.chatter);
  const trend = last.chatter && cleanBefore ? `<p class="trend">Dulu aman, sekarang ada klik ganda: switch mungkin mulai aus.</p>` : "";
  el.innerHTML = `<h3>Riwayat tes</h3><ul>${rows}</ul>${trend}`;
}

let presses = 0;
let chatter: { button: number; ms: number }[] = [];
let fastest = Infinity;
/** The connected mouse has a debounce setting in Wispmouse (the advice points at it only then). */
let debounceAdvice = true;
let rerender = () => {};
export function setDebounceAdvice(on: boolean) {
  if (on === debounceAdvice) return;
  debounceAdvice = on;
  rerender(); // a verdict already on screen follows the mouse that is connected now
}
const last: Record<number, number> = {};

export function initTester(pad: HTMLElement, tiles: HTMLElement, verdict: HTMLElement) {
  rerender = () => show();
  const show = () => {
    tiles.innerHTML =
      tile("Klik", fmt(presses)) +
      tile("Klik ganda < 80 ms", fmt(chatter.length), chatter.length ? chatter.slice(-3).map((c) => `${NAMES()[c.button]} ${c.ms} ms`).join(" · ") : "") +
      tile("Jeda tercepat", Number.isFinite(fastest) ? `${fastest} ms` : "–", "antara dua klik tombol yang sama");
    if (presses < 20) verdict.textContent = `Klik minimal 20 kali dulu (${presses}/20). Klik biasa atau double-click seperti di Windows.`;
    else if (!chatter.length) verdict.textContent = debounceAdvice ? "Aman: tidak ada klik ganda yang tidak wajar. Debounce sekarang sudah cukup." : "Aman: tidak ada klik ganda yang tidak wajar.";
    else if (debounceAdvice) verdict.textContent = `Terdeteksi ${chatter.length} klik ganda sangat cepat (switch "chattering"). Naikkan debounce 2–4 ms di tab Mouse, lalu tes lagi.`;
    else verdict.textContent = `Terdeteksi ${chatter.length} klik ganda sangat cepat (switch "chattering"). Debounce mouse ini belum bisa diatur dari Wispmouse; kalau terus terjadi, switch-nya perlu dibersihkan atau diganti.`;
    verdict.dataset.kind = presses < 20 ? "" : chatter.length ? "warn" : "ok";
    if (presses >= 20) saveRun(); // the same test keeps updating its one entry
    renderHist();
  };
  pad.addEventListener("pointerdown", (e) => {
    if (e.button > 2) return;
    e.preventDefault();
    presses++;
    const t = e.timeStamp;
    if (last[e.button] != null) {
      const ms = Math.round(t - last[e.button]);
      fastest = Math.min(fastest, ms);
      if (ms < CHATTER_MS) chatter.push({ button: e.button, ms });
    }
    last[e.button] = t;
    pad.classList.remove("hit");
    void pad.offsetWidth;
    pad.classList.add("hit");
    show();
  });
  pad.addEventListener("contextmenu", (e) => e.preventDefault());
  pad.addEventListener("mousedown", (e) => e.button === 1 && e.preventDefault()); // no autoscroll on middle click
  return () => {
    runId = 0; // "Test again" starts a new entry
    presses = 0;
    chatter = [];
    fastest = Infinity;
    for (const k of Object.keys(last)) delete last[Number(k)];
    show();
  };
}
