// "Lampu" tab: colour per DPI stage, effect, brightness and speed, with a live preview. Only for a mouse whose driver
// reports caps.lighting; what it can do (effects, ranges) comes from there and the current values from dev.light.
// A null value = the driver could not read it: shown as "?" and sent back as it is. Saved with apply_light, or into the
// mouse's memory with save_to_mouse (caps.light_on_save: only from the button and after a yes, never by itself).

import { $, esc } from "../core/dom";
import { rebaseLight } from "../core/rebase";
import type { DevState, Light } from "../core/types";
import { ask } from "../widgets/dialog";
import { paintRange } from "../widgets/sound";

const PALETTE = [
  "#ff3b30", "#ff9500", "#ffd60a", "#34c759", "#00c7be", "#64d2ff",
  "#0a84ff", "#5e5ce6", "#bf5af2", "#ff2d92", "#ffffff", "#8e8e93",
];

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  onDev: (d: DevState) => void;
  live: () => boolean;
  busy: () => boolean;
  /** "Simpan otomatis" is on */
  auto: () => boolean;
}
let deps: Deps;

let dev: DevState | null = null;
let draft: Light | null = null; // edits not sent yet; null = showing what the mouse has
let draftProfile: number | null = null; // onboard profile the draft was made on
let shown = 1; // the stage the preview shows (follows the mouse, or the row last clicked)
let owner = ""; // mouse + profile the draft belongs to
let failed = ""; // JSON of the draft the mouse refused: auto save does not retry it
let failMsg = "";
let held = false; // a profile switch is being confirmed: no auto save meanwhile
let autoT = 0;
let drawn = ""; // what the page shows now: a battery poll must not rebuild it under the pointer

const hexOk = (s: string) => /^#[0-9a-f]{6}$/i.test(s);
const lcaps = () => dev?.caps?.lighting ?? null;
const view = () => draft ?? dev?.light ?? null;
const onSave = () => !!dev?.caps?.light_on_save;
const auto = () => deps.auto() && !onSave();
const ready = () => deps.live() && !!dev?.light && !!lcaps();
const same = (a: Light | null | undefined, b: Light | null | undefined) =>
  !!a && !!b && a.effect === b.effect && a.brightness === b.brightness && a.speed === b.speed && a.colors.join() === b.colors.join();

export const lightDirty = () => !!draft && !same(draft, dev?.light);
export function holdLight(on: boolean) {
  held = on;
  renderLight();
}

type Kind = "off" | "breath" | "blink" | "rainbow" | "static" | "other";
/** What the preview should do for an effect (the mouse only gives a number and a label). */
function kindOf(label: string): Kind {
  const l = label.toLowerCase();
  if (/^(mati|off)\b/.test(l)) return "off";
  if (/napas|breath/.test(l)) return "breath";
  if (/kedip|blink|flash/.test(l)) return "blink";
  if (/pelangi|rainbow|neon|spectrum/.test(l)) return "rainbow";
  if (/statis|static|steady|tetap|menyala/.test(l)) return "static";
  return "other";
}
const effect = () => lcaps()?.effects.find(([w]) => w === view()?.effect) ?? null;

/** Light from an imported file: becomes an unsaved edit. What this mouse does not take stays as it is. False = nothing to change. */
export function importLight(l: Partial<Light> | null | undefined): boolean {
  const c = lcaps();
  const v = view();
  if (!l || !c || !v || !ready()) return false;
  const level = (n: unknown, r: [number, number] | null, now: number | null) => (typeof n === "number" && r && n >= r[0] && n <= r[1] ? n : now);
  edit((d) => {
    d.colors = v.colors.map((now, i) => (typeof l.colors?.[i] === "string" && hexOk(l.colors[i]!) ? l.colors[i]!.toLowerCase() : now));
    d.effect = c.effects.some(([w]) => w === l.effect) ? l.effect! : v.effect;
    d.brightness = level(l.brightness, c.brightness, v.brightness);
    d.speed = level(l.speed, c.speed, v.speed);
  });
  return lightDirty();
}

/** New state from the mouse. Called on every render; redraws only when something on this page changed. */
export function setLightDev(d: DevState | null) {
  const stageBefore = dev?.settings?.active_stage;
  const from = dev?.light;
  dev = d;
  const id = `${d?.caps?.id ?? ""}/${d?.switches ?? 0}/${d?.profile ?? 0}`;
  if (id !== owner || !d?.light) {
    draft = null;
    failed = failMsg = "";
    closePicker();
  }
  const stage = d?.settings?.active_stage;
  if (stage && d?.caps?.lighting?.stage_colors && (stage !== stageBefore || id !== owner)) shown = stage; // the preview follows the DPI button
  owner = id;
  if (!sending) follow(from);
  renderLight();
}

