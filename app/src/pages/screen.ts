// "Layar" tab: the black and white picture on the mouse's own screen. Only for a mouse with caps.screen.
// The mouse shows what is sent at once and keeps it until it is switched off; "Simpan permanen" makes it stay.
// The picture is asked for when the tab opens, not with the settings: `row by row, 8 pixels to a byte, the leftmost in
// the highest bit, 1 = lit`.
import { $ } from "../core/dom";
import type { DevState } from "../core/types";
import { paintRange } from "../widgets/sound";

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  onDev: (d: DevState) => void;
  live: () => boolean;
  busy: () => boolean;
  /** "Simpan permanen", and why it can't be done now ("" = it can) */
  keep: () => Promise<void>;
  keepIssue: () => string;
}
let deps: Deps;

type Fit = "contain" | "cover" | "stretch";
const MAX_FILE = 20 * 1024 * 1024;
const MIDDLE = 50; // of the brightness slider: the picture as it is

let dev: DevState | null = null;
let owner = ""; // mouse + profile the picture belongs to
let there = false; // the mouse answers
let mouse: Uint8Array | null = null; // the pixels on the mouse, one per byte
let failed = ""; // why they could not be read
let reading = false;

// what is being made: a picture (or what the mouse has), strokes of the pen over it, all of it inverted or not
let base: Uint8Array | null = null;
let strokes: Uint8Array | null = null; // 0 = none, 1 = dark, 2 = lit
let inverted = false;
let source: HTMLCanvasElement | null = null;
let fit: Fit = "contain";
let level = MIDDLE;
let dither = true;
let pen = true;
let width = 1;

const size = () => dev?.caps?.screen ?? null;
const open = () => document.body.dataset.tab === "screen";
const same = (a: Uint8Array | null, b: Uint8Array | null) => !!a && !!b && a.length === b.length && a.every((v, i) => v === b[i]);

/** The picture as the page shows it. */
function shown(): Uint8Array | null {
  const from = base ?? mouse;
  if (!from) return null;
  return from.map((v, i) => (strokes?.[i] ? strokes[i] - 1 : v) ^ (inverted ? 1 : 0));
}
export const screenDirty = () => !!size() && (!!base || !!strokes || inverted) && !same(shown(), mouse);

function reset() {
  base = strokes = source = null;
  inverted = false;
}

const pack = (px: Uint8Array) => Array.from({ length: px.length / 8 }, (_, i) => px.slice(i * 8, i * 8 + 8).reduce((b, v) => (b << 1) | v, 0));
const unpack = (bytes: number[]) => Uint8Array.from(bytes.flatMap((b) => Array.from({ length: 8 }, (_, i) => (b >> (7 - i)) & 1)));

/** New state from the mouse; called on every render. */
export function setScreenDev(d: DevState | null) {
  dev = d;
  const id = d?.caps?.screen ? `${d.caps.id}/${d.switches ?? 0}/${d.profile ?? 0}` : "";
  const now = deps.live();
  if (id !== owner) reset();
  if (id !== owner || now !== there) {
    // after a new connection it may show another picture
    (owner = id), (there = now), (mouse = null), (failed = "");
    if (open()) load();
  }
  if (open()) draw();
}

/** The tab was opened. The mouse's own menu may have changed the picture, so it is read again. */
export function openScreen() {
  if (!screenDirty()) load();
  draw();
}

async function load() {
  const from = owner;
  if (!from || !there || reading) return;
  reading = true;
  const got = await deps.invoke<number[]>("mouse_screen").catch((e) => ((failed = String(e)), null));
  reading = false;
  if (from !== owner || !there) return void (open() && load()); // another profile meanwhile
  if (got) (mouse = unpack(got)), (failed = "");
  draw();
}

// ---- from a picture to pixels

