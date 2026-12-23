// Window-only preferences (sound, theme, language, motion, auto save) and the click sounds.
// Sounds are made on the fly with Web Audio (no audio files). The audio context is only created on the first sound
// and then stays awake while click sounds are on, so every sound is instant (costs a little CPU, no extra RAM).
// Turning app sounds off in Settings closes it completely (no keep-awake tone, no audio stream, no CPU).
// The very first wake takes a moment (up to ~1 s with Bluetooth/USB audio). Sounds asked for meanwhile are NOT
// queued (that made them all play at once later): only the last one plays, and only if it is still fresh. To hide
// the wait, the audio starts waking as soon as the mouse moves over the window, before the click.

import { setLang, tr, type Lang } from "./i18n";
import { invoke } from "./api";

const KEY = "spirit-ui";
/** How loud each kind of sound is, 0..1 (0 = off), on top of the main volume. */
export type Mix = { click: number; toggle: number; slide: number; dialog: number; notif: number };
type Cfg = { sound: boolean; slideSound?: boolean; volume: number; mix?: Partial<Mix>; pack: string; motion: boolean; autoApply: boolean; theme: string; lang: Lang; langSet: boolean; statsRange: string; batRange: string; tourDone: boolean; seenVersion?: string; mode: Mode; look?: number; sens?: Partial<Sens>; sub?: Record<string, string> };
/** Fields of the Sensitivitas tab as typed (sens.ts); empty DPI / FOV = from the mouse / the game's default. */
export type Sens = { from: string; to: string; sens: string; dpiA: string; dpiB: string; fovA: string; fovB: string };
export type Mode = "dark" | "light" | "system";
export const ui: Cfg = {
  sound: true, volume: 0.5, mode: "system", pack: "pop", motion: true, autoApply: false, theme: "wispmouse", lang: "en", langSet: false, statsRange: "24h", batRange: "7d", tourDone: false,
  ...JSON.parse(localStorage.getItem(KEY) ?? "{}"),
};
// older saves: no mix yet, and "slider sounds off" was its own switch
const mix: Mix = { click: 1, toggle: 1, slide: ui.slideSound === false ? 0 : 1, dialog: 1, notif: 1, ...ui.mix };
ui.mix = mix; // saved with the rest
// English unless a language was picked in Settings (older saves had "id" as a mere default)
if (!ui.langSet) ui.lang = "en";
export const saveUi = () => localStorage.setItem(KEY, JSON.stringify(ui));

/** Accent themes; each has a dark and a light look (Settings > Tampilan > Mode). swatch: [dark bg, dark accent, light bg, light accent] */
export const THEMES: [id: string, name: string, swatch: [string, string, string, string]][] = [
  ["wispmouse", "Wispmouse", ["#121418", "#7cc0ff", "#e3eaf1", "#1b2733"]], // the look of the website (theme-wispmouse.css)
  ["lime", "Limau", ["#121315", "#bef264", "#f5f6f0", "#65a30d"]],
  ["ocean", "Samudra", ["#0e1319", "#38bdf8", "#f2f6fa", "#0284c7"]],
  ["sakura", "Sakura", ["#151113", "#f9a8d4", "#faf3f6", "#db2777"]],
  ["sunset", "Senja", ["#15110e", "#fb923c", "#faf5f0", "#ea580c"]],
  ["grape", "Anggur", ["#121019", "#c084fc", "#f6f3fa", "#9333ea"]],
  ["mint", "Mint", ["#0e1412", "#34d399", "#f0f7f4", "#059669"]],
  ["ruby", "Rubi", ["#150f11", "#fb7185", "#faf2f3", "#e11d48"]],
  ["gold", "Emas", ["#13120d", "#facc15", "#f8f6ec", "#a16207"]],
  ["neon", "Neon", ["#08080f", "#2dffc4", "#f3f4fb", "#0d9488"]],
  ["mono", "Mono", ["#111111", "#f5f5f5", "#f4f4f4", "#171717"]],
];
// 1.0.9: everyone moves to the Wispmouse look that follows Windows, once; a theme picked after that stays (also in look.js)
if (!ui.look) (ui.look = 1), (ui.theme = "wispmouse"), (ui.mode = "system"), saveUi();
// the light themes of older versions are now a mode: Kertas = Limau light, Langit = Samudra light
if (ui.theme === "paper" || ui.theme === "sky") (ui.mode = "light"), (ui.theme = ui.theme === "paper" ? "lime" : "ocean");
if (!THEMES.some((t) => t[0] === ui.theme)) ui.theme = "wispmouse";