let sending = false;
/** The open edit, moved from what the mouse had to what it has now (see core/rebase.ts). */
function follow(from: Light | null | undefined) {
  if (draft && from && dev?.light) draft = rebaseLight(draft, from, dev.light);
  if (draft && !lightDirty()) draft = null;
}

function edit(fn: (l: Light) => void) {
  const v = view();
  if (!v || !ready() || deps.busy()) return;
  if (!draft) {
    draft = structuredClone(v);
    draftProfile = dev?.profile ?? null;
  }
  fn(draft);
  if (!lightDirty()) draft = null;
  failMsg = "";
  renderLight();
}

export function renderLight() {
  const c = lcaps();
  if (!c || !deps) return;
  const v = view();
  const s = dev?.settings;
  const on = ready() && !deps.busy();
  const dirty = lightDirty();
  schedule(dirty);
  // without a colour per stage the list shows the colours of the light itself (often one)
  const count = c.stage_colors ? (s?.dpi_count ?? 0) : (v?.colors.length ?? 0);
  if (shown > count) shown = c.stage_colors ? Math.max(1, s?.active_stage ?? 1) : 1;
  const now = JSON.stringify([c, v, s?.dpi, count, s?.active_stage, shown, on, dirty, failMsg, auto(), dev?.caps?.light_names]);
  if (now === drawn) return;
  drawn = now;

  const ef = effect();
  const kind = ef ? kindOf(ef[1]) : "other";
  renderColors(count, kind, on);
  renderEffects(on);
  // a steady light in the mouse's memory (Logitech) has a colour only
  slider("bright", c.brightness, v?.brightness ?? null, on && kind !== "off" && !(kind === "static" && onSave()));
  slider("speed", c.speed, v?.speed ?? null, on && kind !== "off" && kind !== "static");
  preview(kind);

  renderState(dirty, on);
}

/** The colours: one per DPI stage, or those of the light itself. */
function renderColors(count: number, kind: string, on: boolean) {
  const c = lcaps()!;
  const v = view();
  const s = dev?.settings;
  $("lt-left").hidden = !count;
  $("lt-h-stage").hidden = !c.stage_colors;
  $("lt-h-plain").hidden = c.stage_colors;
  document.querySelector('.page[data-page="light"]')!.classList.toggle("no-stages", !count);
  // colours mean nothing while the light is off or cycles through all of them
  $("lt-stages").classList.toggle("off", kind === "off" || kind === "rainbow");
  $("lt-stages").innerHTML = Array.from({ length: count }, (_, i) => {
    const col = v?.colors[i] ?? null;
    const dpi = s?.dpi[i] ?? 0;
    const name = c.stage_colors ? `${dpi > 0 ? dpi : "?"} DPI` : dev?.caps?.light_names?.[i] ?? (count > 1 ? `Warna ${i + 1}` : "Warna");
    return `<li class="${c.stage_colors && i + 1 === s?.active_stage ? "active" : ""} ${i + 1 === shown ? "shown" : ""}" data-lt-row="${i + 1}">
        ${c.stage_colors || count > 1 ? `<span class="lt-num">${String(i + 1).padStart(2, "0")}</span>` : ""}
        <span class="lt-dpi">${name}</span>
        <button type="button" class="lt-sw ${col ? "" : "unknown"}" data-lt-pick="${i}" ${on && i < (v?.colors.length ?? 0) ? "" : "disabled"} style="--c:${col ?? "transparent"}"
          title="${col ? "" : "Warna ini tidak terbaca; dibiarkan seperti di mouse"}" aria-label="${c.stage_colors ? `Warna stage ${i + 1}` : name}"><i></i><span>${col ? col.toUpperCase() : "?"}</span></button>
      </li>`;
  }).join("");
}

function renderEffects(on: boolean) {
  const c = lcaps()!;
  const v = view();
  const ef = effect();
  // full rows where possible, and no cut labels
  const cols = c.effects.length % 4 ? 3 : c.effects.some(([, l]) => l.length > 8) ? 2 : 4;
  $("lt-mode").style.setProperty("--cols", String(cols));
  $("lt-mode").innerHTML = c.effects
    .map(([w, label]) => `<button type="button" data-effect="${w}" class="${v?.effect === w ? "on" : ""}" ${on ? "" : "disabled"}>${esc(label)}</button>`)
    .join("");
  $("lt-mode").hidden = !c.effects.length;
  $("lt-h-effect").textContent = c.effects.length ? "Efek" : "Pratinjau";
  $("lt-mode-out").textContent = ef || !c.effects.length ? "" : "?";
}