/** Lit or not for every pixel. With dots the error of each pixel goes to its neighbours (Atkinson), as in SteelSeries GG. */
function toPixels(luma: Float32Array, w: number, dots: boolean): Uint8Array {
  const v = Float32Array.from(luma);
  return Uint8Array.from(v, (_, i) => {
    const lit = v[i] > 127;
    if (dots) {
      const part = (v[i] - (lit ? 255 : 0)) / 8;
      const x = i % w;
      for (const [dx, dy] of [[1, 0], [2, 0], [-1, 1], [0, 1], [1, 1], [0, 2]]) {
        const to = i + dx + dy * w;
        if (x + dx >= 0 && x + dx < w && to < v.length) v[to] += part;
      }
    }
    return lit ? 1 : 0;
  });
}

function convert() {
  const s = size();
  if (!s || !source) return;
  const [w, h] = s;
  const c = Object.assign(document.createElement("canvas"), { width: w, height: h });
  const g = c.getContext("2d", { willReadFrequently: true })!;
  const scale = fit === "cover" ? Math.max(w / source.width, h / source.height) : Math.min(w / source.width, h / source.height);
  const [dw, dh] = fit === "stretch" ? [w, h] : [source.width * scale, source.height * scale];
  const place = (back: string) => {
    g.fillStyle = back;
    g.fillRect(0, 0, w, h);
    g.imageSmoothingQuality = "high";
    g.drawImage(source!, (w - dw) / 2, (h - dh) / 2, dw, dh);
    return g.getImageData(0, 0, w, h).data;
  };
  // a dark drawing on a transparent ground would vanish on a dark screen: that one gets a lit ground
  let px = place("#000");
  if (!px.some((v, i) => i % 4 < 3 && v > 64)) px = place("#fff");
  const more = ((level - MIDDLE) / MIDDLE) * 200;
  const luma = Float32Array.from({ length: w * h }, (_, i) => 0.2126 * px[i * 4] + 0.7152 * px[i * 4 + 1] + 0.0722 * px[i * 4 + 2] + more);
  base = toPixels(luma, w, dither);
}

async function pick(f: File) {
  if (f.size > MAX_FILE) return deps.say("File terlalu besar (maksimal 20 MB).", "err");
  const from = owner;
  const img = await createImageBitmap(f).catch(() => null); // of an animation the first picture
  if (!img || !img.width || !img.height) return deps.say("File ini bukan gambar yang bisa dibaca.", "err");
  if (from !== owner || !size()) return;
  // a large photo once in a handy size: the sliders convert it again on every step
  const scale = Math.min(1, 1024 / Math.max(img.width, img.height));
  const c = Object.assign(document.createElement("canvas"), { width: Math.max(1, Math.round(img.width * scale)), height: Math.max(1, Math.round(img.height * scale)) });
  c.getContext("2d")!.drawImage(img, 0, 0, c.width, c.height);
  img.close();
  reset();
  source = c;
  level = MIDDLE;
  convert();
  draw();
}

// ---- the page

function draw() {
  const s = size();
  if (!s || !deps) return;
  const [w, h] = s;
  const px = shown();
  const canvas = $<HTMLCanvasElement>("sc-canvas");
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const g = canvas.getContext("2d")!;
  const img = g.createImageData(w, h);
  for (let i = 0; i < w * h; i++) img.data.set(px?.[i] ? [235, 245, 255, 255] : [6, 7, 9, 255], i * 4);
  g.putImageData(img, 0, 0);
  canvas.style.aspectRatio = `${w} / ${h}`;
  $("sc-size").textContent = `${w} × ${h} titik, hitam putih`;

  const on = deps.live() && !deps.busy();
  const dirty = screenDirty();
  const off = (id: string, no: boolean) => ($<HTMLButtonElement>(id).disabled = no);
  const mark = (row: string, key: string, v: string, no: boolean) =>
    document.querySelectorAll<HTMLButtonElement>(`#${row} button`).forEach((b) => (b.classList.toggle("on", b.dataset[key] === v), (b.disabled = no)));
  mark("sc-pen", "pen", pen ? "1" : "0", !on);
  mark("sc-width", "width", String(width), !on);
  mark("sc-fit", "fit", fit, !source || !on);
  const slider = $<HTMLInputElement>("sc-level");
  slider.value = String(level);
  slider.disabled = !source || !on;
  paintRange(slider);
  const dots = $<HTMLInputElement>("sc-dither");
  dots.checked = dither;
  dots.disabled = !source || !on;
  canvas.classList.toggle("off", !on);
  off("sc-pick", !on);
  off("sc-invert", !on || !px);
  off("sc-clear", !on);
  off("sc-revert", !dirty || !on);
  off("sc-show", !dirty || !on);
  const issue = dirty ? "Tampilkan dulu gambarnya di mouse, lalu simpan permanen" : deps.keepIssue();
  off("sc-keep", !on || !!issue);
  $("sc-keep").title = issue;
  $("sc-dirty").textContent = dirty ? "Gambar ini belum ada di mouse." : failed ? `Gambar di mouse belum terbaca: ${failed}` : "";
  $("sc-dirty").classList.toggle("err", !dirty && !!failed);
}