// ---------------------------------------------------------------- synth

let ctx: AudioContext | null = null;
let bus: GainNode | null = null;

let waking: Promise<void> | null = null;
/** Loudness of the sound being made right now (its kind's slider). */
let level = 1;

function create(): AudioContext {
  if (!ctx) {
    ctx = new AudioContext();
    // a soft compressor keeps stacked sounds round instead of clipping
    const comp = ctx.createDynamicsCompressor();
    comp.threshold.value = -18;
    comp.ratio.value = 4;
    comp.connect(ctx.destination);
    bus = ctx.createGain();
    bus.connect(comp);
    keepAlive(ctx);
    // if the browser engine pauses the audio by itself while click sounds are on, wake it again right away
    ctx.onstatechange = () => {
      if (ui.sound && ctx && ctx.state !== "running" && ctx.state !== "closed") wake();
    };
  }
  return ctx;
}

/**
 * Audio devices (Bluetooth / USB headsets, DACs, some drivers) switch themselves off after a moment of pure digital
 * silence, and then swallow the start of the next sound while they power up again. So instead of silence the
 * context plays a constant, very soft 18 Hz tone: never all zeros, and too low for the ear. (It used to be white noise
 * at the same level, which could be heard as a hiss on sensitive headphones.) Same tone as mix() in sound.rs.
 * It bypasses the volume so it keeps working at any volume; it stops when app sounds are switched off (closed).
 */
function keepAlive(a: AudioContext) {
  const o = a.createOscillator();
  const v = a.createGain();
  o.frequency.value = 18;
  v.gain.value = 2e-4; // about -77 dB
  o.connect(v).connect(a.destination);
  o.start();
}

/** Start waking the audio (no sound). Resolves once it is running. */
function wake(): Promise<void> {
  const a = create();
  if (a.state === "running") return Promise.resolve();
  waking ??= a.resume().finally(() => (waking = null));
  return waking;
}

/** The running audio context, or null while it is still asleep / waking (then nothing gets scheduled). */
function audio(): AudioContext | null {
  const a = create();
  if (a.state !== "running") {
    wake();
    return null;
  }
  bus!.gain.value = ui.volume;
  return a;
}

/** Warm the audio up ahead of a click: mouse over the window, a key, the window getting focus. */
let lastWarm = 0;
function warm() {
  if (!ui.sound || ctx?.state === "running") return;
  const now = performance.now();
  if (now - lastWarm < 500) return;
  lastWarm = now;
  wake();
}
window.addEventListener("pointermove", warm, { passive: true });
window.addEventListener("keydown", warm, true);
window.addEventListener("focus", warm);

/**
 * App sounds switched on/off in Settings. Off closes the audio completely: the keep-awake tone stops and the
 * audio device is released (nothing of ours plays until it is switched on again). On builds it again and starts
 * the tone, so sounds are instant again.
 */
function audioPower() {
  if (!ui.sound) {
    const a = ctx;
    (ctx = null), (bus = null), (noiseBuf = null), (waking = null), (missed = null);
    if (a) (a.onstatechange = null), a.close().catch(() => {});
  } else warm();
}

interface ToneOpt { f: number; to?: number; ms: number; type?: OscillatorType; g?: number; at?: number; delay?: number; detune?: number }
/** A pitched blip with a quick attack and exponential decay (optionally sliding to `to`). */
function tone({ f, to, ms, type = "sine", g = 0.3, at = 0.004, delay = 0, detune = 0 }: ToneOpt) {
  const a = audio();
  if (!a) return;
  const t = a.currentTime + delay / 1000;
  const o = a.createOscillator();
  const v = a.createGain();
  o.type = type;
  o.detune.value = detune;
  o.frequency.setValueAtTime(f, t);
  if (to) o.frequency.exponentialRampToValueAtTime(to, t + ms / 1000);
  v.gain.setValueAtTime(0.0001, t);
  v.gain.exponentialRampToValueAtTime(Math.max(g * level, 0.0002), t + at);
  v.gain.exponentialRampToValueAtTime(0.0001, t + ms / 1000);
  o.connect(v).connect(bus!);
  o.start(t);
  o.stop(t + ms / 1000 + 0.03);
}

