import type { BatteryInfo } from "../core/types";
import { numLocale } from "../i18n";

export function hoursText(h: number): string {
  if (h >= 48) return `± ${Math.round(h / 24)} hari`;
  if (h >= 1) return `± ${Math.round(h)} jam`;
  return "< 1 jam";
}

const DAY = 24 * 3600;

/** What the estimate needs (keep in step with history.rs estimate_hours): this much use and this much drop since the last charge. */
const NEED_MIN = 60;
const NEED_DROP = 3;

/**
 * Status of the time-left estimate while it is still being worked out: a short line, when it will be ready
 * (from the time still needed and, once the level moves, the drain so far) and the details for the info box.
 */
export function calibText(c: BatteryInfo["calib"]): { line: string; tip: string } | null {
  if (!c) return null;
  const minLeft = Math.max(0, NEED_MIN - c.used_min);
  // minutes until the 3% drop at the drain seen so far (unknown until the level has moved at all)
  const dropLeft = c.drop >= NEED_DROP ? 0 : c.drop > 0 && c.used_min > 0 ? ((NEED_DROP - c.drop) * c.used_min) / c.drop : null;
  const tip = `Perkiraan butuh 1 jam pemakaian dan baterai turun 3% sejak terakhir dicas. Sejauh ini: ${c.used_min} menit, turun ${c.drop}%.`;
  if (dropLeft == null) return { line: "menghitung perkiraan · menunggu baterai turun 3%", tip };
  const m = Math.max(minLeft, dropLeft, 1);
  const t = m < 60 ? `${Math.ceil(m / 5) * 5} menit` : `${Math.round(m / 60)} jam`;
  return { line: `menghitung perkiraan · siap ±${t}`, tip };
}
const GAP = 15 * 60; // longer gaps (PC off / app closed) break the line

export function agoText(t: number): string {
  const s = Date.now() / 1000 - t;
  if (s < 3600) return "baru saja";
  if (s < DAY) return `${Math.round(s / 3600)} jam lalu`;
  return `${Math.round(s / DAY)} hari lalu`;
}

/**
 * When the level reaches the low-battery level at the average daily drain (gaps included, so nights count):
 * "today evening", "tomorrow morning", "Thu afternoon" or "± 9 days". Null until there is a day of data.
 */
