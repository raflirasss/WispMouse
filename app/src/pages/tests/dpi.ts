// Real DPI: the counts the mouse sends over a known distance on a ruler. Pointer speed and acceleration of Windows play
// no part in it, because these are the counts of the mouse itself.
import { $ } from "../../core/dom";
import { app } from "../../core/state";
import { choices, type Kind, num, setPad, type Tell, tiles, verdict } from "./parts";
import { AWAY, settingsOf, startRaw, type Tick } from "./raw";

/** Less than this is a click, not a measurement (3 mm at 800 DPI). */
const LEAST = 100;
const HOW = "Hanya membaca, tidak ada yang diubah di mouse.";

let running = false;
let cm = 10;
let counts = 0;
let runs: number[] = [];
let tested: Pick<Tick, "id" | "supported"> = { id: "", supported: false };
let tell: Tell = () => {};

const pad = $("dpi-pad");
const fill = tiles($("dpi-tiles"), ["DPI asli", "Disetel", "Selisih"]);
const say = verdict($("dpi-verdict"));

function setTo(): number | null {
  const s = settingsOf(tested);
  return s?.dpi[s.active_stage - 1] || null;
}

/** The middle one, so a single slip of the hand does not count. */
const result = () => Math.round([...runs].sort((a, b) => a - b)[runs.length >> 1] / 10) * 10;
const percent = (r: number) => `${r > 1 ? "+" : r < 1 ? "−" : ""}${num(Math.abs(r - 1) * 100, 1)}%`;

function judge(dpi: number): [text: string, kind: Kind] {
  const set = setTo();
  if (!set) return [`DPI aslinya sekitar ${dpi}.`, ""];
  const off = Math.abs(dpi / set - 1);
  if (off <= 0.06) return [`Sesuai: DPI aslinya sekitar ${dpi}, dekat dengan ${set} yang disetel. Beda beberapa persen itu biasa.`, "ok"];
  if (off <= 0.25) return [`DPI aslinya sekitar ${dpi}, bukan ${set}. Ukur sekali lagi untuk memastikan. Kalau hasilnya sama, pakai ${dpi} di kalkulator Sensitivitas.`, "warn"];
  return [`Hasilnya jauh dari ${set} DPI yang disetel. Pastikan gesernya tepat ${cm} cm dan mouse tidak terangkat, lalu ukur lagi.`, "warn"];
}

function draw() {
  const set = setTo();
  const dpi = runs.length && !running ? result() : 0;
  fill(0, dpi ? `≈ ${dpi}` : "–", runs.length > 1 ? `nilai tengah dari ${runs.length} ukuran` : "dari jarak penggaris");
  fill(1, set ? String(set) : "–", set ? "di mouse ini" : app.dev?.mice?.length ? "ada lebih dari satu mouse" : "tidak terbaca");
  fill(2, dpi && set ? percent(dpi / set) : "–", "dari yang disetel");
  if (running) setPad(pad, `${num(counts)} titik`, `geser lurus ${cm} cm, lalu klik`, true);
  else setPad(pad, runs.length ? "Ukur lagi" : "Mulai ukur", runs.length ? "makin sering, makin akurat" : "dari angka 0 di penggaris");
}

function reset() {
  runs = [];
  tested = { id: "", supported: false };
  tell(null);
  say(HOW);
  draw();
}

async function start() {
  if (running) return;
  running = true;
  counts = 0;
  say(`Geser mouse lurus ${cm} cm di samping penggaris tanpa mengangkatnya, lalu klik. Esc untuk batal.`);
  draw();
  if (!(await startRaw(60, onTick))) (running = false), reset();
}

function onTick(t: Tick) {
  if (t.id && t.id !== tested.id) (runs = []), (tested = { id: t.id, supported: t.supported });
  if (t.done !== "esc") counts = Math.round(Math.hypot(t.x, t.y));
  if (t.done) finish(t.done);
  draw();
}

function finish(why: Tick["done"]) {
  running = false;
  if (why === "click" && counts >= LEAST) runs.push(counts / (cm / 2.54));
  else if (why === "away") return say(AWAY, "warn");
  else if (why !== "esc") return say(why === "time" ? "Waktunya habis. Klik di angka 0, geser, lalu klik lagi." : "Mouse-nya belum bergeser. Klik di angka 0, geser, lalu klik lagi.", "warn");
  if (!runs.length) return say(HOW);
  const [text, kind] = judge(result());
  say(text, kind);
  tell({ kind, short: `≈ ${result()} DPI`, text });
}

/** Another DPI or mouse: what was measured is not about it. */
let was = "";
export function renderDpi() {
  if (running) return;
  const s = app.dev?.settings;
  const now = JSON.stringify([app.dev?.caps?.id, s?.active_stage, s?.dpi[s.active_stage - 1], app.dev?.connected, app.dev?.mice?.length]);
  if (now !== was) (was = now), reset();
}

export function initDpi(t: Tell) {
  tell = t;
  choices($("dpi-cm"), [5, 10, 20], "cm", cm, (n) => ((cm = n), draw()));
  pad.addEventListener("click", start);
  return reset;
}