interface NoiseOpt { ms: number; f: number; to?: number; type?: BiquadFilterType; q?: number; g?: number; delay?: number }
let noiseBuf: AudioBuffer | null = null;
/** Filtered white noise: clicks, thocks, swooshes. */
function noise({ ms, f, to, type = "bandpass", q = 1, g = 0.3, delay = 0 }: NoiseOpt) {
  const a = audio();
  if (!a) return;
  if (!noiseBuf) {
    noiseBuf = a.createBuffer(1, a.sampleRate * 0.5, a.sampleRate);
    const d = noiseBuf.getChannelData(0);
    for (let i = 0; i < d.length; i++) d[i] = Math.random() * 2 - 1;
  }
  const t = a.currentTime + delay / 1000;
  const n = a.createBufferSource();
  const flt = a.createBiquadFilter();
  const v = a.createGain();
  n.buffer = noiseBuf;
  flt.type = type;
  flt.Q.value = q;
  flt.frequency.setValueAtTime(f, t);
  if (to) flt.frequency.exponentialRampToValueAtTime(to, t + ms / 1000);
  v.gain.setValueAtTime(0.0001, t);
  v.gain.exponentialRampToValueAtTime(Math.max(g * level, 0.0002), t + 0.003);
  v.gain.exponentialRampToValueAtTime(0.0001, t + ms / 1000);
  n.connect(flt).connect(v).connect(bus!);
  n.start(t);
  n.stop(t + ms / 1000 + 0.03);
}

/** ±3% so repeated clicks don't sound like a machine gun. */
const vary = (f: number) => f * (0.97 + Math.random() * 0.06);

export type Sound = "click" | "tab" | "open" | "pick" | "on" | "off" | "ok" | "err" | "rec";
type Pack = Record<Sound, () => void>;

