// What the connected mouse can do: its driver's caps and the limits of this connection.
import { app } from "./state";
import { type Caps, DPI_MIN, DPI_STEP, RATES_HZ } from "./types";

// limits come from the mouse's driver (dev.caps); the Spirit values are only the fallback before any mouse was seen
export const caps = (): Caps | null => app.dev?.caps ?? null;

export const rates = () => caps()?.rates_hz ?? RATES_HZ;

/** Limits the driver read for this connection; they win over the static caps. */
export const limits = () => app.dev?.limits ?? null;

const limRanges = () => (limits()?.dpi_ranges?.length ? limits()!.dpi_ranges! : null);
export const dpiMin = () => limRanges()?.[0].min ?? caps()?.dpi_min ?? DPI_MIN;
const dpiStep = () => caps()?.dpi_step ?? DPI_STEP;

// firmware: a driver sends max_dpi 0 and an empty model for "unknown", so || and not ??
export const maxDpi = () => {
  const lr = limRanges();
  return lr ? lr[lr.length - 1].max : app.dev?.firmware?.max_dpi || caps()?.dpi_max || 12000;
};

/** A polling rate this connection takes (e.g. over the cable some mice stay at 1000 Hz). */
export const rateOk = (hz: number) => limits()?.rates_hz == null || limits()!.rates_hz!.includes(hz);

/** Why a grey polling rate can't be picked now, and what to do about it. */
export const rateWhy = (hz: number) =>
  limits()?.rates_need_dongle?.includes(hz) ? (hz > 4000 ? "Colokkan dongle 8K dulu untuk memakai ini" : "Colokkan dongle 4K atau 8K dulu untuk memakai ini")
  : app.dev?.cable && hz > Math.max(0, ...(limits()?.rates_hz ?? [])) ? "Tidak bisa lewat kabel: pakai dongle 2.4 GHz"
  : "Tidak tersedia di koneksi ini";

/** Fixed debounce values for this mouse: the per-mouse list wins (ATK models without 0). */
export const debOpts = () => limits()?.debounce_opts ?? caps()?.debounce_opts ?? [];

/** A long list (Thermaltake Iris: 8..32 ms, Rapoo: 10..16 then every 2 up to 32) is a slider, not cramped buttons:
 *  its [min, max, step]; a value between two listed ones snaps to the nearest (debSnap). */
export const debSteps = (): [number, number, number] | null => {
  const o = debOpts();
  if (o.length <= 8) return null;
  const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);
  const step = o.slice(1).reduce((g, v, i) => gcd(g, v - o[i]), 0);
  return step > 0 ? [o[0], o[o.length - 1], step] : null;
};

export const debSnap = (v: number) => {
  const o = debOpts();
  return o.length ? o.reduce((a, b) => (Math.abs(b - v) < Math.abs(a - v) ? b : a)) : v;
};

/** DPI ranges of this mouse; one range from dpi_min to the max when the driver has no per-range steps. */
const dpiRanges = () => {
  const r = limRanges() ?? caps()?.dpi_ranges;
  return r?.length ? r : [{ min: dpiMin(), max: maxDpi(), step: dpiStep() }];
};

/** Step at this DPI (the range it falls in, or the nearest one). */
const stepAt = (d: number) => {
  const rs = dpiRanges();
  return (rs.find((r) => d <= r.max) ?? rs[rs.length - 1]).step;
};

/** DPI 0 = the driver could not read that stage (KEEP): shown as "?" and sent back as it is, like stage/rate 0. */
export const dpiText = (d: number | undefined) => (d && d > 0 ? String(d) : "?");

/** Debounce 255 = the driver could not read it (0 ms is a real value): "?", sent back as it is. */
export const DEB_KEEP = 255;

export const debText = (ms: number) => (ms === DEB_KEEP ? "?" : String(ms));
/** A stage the user must fix before Apply: invalid AND not the value the mouse already holds
 * (Synapse / G Hub can leave an off-step DPI; drivers only check stages that changed). */
export const dpiBad = (d: number, i: number) => !dpiValid(d) && d !== app.dev?.settings?.dpi[i];
export const clampDpi = (d: number) => Math.min(maxDpi(), Math.max(dpiMin(), Number.isFinite(d) ? d : dpiMin()));

export function dpiValid(d: number) {
  if (!Number.isInteger(d) || d > maxDpi()) return false;
  return dpiRanges().some((r) => d >= r.min && d <= r.max && (d - r.min) % r.step === 0);
}

/** Next valid DPI up or down from d, crossing into the next range at a boundary (arrow keys in the DPI box). */
export function stepDpi(d: number, dir: 1 | -1) {
  const v = snapDpi(d);
  if (v !== d) return v;
  const next = snapDpi(d + dir * stepAt(dir > 0 ? d : d - 1));
  if (next !== d) return next;
  // at the top of a range: the next range starts at its own min
  const rs = dpiRanges();
  const r = dir > 0 ? rs.find((x) => x.min > d) : [...rs].reverse().find((x) => x.max < d);
  return r ? snapDpi(dir > 0 ? r.min : r.max) : d;
}

/** Nearest valid DPI: into the closest range, rounded to that range's step. */
export function snapDpi(d: number) {
  if (!Number.isFinite(d)) return dpiMin();
  const rs = dpiRanges();
  let best = rs[0].min;
  for (const r of rs) {
    const hi = Math.min(r.max, maxDpi());
    if (hi < r.min) continue;
    const k = Math.min(Math.floor((hi - r.min) / r.step), Math.max(0, Math.round((d - r.min) / r.step)));
    const v = r.min + k * r.step; // stays on the range's own grid, never above the firmware's max
    if (Math.abs(v - d) < Math.abs(best - d)) best = v;
  }
  return best;
}

export const MARKS = ["default_stage", "shift_stage"];

/** caps.stages_on_save: DPI stages kept in the mouse's memory. They are edited here, but only "Simpan permanen" writes them. */
export const stagesOnSave = () => !!caps()?.stages_on_save && !caps()?.read_only;

/** caps.rate_on_save: so does the polling rate. */
export const rateOnSave = () => stagesOnSave() && !!caps()?.rate_on_save;

/** caps.buttons_on_save: buttons, G-Shift and the profile name work the same way. */
export const buttonsOnSave = () => !!caps()?.buttons_on_save && !caps()?.read_only && !!app.dev?.stored;

/** The user may set this mouse to so many DPI stages. */
export const takesStages = (n: number) => !!caps()?.stages_editable && n >= 1 && n <= (caps()?.max_stages ?? 0);

/** Saved on another mouse model (shown as a note; Rust keeps this mouse's extras and buttons). */
export const otherMouse = (driver?: string) => !!caps() && (driver || "spirit") !== caps()!.id;
