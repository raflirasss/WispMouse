// Polling test: how many reports a second really reach this PC, next to what the mouse is set to. It ends by itself
// after five seconds of movement.
import { $ } from "../../core/dom";
import { rateOk, rates } from "../../core/limits";
import { app } from "../../core/state";
import { type Kind, setPad, type Tell, tiles, verdict } from "./parts";
import { AWAY, settingsOf, startRaw, stopRaw, type Tick } from "./raw";

/** A tenth of a second counts when the mouse moved for most of it. */
const MOVED_MS = 60;
/** This many of them end the test; with fewer than LEAST there is no result. */
const ENOUGH = 50;
const LEAST = 10;
const USUAL = [125, 250, 500, 1000, 2000, 4000, 8000];
const HOW = "Tes ini berjalan sekitar 5 detik dan hanya membaca, tidak ada yang diubah di mouse.";

let running = false;
let samples: number[] = [];
let tested: Pick<Tick, "id" | "supported"> = { id: "", supported: false };

const pad = $("poll-pad");
const fill = tiles($("poll-tiles"), ["Hasil", "Tertinggi", "Disetel"]);
const say = verdict($("poll-verdict"));
$("poll-chart").innerHTML = "<i></i>".repeat(ENOUGH) + "<u><span></span></u>";
const bars = [...$("poll-chart").querySelectorAll<HTMLElement>("i")];
const line = $("poll-chart").querySelector("u")!;
let tell: Tell = () => {};

/** What the tested mouse is set to. */
function setTo(): number | null {
  const s = settingsOf(tested);
  const hz = s && rates()[s.rate_idx - 1];
  return hz && rateOk(hz) ? hz : null;
}

/** Slow moments of the hand give fewer reports, so not the average: what the mouse keeps up for a quarter of the time. */
function result() {
  const hz = [...samples].sort((a, b) => a - b)[Math.floor(samples.length * 0.75)];
  const near = USUAL.find((u) => Math.abs(hz - u) <= u * 0.12);
  return near ?? Math.round(hz / 10) * 10;
}

/** What to say about `hz` reports a second. */
function judge(hz: number): [text: string, kind: Kind] {
  const set = setTo();
  if (!set) return [`PC ini menerima sekitar ${hz} laporan per detik dari mouse ini.`, ""];
  if (hz > set * 1.2) return [`PC ini menerima sekitar ${hz} Hz, lebih tinggi dari ${set} Hz yang disetel. Pilih lagi polling rate-nya di tab Mouse, lalu Terapkan.`, "warn"];
  if (hz >= set * 0.85) return [`Bagus: ${set} Hz benar-benar sampai ke PC ini.`, "ok"];
  const s = app.dev!.settings!;
  const dpi = s.dpi[s.active_stage - 1];
  if (set >= 2000 && dpi && dpi < 1600) return [`PC ini menerima sekitar ${hz} Hz dari ${set} Hz yang disetel. Di ${dpi} DPI gerakannya kurang rapat untuk laporan sebanyak itu: naikkan ke 1600 DPI atau lebih, lalu tes lagi.`, "warn"];
  return [`PC ini menerima sekitar ${hz} Hz dari ${set} Hz yang disetel. Coba lagi dengan gerakan lebih cepat. Kalau tetap rendah, dekatkan dongle, colok langsung ke PC (bukan lewat hub), atau matikan mode hemat baterai di mouse.`, "warn"];
}

function draw() {
  const set = setTo();
  const best = Math.max(0, ...samples);
  const done = !running && samples.length >= LEAST;
  const top = Math.max(best, set ?? 0, 1) * 1.1;
  fill(0, done ? `${result()} Hz` : "–", "yang bisa dipertahankan");
  fill(1, samples.length ? `${Math.round(best)} Hz` : "–", "dalam 0,1 detik");
  fill(2, set ? `${set} Hz` : "–", set ? "di mouse ini" : app.dev?.mice?.length ? "ada lebih dari satu mouse" : "tidak terbaca");
  bars.forEach((b, i) => {
    b.style.height = `${((samples[i] ?? 0) / top) * 100}%`;
    b.dataset.tip = samples[i] ? `${Math.round(samples[i])} Hz` : "";
  });
  line.hidden = !set || !samples.length;
  line.style.bottom = `${((set ?? 0) / top) * 100}%`;
  line.firstElementChild!.textContent = `${set} Hz`;
  // the middle of the last three: one number that does not dance
  const now = samples.slice(-3).sort((a, b) => a - b)[Math.min(1, samples.length - 1)];
  if (running) setPad(pad, now ? `${Math.round(now)} Hz` : "Gerakkan mouse", "putar cepat, jangan berhenti", true, samples.length / ENOUGH);
  else setPad(pad, done ? "Tes lagi" : "Mulai tes", "lalu putar-putar mouse dengan cepat");
}

function reset() {
  samples = [];
  tested = { id: "", supported: false };
  tell(null);
  say(HOW);
  draw();
}

async function start() {
  if (running) return;
  reset();
  running = true;
  say("Putar-putar mouse dengan cepat sampai kotaknya penuh. Klik atau tekan Esc untuk berhenti.");
  draw();
  if (!(await startRaw(15, onTick))) (running = false), reset();
}

function finish(why: Tick["done"]) {
  running = false;
  if (samples.length >= LEAST) {
    const hz = result();
    const [text, kind] = judge(hz);
    say(text, kind);
    tell({ kind, short: `${hz} Hz`, text });
  } else {
    samples = [];
    if (why === "away") say(AWAY, "warn");
    else if (why === "time") say("Gerakannya kurang. Coba lagi, dan putar mouse terus sampai tes selesai.", "warn");
    else say(HOW);
  }
  draw();
}

function onTick(t: Tick) {
  if (t.id && t.id !== tested.id) (samples = []), (tested = { id: t.id, supported: t.supported }); // another mouse moves more
  if (t.ms >= MOVED_MS) samples.push((t.n / t.ms) * 1000);
  if (t.done) return finish(t.done);
  if (samples.length >= ENOUGH) return stopRaw(), finish("stop");
  draw();
}

/** Another polling rate or mouse: the numbers of the last test are not about it. */
let was = "";
export function renderPoll() {
  if (running) return;
  const now = JSON.stringify([app.dev?.caps?.id, app.dev?.settings?.rate_idx, app.dev?.connected, app.dev?.mice?.length]);
  if (now !== was) (was = now), reset();
}

export function initPoll(t: Tell) {
  tell = t;
  pad.addEventListener("click", start);
  return reset;
}