const PACKS: Record<string, { name: string; play: Pack }> = {
  pop: {
    name: "Pop lembut",
    play: {
      click: () => (tone({ f: vary(900), to: 480, ms: 45, g: 0.32 }), noise({ ms: 12, f: 4000, type: "highpass", g: 0.08 })),
      tab: () => noise({ ms: 110, f: 700, to: 2600, q: 0.8, g: 0.16 }),
      open: () => tone({ f: 420, to: 880, ms: 80, g: 0.26 }),
      pick: () => tone({ f: vary(1300), ms: 35, type: "triangle", g: 0.22 }),
      on: () => (tone({ f: 620, ms: 60, g: 0.26 }), tone({ f: 930, ms: 90, g: 0.26, delay: 55 })),
      off: () => (tone({ f: 930, ms: 60, g: 0.22 }), tone({ f: 560, ms: 90, g: 0.22, delay: 55 })),
      ok: () => [1046, 1318, 1568].forEach((f, i) => tone({ f, ms: 260, g: 0.2, delay: i * 70 })),
      err: () => (tone({ f: 220, to: 150, ms: 180, type: "square", g: 0.08 }), tone({ f: 233, to: 160, ms: 180, type: "square", g: 0.06 })),
      rec: () => [0, 1, 2].forEach((i) => tone({ f: 880, ms: 40, g: 0.2, delay: i * 90 })),
    },
  },
  mech: {
    name: "Keyboard mekanik",
    play: {
      click: () => (noise({ ms: 18, f: vary(3500), type: "highpass", g: 0.35 }), tone({ f: 170, to: 120, ms: 30, g: 0.28 })),
      tab: () => (noise({ ms: 15, f: 3000, type: "highpass", g: 0.28 }), noise({ ms: 15, f: 2600, type: "highpass", g: 0.22, delay: 45 })),
      open: () => (tone({ f: 130, to: 90, ms: 45, g: 0.35 }), noise({ ms: 25, f: 1800, g: 0.2 })),
      pick: () => noise({ ms: 12, f: vary(5000), type: "highpass", g: 0.25 }),
      on: () => (noise({ ms: 18, f: 3500, type: "highpass", g: 0.3 }), tone({ f: 1760, ms: 70, g: 0.12, delay: 20 })),
      off: () => (noise({ ms: 18, f: 2500, type: "highpass", g: 0.3 }), tone({ f: 140, to: 100, ms: 50, g: 0.3, delay: 10 })),
      ok: () => (noise({ ms: 15, f: 3000, type: "highpass", g: 0.3 }), noise({ ms: 15, f: 3000, type: "highpass", g: 0.3, delay: 70 }), tone({ f: 1568, ms: 300, g: 0.16, delay: 140 })),
      err: () => (tone({ f: 110, ms: 70, g: 0.4 }), tone({ f: 100, ms: 90, g: 0.4, delay: 110 })),
      rec: () => (tone({ f: 120, ms: 40, g: 0.35 }), noise({ ms: 20, f: 4000, type: "highpass", g: 0.25, delay: 60 })),
    },
  },
  bubble: {
    name: "Gelembung",
    play: {
      click: () => tone({ f: vary(320), to: 1100, ms: 70, g: 0.3 }),
      tab: () => tone({ f: 260, to: 780, ms: 110, g: 0.26 }),
      open: () => (tone({ f: 300, to: 900, ms: 70, g: 0.26 }), tone({ f: 500, to: 1400, ms: 70, g: 0.18, delay: 50 })),
      pick: () => tone({ f: vary(500), to: 1500, ms: 50, g: 0.22 }),
      on: () => tone({ f: 400, to: 1600, ms: 120, g: 0.28 }),
      off: () => tone({ f: 1400, to: 350, ms: 120, g: 0.26 }),
      ok: () => [0, 1, 2].forEach((i) => tone({ f: 350 + i * 180, to: 1200 + i * 400, ms: 90, g: 0.22, delay: i * 80 })),
      err: () => tone({ f: 600, to: 120, ms: 240, g: 0.3 }),
      rec: () => (tone({ f: 300, to: 1200, ms: 60, g: 0.25 }), tone({ f: 300, to: 1200, ms: 60, g: 0.25, delay: 110 })),
    },
  },
  retro: {
    name: "Retro 8-bit",
    play: {
      click: () => tone({ f: vary(1200), ms: 35, type: "square", g: 0.08, at: 0.001 }),
      tab: () => (tone({ f: 660, ms: 40, type: "square", g: 0.07, at: 0.001 }), tone({ f: 990, ms: 50, type: "square", g: 0.07, at: 0.001, delay: 40 })),
      open: () => tone({ f: 300, to: 1200, ms: 90, type: "square", g: 0.07, at: 0.001 }),
      pick: () => tone({ f: vary(1600), ms: 25, type: "square", g: 0.06, at: 0.001 }),
      on: () => [523, 659, 784].forEach((f, i) => tone({ f, ms: 45, type: "square", g: 0.07, at: 0.001, delay: i * 40 })),
      off: () => [784, 659, 523].forEach((f, i) => tone({ f, ms: 45, type: "square", g: 0.07, at: 0.001, delay: i * 40 })),
      ok: () => (tone({ f: 988, ms: 70, type: "square", g: 0.08, at: 0.001 }), tone({ f: 1319, ms: 260, type: "square", g: 0.08, at: 0.001, delay: 70 })),
      err: () => [330, 262, 196].forEach((f, i) => tone({ f, ms: 90, type: "sawtooth", g: 0.07, at: 0.001, delay: i * 80 })),
      rec: () => [0, 1, 2].forEach((i) => tone({ f: 1046, ms: 30, type: "square", g: 0.07, at: 0.001, delay: i * 70 })),
    },
  },
  glass: {
    name: "Kristal",
    play: {
      click: () => (tone({ f: vary(2400), ms: 160, g: 0.14 }), tone({ f: vary(3600), ms: 90, g: 0.06 })),
      tab: () => tone({ f: 1760, ms: 260, g: 0.12, detune: 8 }),
      open: () => (tone({ f: 1568, ms: 200, g: 0.12 }), tone({ f: 2093, ms: 220, g: 0.1, delay: 40 })),
      pick: () => tone({ f: vary(3000), ms: 120, g: 0.12 }),
      on: () => (tone({ f: 1760, ms: 200, g: 0.13 }), tone({ f: 2637, ms: 260, g: 0.12, delay: 60 })),
      off: () => (tone({ f: 2637, ms: 200, g: 0.12 }), tone({ f: 1760, ms: 260, g: 0.12, delay: 60 })),
      ok: () => [1568, 1976, 2349, 3136].forEach((f, i) => tone({ f, ms: 500, g: 0.1, delay: i * 60 })),
      err: () => (tone({ f: 740, ms: 300, g: 0.14 }), tone({ f: 784, ms: 300, g: 0.12 })),
      rec: () => tone({ f: 2093, ms: 350, g: 0.14 }),
    },
  },
  wood: {
    name: "Kayu",
    play: {
      click: () => (tone({ f: vary(520), to: 300, ms: 40, type: "triangle", g: 0.35 }), noise({ ms: 20, f: 1400, q: 3, g: 0.12 })),
      tab: () => (tone({ f: 400, ms: 35, type: "triangle", g: 0.3 }), tone({ f: 600, ms: 35, type: "triangle", g: 0.26, delay: 60 })),
      open: () => tone({ f: 300, to: 220, ms: 60, type: "triangle", g: 0.38 }),
      pick: () => tone({ f: vary(800), ms: 30, type: "triangle", g: 0.28 }),
      on: () => (tone({ f: 500, ms: 40, type: "triangle", g: 0.3 }), tone({ f: 750, ms: 50, type: "triangle", g: 0.3, delay: 70 })),
      off: () => (tone({ f: 750, ms: 40, type: "triangle", g: 0.3 }), tone({ f: 450, ms: 50, type: "triangle", g: 0.3, delay: 70 })),
      ok: () => [523, 659, 784, 1046].forEach((f, i) => tone({ f, ms: 90, type: "triangle", g: 0.28, delay: i * 65 })),
      err: () => (tone({ f: 180, ms: 60, type: "triangle", g: 0.4 }), tone({ f: 160, ms: 80, type: "triangle", g: 0.4, delay: 90 })),
      rec: () => [0, 1].forEach((i) => tone({ f: 600, ms: 35, type: "triangle", g: 0.3, delay: i * 100 })),
    },
  },
};
export const SOUND_PACKS = Object.entries(PACKS).map(([id, p]) => [id, p.name] as const);

