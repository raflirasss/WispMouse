// An edit that is open while the mouse changes by itself (its own buttons, another app, switched off and on): what the
// user changed stays, everything else follows the mouse. Without this, saving would write old values back.
// The settings rule is the same as `rebase` in src-tauri/src/device/commands.rs.
import { sameButton } from "../buttons/actions";
import type { Button, Light, Settings } from "./types";

const pick = <T>(edited: T, from: T, now: T): T => (edited === from ? now : edited);

export function rebaseSettings(d: Settings, from: Settings, now: Settings): Settings {
  const extras = { ...now.extras };
  for (const [k, v] of Object.entries(d.extras ?? {})) if (from.extras?.[k] !== v) extras[k] = v;
  const dpi_count = pick(d.dpi_count, from.dpi_count, now.dpi_count);
  return {
    ...now,
    rate_idx: pick(d.rate_idx, from.rate_idx, now.rate_idx),
    dpi_count,
    active_stage: Math.min(pick(d.active_stage, from.active_stage, now.active_stage), dpi_count),
    dpi: now.dpi.map((v, i) => pick(d.dpi[i], from.dpi[i], v)),
    scroll_reversed: pick(d.scroll_reversed, from.scroll_reversed, now.scroll_reversed),
    debounce_ms: pick(d.debounce_ms, from.debounce_ms, now.debounce_ms),
    ...(now.extras || d.extras ? { extras } : {}),
  };
}

export const rebaseButtons = (d: Button[], from: Button[], now: Button[]): Button[] => now.map((b, i) => (sameButton(d[i], from[i]) ? b : d[i]));

export const rebaseLight = (d: Light, from: Light, now: Light): Light => ({
  colors: now.colors.map((c, i) => pick(d.colors[i] ?? null, from.colors[i] ?? null, c)),
  effect: pick(d.effect, from.effect, now.effect),
  brightness: pick(d.brightness, from.brightness, now.brightness),
  speed: pick(d.speed, from.speed, now.speed),
});
