// Setups saved earlier (presets, history): do they fit this mouse, and how they read.
import { sameButton, unreadable } from "../buttons/actions";
import { caps, DEB_KEEP, debOpts, debText, dpiText, dpiValid, otherMouse, rateOk, rates, takesStages } from "./limits";
import { app } from "./state";
import { numLocale } from "../i18n";
import type { Preset, Settings, Snap } from "./types";

/** Why stored settings (preset, history) cannot go to the connected mouse; null = they fit.
 * Same rules as driver::check_settings: the stage count must match, values inside this mouse's limits. */
// Mirror of Rust watch/fit.rs fit_issue (tray presets, app rules and undo use that one): keep both in step.
export function fitIssue(p: Stored): string | null {
  const { settings: s, driver } = p;
  const cur = app.dev?.settings;
  const c = caps();
  if (!cur || !c) return null;
  if (c.read_only) return "mouse ini hanya bisa dibaca"; // presets and undo: the driver refuses every write
  // 0 (DPI, rate, stage) / 255 (debounce) = "unknown, leave as is": fine on the same model; from another model only
  // when this mouse is unknown in that slot too
  const other = otherMouse(driver);
  // caps.dpi_readonly: the mouse keeps its own DPI and stage count (watch::fit_to_mouse), so only the active stage counts
  // a one-DPI Logitech preset that also switches to "Dari PC" keeps its own DPI (to_pc in watch/fit.rs)
  const toPc = driver === "logitech" && !other && !!c.dpi_readonly && s.dpi_count === 1 && s.dpi[0] !== 0 && s.extras?.profile_mode === 2 && cur.extras?.profile_mode === 1;
  if (toPc) {
    if (s.dpi[0] !== cur.dpi[0] && !dpiValid(s.dpi[0])) return `DPI ${s.dpi[0]} tidak didukung mouse ini`;
  } else if (c.dpi_readonly) {
    if (s.active_stage > cur.dpi_count) return "stage aktifnya tidak ada di mouse ini";
  } else {
    // a multi-stage preset on a single-DPI mouse: its active stage's DPI goes into the one slot
    const single = cur.dpi_count === 1 && s.dpi_count !== 1 && !takesStages(s.dpi_count);
    if (s.dpi_count !== cur.dpi_count && !single && !takesStages(s.dpi_count)) return `dibuat untuk mouse dengan ${s.dpi_count} stage DPI, mouse ini ${cur.dpi_count}`;
    if (s.active_stage > s.dpi_count || (other && s.active_stage < 1 && cur.active_stage >= 1)) return "stage aktifnya tidak ada di mouse ini";
    const slots: [number, number][] = single
      ? s.active_stage < 1 ? [] : [[s.dpi[s.active_stage - 1], cur.dpi[0]]]
      : s.dpi.slice(0, s.dpi_count).map((d, i) => [d, cur.dpi[i]]);
    for (const [d, has] of slots) {
      if (d === 0 && other && has !== 0) return "ada DPI stage yang tidak terbaca di mouse asalnya";
      if (d !== 0 && d !== has && !dpiValid(d)) return `DPI ${d} tidak didukung mouse ini`;
    }
  }
  // a rate this mouse does not have is no problem, it keeps its own
  const hz = storedHz(p);
  if (c.rates_hz.length && ((!other && !p.own_rate && s.rate_idx > c.rates_hz.length) || (hz && c.rates_hz.includes(hz) && !rateOk(hz))))
    return "polling rate-nya tidak didukung mouse ini";
  if (c.debounce_max === 0) return null; // no debounce control on this mouse: the stored value is not used
  // from a model without debounce: this mouse keeps its own (unknown model: Rust decides and says why)
  if (other && fromMouse(driver)?.debounce !== true) return null;
  if (s.debounce_ms === DEB_KEEP) return null; // "keep what the mouse has", on any mouse (as fit_to_mouse)
  const opts = debOpts();
  if (s.debounce_ms !== cur.debounce_ms && (s.debounce_ms > c.debounce_max || (opts.length > 0 && !opts.includes(s.debounce_ms))))
    return `debounce ${s.debounce_ms} ms tidak didukung mouse ini`;
  return null;
}

type Stored = Pick<Preset, "settings" | "driver" | "rate_hz" | "own_rate">;

/** Polling rate of a stored setup; null = unknown. Never read another model's index in this mouse's list. */
export function storedHz(p: Stored): number | null {
  const here = otherMouse(p.driver) ? null : rates()[p.settings.rate_idx - 1];
  return (p.own_rate ? p.rate_hz ?? here : here ?? p.rate_hz) ?? null;
}

/** What the app knows of the model a setup was stored on (supported_mice). */
export const fromMouse = (driver?: string) => app.supported.find((m) => m.driver === (driver || "spirit"));

// 0 = the mouse is on a stage the window cannot show (e.g. stage 7 of 8): the driver keeps it as it is
export function stageText(s: Settings) {
  return s.active_stage >= 1 ? String(s.active_stage) : "?";
}

/** Which parts of stored settings mean something on the connected mouse (preset chips, history text). */
export function shownParts() {
  const c = caps();
  return {
    rates: !c || c.rates_hz.length > 0,
    stages: (app.dev?.settings?.dpi_count ?? 2) > 1,
    debounce: !c || c.debounce_max > 0,
    scroll: !c || c.scroll_reverse,
  };
}

export function snapText(s: Snap) {
  const st = s.settings;
  const has = shownParts();
  let text = [
    `${dpiText(st.dpi[st.active_stage - 1])} DPI`,
    has.rates ? `${storedHz(s) ?? "?"} Hz` : "",
    has.stages ? `stage ${stageText(st)}` : "",
    has.debounce ? `debounce ${debText(st.debounce_ms)} ms` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  if (app.dev?.buttons && !caps()?.buttons_on_save && !otherMouse(s.driver) && s.buttons.some((b, i) => !unreadable(b) && !sameButton(b, app.dev!.buttons![i]))) text += " · tombol beda";
  if (s.light && app.dev?.light && !caps()?.light_on_save && !otherMouse(s.driver) && JSON.stringify(s.light) !== JSON.stringify(app.dev.light)) text += " · lampu beda";
  return text;
}

/** Why a history entry can't go back on this mouse; each onboard profile keeps its own values. */
export const snapIssue = (s: Snap) =>
  fitIssue(s) ?? (s.profile && !otherMouse(s.driver) && s.profile !== app.dev?.profile ? `setting ini dari profil ${s.profile}, pindah ke profil itu dulu` : null);

export const timeText = (t: number) =>
  new Date(t * 1000).toLocaleString(numLocale(), { weekday: "short", hour: "2-digit", minute: "2-digit" });