/** Below the page: what is not saved yet, and the buttons for it. */
function renderState(dirty: boolean, on: boolean) {
  $("lt-dirty").textContent = !dev?.light
    ? "Lampu belum terbaca dari mouse."
    : failMsg
      ? `Gagal diterapkan: ${failMsg}`
      : dirty
        ? auto() ? "Menyimpan otomatis sebentar lagi…" : "Ada perubahan yang belum disimpan ke mouse."
        : "";
  $("lt-dirty").classList.toggle("err", !!failMsg);
  document.querySelector<HTMLElement>('.page[data-page="light"] .auto-save')!.hidden = onSave();
  $<HTMLButtonElement>("lt-save").disabled = !dirty || !on;
  $<HTMLButtonElement>("lt-revert").disabled = !dirty || !on;
}

function slider(id: "bright" | "speed", range: [number, number] | null, val: number | null, on: boolean) {
  if (range && range[1] <= range[0]) range = null; // nothing to choose
  $(`lt-${id}-row`).hidden = !range;
  if (!range) return;
  const el = $<HTMLInputElement>(`lt-${id}`);
  el.min = String(range[0]);
  el.max = String(range[1]);
  el.value = String(val ?? range[0]);
  el.disabled = !on;
  paintRange(el);
  $(`lt-${id}-out`).textContent = val == null ? "?" : range[1] === 100 ? `${val}%` : `${val}/${range[1]}`;
}

/** 0..1 position of a value in its range; a bit over the middle when it is unknown. */
const part = (v: number | null | undefined, r: [number, number] | null) => (v == null || !r || r[1] === r[0] ? 0.6 : (v - r[0]) / (r[1] - r[0]));

function preview(kind: Kind) {
  const c = lcaps()!;
  const v = view();
  const p = $("lt-preview");
  p.style.setProperty("--c", v?.colors[shown - 1] || "#8e8e93");
  p.style.setProperty("--b", String(0.2 + 0.8 * part(v?.brightness, c.brightness)));
  p.style.setProperty("--dur", "2s"); // not tied to the speed: which end is faster is not proven on a real mouse yet
  p.dataset.mode = !v ? "off" : kind === "other" ? "static" : kind;
  const label = `<span>${esc(effect()?.[1] ?? (c.effects.length ? "?" : ""))}</span>`;
  const dpi = dev?.settings?.dpi[shown - 1];
  // separate spans, so each piece is translated on its own
  $("lt-caption").innerHTML = c.stage_colors && kind !== "off" && kind !== "rainbow" ? `<span>Stage ${shown}</span> · <span>${dpi || "?"} DPI</span>${c.effects.length ? ` · ${label}` : ""}` : label;
}

// ---- saving

function schedule(dirty: boolean) {
  clearTimeout(autoT);
  if (dirty && !held && auto() && ready() && !deps.busy() && pop.hidden && JSON.stringify(draft) !== failed) autoT = window.setTimeout(save, 900);
}

async function save() {
  if (!draft || !lightDirty() || !ready() || deps.busy()) return;
  const light = structuredClone(draft);
  const profile = draftProfile;
  const sent = JSON.stringify(light);
  const before = dev?.light;
  const memory = onSave();
  const rev = dev?.stored?.rev; // what the user says yes to: Rust refuses it when the mouse has another content by then
  if (memory) {
    if (!(await ask("Lampu ini ditulis ke memori mouse, dan tetap begitu setelah mouse dimatikan. Isi lamanya dicadangkan dulu di PC. Fitur ini masih beta.", { title: "Simpan lampu ke memori mouse?", ok: "Simpan" }))) return;
    if (!ready() || deps.busy()) return;
  }
  let why = "";
  failMsg = "";
  failed = sent; // run() renders when it ends: no auto save of the same values before the result is in
  sending = true;
  const st = await deps.run("Menyimpan lampu ke mouse…", () =>
    (memory ? deps.invoke<DevState>("save_to_mouse", { draft: { rev, light } }) : deps.invoke<DevState>("apply_light", { light, base: before, profile })).catch((e) => {
      why = String(e);
      throw e;
    }),
  );
  sending = false;
  if (!st) {
    follow(before);
    failed = JSON.stringify(draft);
    failMsg = why;
    return renderLight();
  }
  failed = "";
  if (dev) dev = { ...dev, light }; // changes made meanwhile stay, the rest is what the mouse reads back
  deps.onDev(st);
  deps.say("Lampu tersimpan di mouse.", "ok");
}

