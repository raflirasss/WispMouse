// "DEV MOUSE" of the browser preview: a made-up mouse with every feature Wispmouse has, to check the whole app at once.
// Only mock.ts imports this file (dev only, never in a build). Sensor settings and button actions are collected from all
// drivers in mock-caps.json, so what a new driver brings shows up here by itself.
// Not on it: what only exists as a mode of its own (G-Shift and the profile memory: button "Onboard+" of the dev panel).
import type { Caps, Extra, Settings } from "../core/types";

type Row = { caps: Caps; sample_settings: Settings | null; model?: string | null };
export const DEV_MOUSE = "dev-mouse";

export function devMouse(rows: Row[]): Row {
  // every setting once (by key and by name), the ones most mice have first
  const found = new Map<string, { x: Extra; n: number; value: number }>();
  for (const { caps, sample_settings: s } of rows)
    for (const x of caps.extras ?? []) {
      const had = found.get(x.key) ?? [...found.values()].find((f) => f.x.label === x.label);
      if (had) had.n++;
      else found.set(x.key, { x, n: 1, value: s?.extras?.[x.key] ?? x.options[0]?.[0] ?? (x.kind?.type === "slider" ? x.kind.min : 0) });
    }
  const extras = [...found.values()].sort((a, b) => b.n - a.n);

  // every button action once: one name per code and one code per name
  const actions: NonNullable<Caps["button_actions"]> = [];
  const taken = new Set<string>();
  for (const a of rows.flatMap((r) => r.caps.button_actions ?? [])) {
    if (taken.has(a.label) || taken.has(a.code.join())) continue;
    actions.push(a);
    taken.add(a.label).add(a.code.join());
  }
  // groups in one piece, in the order they first appear
  const groups = [...new Set(actions.map((a) => a.group))];
  actions.sort((a, b) => groups.indexOf(a.group) - groups.indexOf(b.group));

  const effects = [...new Set(["Mati", "Menyala", "Bernapas", ...rows.flatMap((r) => r.caps.lighting?.effects.map(([, l]) => l) ?? [])])].map((l, i): [number, string] => [i, l]);
  const caps: Caps = {
    id: DEV_MOUSE, name: "DEV MOUSE", models: ["DEV MOUSE"], verified: true, settings: true, official_app: null,
    dpi_min: 50, dpi_max: 42000, dpi_step: 50, dpi_ranges: [{ min: 50, max: 10000, step: 10 }, { min: 10050, max: 42000, step: 50 }],
    max_stages: 8, stages_editable: true, rates_hz: [125, 250, 500, 1000, 2000, 4000, 8000],
    debounce_max: 20, scroll_reverse: true, battery: true, reset: true, profiles: 8, save_permanent: true,
    extras: extras.map((e) => e.x),
    buttons: true, remappable: [0, 1, 2, 3, 4, 5, 6, 7], button_actions: actions, combo_max_keys: 4,
    macros: true, onboard_autoclick: true, macro_slots: 10, macro_min_events: 1, macro_max_events: 200, macro_max_delay: 65535, macro_modes: [0, 2, 3, 4], macro_max_count: 255, macro_readable: true,
    lighting: { stage_colors: true, effects, brightness: [1, 10], speed: [1, 5] },
  };
  const sample_settings: Settings = {
    rate_idx: 4, dpi_count: 8, active_stage: 3, dpi: [400, 800, 1600, 3200, 6400, 12000, 26000, 42000], scroll_reversed: false, debounce_ms: 8,
    extras: Object.fromEntries(extras.map((e) => [e.x.key, e.value])),
  };
  return { caps, sample_settings };
}