export function chargeBy(samples: BatteryInfo["samples"], pct: number, low: number): { label: string; when: string; sub: string } | null {
  const en = numLocale() === "en-US";
  const label = en ? "Charge by" : "Perlu dicas";
  if (pct <= low) return { label, when: en ? "now" : "sekarang", sub: en ? `already at or below ${low}%` : `sudah di ${low}% atau kurang` };
  const perDay = batteryStats(samples.filter((v) => v.t >= Date.now() / 1000 - 7 * DAY)).perDay;
  if (!perDay || perDay <= 0) return null;
  const days = (pct - low) / perDay;
  const sub = en ? `when it reaches ${low}% · at your usual use` : `saat sampai ${low}% · dari pemakaian biasanya`;
  if (days > 6) return { label, when: `± ${Math.round(days)} ${en ? "days" : "hari"}`, sub };
  const at = new Date(Date.now() + days * DAY * 1000);
  const h = at.getHours();
  const part = en
    ? h < 4 ? "night" : h < 11 ? "morning" : h < 15 ? "midday" : h < 18 ? "afternoon" : "evening"
    : h < 4 ? "malam" : h < 11 ? "pagi" : h < 15 ? "siang" : h < 18 ? "sore" : "malam";
  // 00:00-03:59 belongs to the night that started the evening before: name that evening's day,
  // so 02:00 after a 21:00 check reads "tonight", not "tomorrow night" (~20 h too late)
  const night = new Date(at);
  if (h < 4) night.setDate(night.getDate() - 1);
  const dayDiff = Math.round((night.setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / (DAY * 1000));
  if (h < 4 && dayDiff <= 0) return { label, when: en ? "Tonight" : "Nanti malam", sub };
  const day = dayDiff === 0 ? (en ? "today" : "hari ini") : dayDiff === 1 ? (en ? "tomorrow" : "besok") : night.toLocaleDateString(numLocale(), { weekday: "long" });
  return { label, when: en ? `${day} ${part}`.replace(/^./, (c) => c.toUpperCase()) : `${day} ${part}`.replace(/^./, (c) => c.toUpperCase()), sub };
}

/** A rise of at least this much across a gap (laptop off / app closed) means it was charged meanwhile. */
const UNSEEN_CHARGE = 10;

/**
 * Summary of the recorded samples: average use per day, charge sessions, last charge.
 * Gaps count too: a drop across a gap is use while the app was not running (overnight drain included),
 * a big rise across a gap is a charge the app did not see (e.g. on the dock with the laptop off).
 */
export function batteryStats(s: BatteryInfo["samples"]) {
  let drop = 0;
  let charges = 0;
  let lastCharge: number | null = null;
  for (let i = 0; i < s.length; i++) {
    const cur = s[i];
    const prev = s[i - 1];
    if (cur.c) lastCharge = cur.t;
    if (!prev) {
      if (cur.c) charges++;
      continue;
    }
    const joined = cur.t - prev.t <= GAP;
    if (cur.c && !(joined && prev.c)) charges++;
    if (prev.p == null || cur.p == null || prev.c || cur.c) continue;
    if (cur.p < prev.p) drop += prev.p - cur.p;
    else if (!joined && cur.p - prev.p >= UNSEEN_CHARGE) {
      charges++;
      lastCharge = cur.t; // charged somewhere in the gap; the end of the gap is the best guess
    }
  }
  const secs = s.length > 1 ? s[s.length - 1].t - s[0].t : 0;
  // per day once there is a day of data; per hour for the short ranges (at least an hour of data)
  return { perDay: secs >= DAY ? drop / (secs / DAY) : null, perHour: secs >= 3600 ? drop / (secs / 3600) : null, charges, lastCharge };
}

/**
 * Battery line over the chosen range; charging periods are shaded. Only the lines stretch with the window:
 * the labels and the dot are HTML over them, placed by percentage, so they keep their shape at any width.
 */
export function renderBattery(el: HTMLElement, info: BatteryInfo, spanSecs = 7 * DAY) {
  const W = 1000; // both sides of the plot in its own units, whatever its size on screen
  const now = Date.now() / 1000;
  const t0 = now - spanSecs;
  const x = (t: number) => ((t - t0) / (now - t0)) * W;
  const y = (p: number) => (1 - p / 100) * W;
  const left = (t: number) => `left:${(x(t) / W) * 100}%`;
  const top = (p: number) => `top:${100 - p}%`;

  const s = info.samples.filter((v) => v.t >= t0);
  if (!s.length) {
    el.innerHTML = `<p class="empty">Belum ada data. Riwayat terisi otomatis selama app berjalan.</p>`;
    return;
  }

  const bands = chargingTimes(s).map(([from, to]) => `<rect class="band" x="${x(from)}" y="0" width="${Math.max(2, x(to) - x(from))}" height="${W}"/>`);
  const levels = [0, 20, 50, 100];
  const last = [...s].reverse().find((v) => v.p != null);

  el.innerHTML = `<div class="plot">
    <svg viewBox="0 0 ${W} ${W}" preserveAspectRatio="none" role="img" aria-label="Riwayat baterai">
      ${bands.join("")}
      ${levels.map((p) => `<line class="grid" x1="0" x2="${W}" y1="${y(p)}" y2="${y(p)}"/>`).join("")}
      ${levelLines(s, x, y).map((d) => `<path class="line" d="${d}"/>`).join("")}
    </svg>
    ${levels.map((p) => `<span class="ax level" style="${top(p)}">${p}</span>`).join("")}
    ${timeTicks(now, spanSecs).map(({ t, label }) => `<span class="ax time" style="${left(t)}">${label}</span>`).join("")}
    ${last ? `<i class="dot" style="${left(last.t)};${top(last.p!)}"></i>` : ""}
  </div>`;
}

/** When the battery was charging: [start, end] of each time. */
function chargingTimes(s: BatteryInfo["samples"]): [number, number][] {
  const times: [number, number][] = [];
  for (let i = 0; i < s.length; i++) {
    if (!s[i].c) continue;
    const start = s[i].t;
    while (i + 1 < s.length && s[i + 1].c && s[i + 1].t - s[i].t <= GAP) i++;
    const end = i + 1 < s.length && s[i + 1].t - s[i].t <= GAP ? s[i + 1].t : s[i].t + 600;
    times.push([start, end]);
  }
  return times;
}

/** The level as lines, split at gaps and while it is unknown. */
function levelLines(s: BatteryInfo["samples"], x: (t: number) => number, y: (p: number) => number): string[] {
  const paths: string[] = [];
  let d = "";
  for (let i = 0; i < s.length; i++) {
    const p = s[i].p;
    const broken = i > 0 && s[i].t - s[i - 1].t > GAP;
    if (p == null || broken) {
      if (d) paths.push(d);
      d = "";
    }
    if (p != null) d += `${d ? "L" : "M"}${x(s[i].t).toFixed(1)},${y(p).toFixed(1)}`;
  }
  if (d) paths.push(d);
  return paths;
}

/** Labels under the graph: hours for the short ranges, weekdays for 7 days, day numbers for 30 days. */
function timeTicks(now: number, spanSecs: number) {
  const t0 = now - spanSecs;
  const hour = 3600;
  const ticks: { t: number; label: string }[] = [];
  if (spanSecs <= DAY) {
    const step = spanSecs <= 6 * hour ? hour : 4 * hour;
    for (let t = Math.ceil(t0 / step) * step; t <= now; t += step) {
      ticks.push({ t, label: `${String(new Date(t * 1000).getHours()).padStart(2, "0")}:00` });
    }
  } else {
    const n = Math.round(spanSecs / DAY);
    for (let i = 0; i < n; i++) {
      const t = now - (n - 1 - i) * DAY;
      const d = new Date(t * 1000);
      if (n <= 7) ticks.push({ t, label: d.toLocaleDateString(numLocale(), { weekday: "short" }) });
      else if (i % 5 === 4 || i === n - 1) ticks.push({ t, label: `${d.getDate()}/${d.getMonth() + 1}` });
    }
  }
  return ticks;
}