// ---- colour picker: a small themed panel with a palette and a hex field

const pop = document.createElement("div");
pop.className = "lt-pop";
pop.hidden = true;
document.body.append(pop);
let picking = -1;
const colorOf = (i: number) => view()?.colors[i] ?? null;

function openPicker(i: number, anchor: HTMLElement) {
  picking = i;
  shown = i + 1; // show what is being edited
  const r = anchor.getBoundingClientRect();
  const col = colorOf(i);
  pop.innerHTML = `<div class="lt-pal">${PALETTE.map((c) => `<button type="button" data-c="${c}" style="--c:${c}" class="${c === col?.toLowerCase() ? "on" : ""}" aria-label="${c}"></button>`).join("")}</div>
    <label class="lt-hex"><i style="--c:${col ?? "transparent"}"></i><input id="lt-hex" maxlength="7" spellcheck="false" placeholder="#RRGGBB" value="${col?.toUpperCase() ?? ""}" /></label>`;
  pop.hidden = false;
  const p = { width: pop.offsetWidth, height: pop.offsetHeight };
  const below = r.bottom + 4 + p.height <= innerHeight - 8;
  pop.style.top = `${below ? r.bottom + 4 : Math.max(8, r.top - 4 - p.height)}px`;
  pop.style.left = `${Math.max(8, Math.min(r.right - p.width, innerWidth - p.width - 8))}px`;
  renderLight();
}
function closePicker() {
  if (pop.hidden) return;
  pop.hidden = true;
  picking = -1;
  renderLight(); // auto save waits for the picker to close
}
function setColor(c: string) {
  if (picking < 0 || !hexOk(c)) return;
  const i = picking;
  edit((l) => (l.colors[i] = c.toLowerCase()));
  pop.querySelectorAll<HTMLElement>(".lt-pal button").forEach((b) => b.classList.toggle("on", b.dataset.c === colorOf(i)));
  pop.querySelector<HTMLElement>(".lt-hex i")?.style.setProperty("--c", colorOf(i) ?? "transparent");
}

pop.addEventListener("click", (e) => {
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-c]");
  if (!b) return;
  setColor(b.dataset.c!);
  closePicker();
});
pop.addEventListener("input", (e) => {
  const v = (e.target as HTMLInputElement).value.trim();
  setColor(v.startsWith("#") ? v : `#${v}`);
});
pop.addEventListener("keydown", (e) => e.key === "Enter" && closePicker());
document.addEventListener(
  "pointerdown",
  (e) => {
    const t = e.target as HTMLElement;
    if (!pop.hidden && !pop.contains(t) && !t.closest(`[data-lt-pick="${picking}"]`)) closePicker();
  },
  true,
);
document.addEventListener("keydown", (e) => e.key === "Escape" && closePicker());
window.addEventListener("blur", closePicker);
// the preview never ends by itself: it only moves while the window is in use
for (const e of ["blur", "focus"]) window.addEventListener(e, () => $("lt-preview").classList.toggle("away", e === "blur"));
document.addEventListener("scroll", (e) => !pop.contains(e.target as Node) && closePicker(), true);

export function initLight(d: Deps) {
  deps = d;
  const page = document.querySelector<HTMLElement>('.page[data-page="light"]')!;
  page.addEventListener("click", (e) => {
    const t = e.target as HTMLElement;
    const pick = t.closest<HTMLButtonElement>("[data-lt-pick]");
    if (pick) {
      const i = Number(pick.dataset.ltPick);
      if (!pick.disabled) picking === i ? closePicker() : openPicker(i, pick);
      return;
    }
    const row = t.closest<HTMLElement>("[data-lt-row]");
    if (row) {
      shown = Number(row.dataset.ltRow);
      return renderLight();
    }
    const ef = t.closest<HTMLButtonElement>("[data-effect]");
    if (ef) return edit((l) => (l.effect = Number(ef.dataset.effect)));
    if (t.id === "lt-save") return void save();
    if (t.id === "lt-revert") {
      draft = null;
      failMsg = "";
      renderLight();
    }
  });
  page.addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id === "lt-speed") edit((l) => (l.speed = Number(t.value)));
    else if (t.id === "lt-bright") edit((l) => (l.brightness = Number(t.value)));
  });
}