async function send() {
  const px = shown();
  if (!px || !deps.live() || deps.busy()) return;
  const st = await deps.run("Mengirim gambar ke layar mouse…", () => deps.invoke<DevState>("set_mouse_screen", { picture: pack(px), profile: dev?.profile ?? null }));
  if (!st) return;
  mouse = px;
  reset();
  deps.onDev(st);
  deps.say("Gambar tampil di layar mouse.", "ok");
}

let last: [number, number] | null = null;
/** The pen from the last point to this one. */
function stroke(e: PointerEvent) {
  const s = size();
  if (!s) return; // unplugged while drawing
  const [w, h] = s;
  const r = $("sc-canvas").getBoundingClientRect();
  const to: [number, number] = [((e.clientX - r.left) / r.width) * w, ((e.clientY - r.top) / r.height) * h];
  const from = last ?? to;
  last = to;
  base ??= mouse ?? new Uint8Array(w * h);
  strokes ??= new Uint8Array(w * h);
  const v = (pen !== inverted ? 1 : 0) + 1;
  const steps = Math.max(1, Math.ceil(Math.hypot(to[0] - from[0], to[1] - from[1]) * 2));
  for (let i = 0; i <= steps; i++) {
    const [x, y] = [0, 1].map((k) => Math.floor(from[k] + ((to[k] - from[k]) * i) / steps - (width - 1) / 2));
    for (let dy = 0; dy < width; dy++)
      for (let dx = 0; dx < width; dx++) if (x + dx >= 0 && x + dx < w && y + dy >= 0 && y + dy < h) strokes[(y + dy) * w + x + dx] = v;
  }
  draw();
}

export function initScreen(d: Deps) {
  deps = d;
  const page = document.querySelector<HTMLElement>('.page[data-page="screen"]')!;
  const canvas = $<HTMLCanvasElement>("sc-canvas");
  page.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
    if (!b || b.disabled) return;
    const [w, h] = size() ?? [0, 0];
    if (b.dataset.pen) pen = b.dataset.pen === "1";
    else if (b.dataset.width) width = Number(b.dataset.width);
    else if (b.dataset.fit) (fit = b.dataset.fit as Fit), convert();
    else if (b.id === "sc-pick") return $<HTMLInputElement>("sc-file").click();
    else if (b.id === "sc-invert") inverted = !inverted;
    else if (b.id === "sc-clear") reset(), (base = new Uint8Array(w * h));
    else if (b.id === "sc-revert") reset();
    else if (b.id === "sc-show") return void send();
    else if (b.id === "sc-keep") return void deps.keep();
    draw();
  });
  page.addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id === "sc-level") level = Number(t.value);
    else if (t.id === "sc-dither") dither = t.checked;
    else return;
    convert();
    draw();
  });
  page.addEventListener("change", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id !== "sc-file") return;
    const f = t.files?.[0];
    t.value = ""; // the same file can be picked again
    if (f) void pick(f);
  });
  canvas.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !size() || !deps.live() || deps.busy()) return;
    canvas.setPointerCapture(e.pointerId);
    last = null;
    stroke(e);
  });
  canvas.addEventListener("pointermove", (e) => canvas.hasPointerCapture(e.pointerId) && stroke(e));
}