/** Which slider in Settings > Suara a sound follows (a dialog passes "dialog" itself). */
const KIND: Record<Sound, keyof Mix> = { click: "click", tab: "click", open: "click", pick: "click", rec: "click", on: "toggle", off: "toggle", ok: "notif", err: "notif" };

let missed: { s: Sound; k: keyof Mix; at: number } | null = null;
export function play(s: Sound, k: keyof Mix = KIND[s]) {
  if (!ui.sound || ui.volume <= 0 || mix[k] <= 0) return;
  try {
    if (create().state !== "running") {
      // still asleep: remember only the latest sound; play it once awake if that took less than a blink
      missed = { s, k, at: performance.now() };
      audio();
      wake().then(() => {
        const m = missed;
        missed = null;
        if (m && performance.now() - m.at < 350) play(m.s, m.k);
      });
      return;
    }
    level = mix[k];
    (PACKS[ui.pack] ?? PACKS.pop).play[s]();
  } catch {
    /* audio not available: stay silent */
  }
}

// ---------------------------------------------------------------- sliders

/** Fill a range input up to its value (CSS reads --p). */
export function paintRange(r: HTMLInputElement) {
  const min = Number(r.min || 0);
  const max = Number(r.max || 100);
  r.style.setProperty("--p", `${((Number(r.value) - min) / (max - min || 1)) * 100}%`);
}

// a detent "tik" each time the value moves one step: pitch follows the position, at most one every 28 ms,
// in the voice of the chosen pack (soft, so dragging across the whole range doesn't get tiring)
const TICK_WAVE: Record<string, OscillatorType> = { pop: "sine", mech: "triangle", bubble: "sine", retro: "square", glass: "sine", wood: "triangle" };
let lastTick = 0;
export function slideTick(r: HTMLInputElement) {
  if (!ui.sound || ui.volume <= 0 || mix.slide <= 0) return;
  level = mix.slide;
  const now = performance.now();
  if (now - lastTick < 28) return;
  lastTick = now;
  const p = (Number(r.value) - Number(r.min || 0)) / (Number(r.max || 100) - Number(r.min || 0) || 1);
  const f = 500 + p * 1000;
  try {
    if (ui.pack === "mech") return noise({ ms: 10, f: 2500 + p * 3000, type: "highpass", g: 0.12 });
    if (ui.pack === "glass") return tone({ f: f * 2, ms: 60, g: 0.05 });
    if (ui.pack === "bubble") return tone({ f: f * 0.6, to: f * 1.2, ms: 30, g: 0.1 });
    tone({ f, ms: 18, type: TICK_WAVE[ui.pack] ?? "sine", g: ui.pack === "retro" ? 0.035 : 0.09, at: 0.002 });
  } catch {
    /* no audio */
  }
}

/** One listener for the whole window, each kind of control gets its own sound. */
export function initSounds() {
  let lastVal = new WeakMap<HTMLInputElement, string>();
  document.addEventListener("input", (e) => {
    const r = e.target as HTMLInputElement;
    if (r.type !== "range") return;
    paintRange(r);
    if (r.classList.contains("dpi-range")) return; // ticks per 100 DPI, done in main.ts
    if (lastVal.get(r) !== r.value) slideTick(r);
    lastVal.set(r, r.value);
  }, true);
  document.addEventListener("pointerdown", (e) => {
    const r = e.target as HTMLInputElement;
    if (r.type === "range") lastVal = new WeakMap(); // fresh start for a new drag
  }, true);
  document.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const t = e.target as HTMLElement;
    if (t.closest("input, select, label.chk")) return; // switches / selects sound on change
    if (t.closest(".nav button, [data-go]")) return play("tab");
    if (t.closest("details > summary")) return play("open"); // e.g. "Pros & cons of each mode"
    if (t.closest("#mc-rec")) return play(document.getElementById("mc-rec")!.classList.contains("on") ? "off" : "rec");
    if (t.closest(".cmenu")) return; // the pick sounds on the select's change event
    if (t.closest(".tpick-btn, .lt-sw")) return play("open");
    if (t.closest(".lt-pal button, [data-lt-row]")) return play("pick");
    if (t.closest(".tpick button")) return play("pick");
    if (t.closest(".bsel, .csel, #mouse-svg .part:not(.locked-part), #mouse-svg .tags g")) return play("open");
    if (t.closest(".bm-col button, #mc-list li, .seg button, .mode, .theme-sw, [data-stage]")) return play("pick");
    if (t.closest("button:not(:disabled)")) play("click");
  }, true);
  document.addEventListener("change", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.type === "checkbox") play(t.checked ? "on" : "off");
    else if (t.tagName === "SELECT") play("pick");
  }, true);
}

// ---------------------------------------------------------------- settings controls

const systemLight = matchMedia("(prefers-color-scheme: light)");
/** The look actually shown: "system" follows Windows (light / dark app mode). */
export const isLight = () => ui.mode === "light" || (ui.mode === "system" && systemLight.matches);

function applyLook() {
  document.body.classList.toggle("no-motion", !ui.motion);
  document.documentElement.dataset.theme = ui.theme;
  document.documentElement.dataset.mode = isLight() ? "light" : "dark";
  syncOsdLook();
}

/** The popup (osd.rs, drawn in Rust) takes the colours of the chosen theme and mode, as "#rrggbb". */
let osdLook = "";
function syncOsdLook() {
  const probe = document.createElement("i");
  document.body.append(probe);
  const hex = (v: string) => {
    probe.style.color = `var(${v})`; // resolves var() and color-mix() to rgb(...)
    const c = getComputedStyle(probe).color; // "rgb(r, g, b)", or "color(srgb r g b)" (0..1) for color-mix()
    const k = c.startsWith("color(") ? 255 : 1;
    const [r, g, b] = c.match(/\d*\.?\d+/g)!.map((n) => Number(n) * k);
    return "#" + [r, g, b].map((n) => Math.round(n).toString(16).padStart(2, "0")).join("");
  };
  const look = { bg: hex("--panel"), edge: hex("--line-2"), dim: hex("--faint"), muted: hex("--dim"), text: hex("--text"), accent: hex("--accent"), red: hex("--red"), cyan: hex("--cyan"), amber: hex("--amber"), light: isLight() };
  probe.remove();
  const key = JSON.stringify(look);
  if (key === osdLook) return;
  osdLook = key;
  invoke("set_osd_look", { look }).catch(() => {}); // older Rust builds: the popup keeps its own colours
}

/** Pengaturan > Tampilan and Suara. */
export function initUiSettings() {
  const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
  const sound = $<HTMLInputElement>("ui-sound");
  const mixes = [...document.querySelectorAll<HTMLInputElement>("[data-mix]")];
  const vol = $<HTMLInputElement>("ui-volume");
  const pack = $<HTMLSelectElement>("ui-pack");
  const motion = $<HTMLInputElement>("ui-motion");
  const lang = $<HTMLSelectElement>("ui-lang");
  const themes = $("ui-themes");
  pack.innerHTML = SOUND_PACKS.map(([id, name]) => `<option value="${id}">${name}</option>`).join("");
  const modes = $("ui-mode");
  // swatches show the look of the current mode
  const paintThemes = () => {
    const light = isLight();
    themes.innerHTML = THEMES.map(
      ([id, name, [db, da, lb, la]]) =>
        `<button class="theme-sw${id === ui.theme ? " on" : ""}" data-theme-pick="${id}" title="${tr(name)}" style="--sw-bg:${light ? lb : db};--sw-ac:${light ? la : da}"><i></i><span>${name}</span></button>`,
    ).join("");
  };
  paintThemes();

  const sync = () => {
    sound.checked = ui.sound;
    vol.value = String(Math.round(ui.volume * 100));
    vol.disabled = pack.disabled = $<HTMLButtonElement>("ui-pack-test").disabled = !ui.sound;
    for (const m of mixes) {
      const v = Math.round(mix[m.dataset.mix as keyof Mix] * 100);
      m.value = String(v);
      m.disabled = !ui.sound;
      paintRange(m);
      m.nextElementSibling!.textContent = v ? `${v}%` : tr("Mati");
    }
    paintRange(vol);
    $("ui-volume-out").textContent = `${vol.value}%`;
    pack.value = ui.pack;
    motion.checked = ui.motion;
    lang.value = ui.lang;
    themes.querySelectorAll<HTMLElement>(".theme-sw").forEach((b) => b.classList.toggle("on", b.dataset.themePick === ui.theme));
    modes.querySelectorAll<HTMLElement>("[data-mode]").forEach((b) => b.classList.toggle("on", b.dataset.mode === ui.mode));
    $("ui-theme-name").textContent = THEMES.find((t) => t[0] === ui.theme)?.[1] ?? "";
    applyLook();
  };
  // main.ts hears "app-sound" and switches the popup sounds (Rust) along with it
  sound.addEventListener("change", () => ((ui.sound = sound.checked), saveUi(), sync(), audioPower(), window.dispatchEvent(new Event("app-sound"))));
  // each kind's slider: dragging it previews that kind at the new level
  const sample: Record<keyof Mix, () => void> = {
    click: () => play("click"),
    toggle: () => play("on"),
    slide: () => {},
    dialog: () => play("open", "dialog"),
    notif: () => play("ok"),
  };
  for (const m of mixes) {
    const k = m.dataset.mix as keyof Mix;
    m.addEventListener("input", () => ((mix[k] = Number(m.value) / 100), sync()));
    m.addEventListener("change", () => (saveUi(), sample[k]()));
  }
  vol.addEventListener("input", () => ((ui.volume = Number(vol.value) / 100), sync()));
  vol.addEventListener("change", () => (saveUi(), play("click"))); // preview at the new level
  pack.addEventListener("change", () => {
    ui.pack = pack.value;
    saveUi();
    // a short demo of the pack: click, switch on, saved
    setTimeout(() => play("click"), 120);
    setTimeout(() => play("on"), 380);
    setTimeout(() => play("ok"), 700);
  });
  $("ui-pack-test").addEventListener("click", () => {
    (["click", "tab", "open", "pick", "on", "off", "ok"] as Sound[]).forEach((s, i) => setTimeout(() => play(s), 150 + i * 330));
  });
  motion.addEventListener("change", () => ((ui.motion = motion.checked), saveUi(), sync()));
  modes.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-mode]");
    if (!b) return;
    ui.mode = b.dataset.mode as Mode;
    saveUi();
    sync();
    paintThemes();
  });
  // "Sistem": follow Windows switching between light and dark while the app is open
  systemLight.addEventListener("change", () => ui.mode === "system" && (applyLook(), paintThemes()));
  themes.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-theme-pick]");
    if (!b) return;
    ui.theme = b.dataset.themePick!;
    saveUi();
    sync();
  });
  lang.addEventListener("change", () => {
    ui.lang = lang.value as Lang;
    ui.langSet = true;
    saveUi();
    setLang(ui.lang);
  });
  sync();
  setLang(ui.lang);
}
