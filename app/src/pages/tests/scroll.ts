// Wheel test: a worn wheel now and then sends a step the other way. The user turns it one way, then the other; every
// step against the turn is a jump. Which way comes first does not matter, so a reversed scroll setting is no problem.
import { $ } from "../../core/dom";
import { num, setPad, type Tell, tiles, verdict } from "./parts";
import { AWAY, startRaw, stopRaw, type Tick } from "./raw";

/** Notches per turn, and the fewest in all for a result. */
const GOAL = 30;
const LEAST = 20;
/** Ticks without the wheel: the first turn has really ended. */
const REST = 3;
/** This many more steps the old way than the new one: the user has not turned around yet. */
const ASTRAY = 5;
const HOW = "Scroll sekali jalan seperti biasa, tidak perlu cepat. Arah mana dulu boleh.";

let running = false;
/** The notches of both turns: 1 forward, -1 back. */
let turns: number[][] = [[], []];
let second = false;
let rest = 0;
let rested = false;
/** What the wheel sent in one direction in a row. A finer wheel sends parts of a notch, and a small swing back on it is
 *  the finger, not a fault: only a whole notch counts. */
let run = 0;
let tell: Tell = () => {};

const pad = $("scroll-pad");
const fill = tiles($("scroll-tiles"), ["Arah pertama", "Arah sebaliknya", "Loncat balik"]);
const say = verdict($("scroll-verdict"));
$("scroll-steps").innerHTML = "<i></i>".repeat(GOAL * 2);
const cells = [...$("scroll-steps").children];

/** The first turn goes the way most of its notches went, the second one the other way; the rest are jumps. */
const way = (k: number): number => (k ? -way(0) : turns[0].reduce((a, b) => a + b, 0) >= 0 ? 1 : -1);
const good = (k: number) => turns[k].filter((d) => d === way(k)).length;
const jumps = () => turns.reduce((n, t, k) => n + t.length - good(k), 0);

function step(d: number) {
  if (Math.sign(d) !== Math.sign(run)) run = 0;
  const before = Math.trunc(run / 120);
  run += d;
  for (let k = Math.abs(Math.trunc(run / 120) - before); k > 0; k--) notch(Math.sign(d));
}

function notch(d: number) {
  if (!second) {
    turns[0].push(d);
    if (good(0) >= GOAL) (second = true), (rest = 0), (rested = false);
    return;
  }
  // the wheel still runs out, or the user has not turned around
  if (!turns[1].length && (!rested || d === way(0))) return;
  turns[1].push(d);
  if (turns[1].length - 2 * good(1) >= ASTRAY) turns[1] = [];
}

function draw() {
  const [a, b] = [good(0), good(1)];
  const n = jumps();
  fill(0, `${a} / ${GOAL}`, "langkah scroll");
  fill(1, `${b} / ${GOAL}`, "langkah scroll");
  fill(2, a + b ? num(n) : "–", "langkah ke arah yang salah");
  // one cell per notch; a jump marks the notch it came with
  const bad = new Set<number>();
  turns.forEach((t, k) => {
    let at = 0;
    for (const d of t) d === way(k) ? at++ : bad.add(k * GOAL + Math.min(at, GOAL - 1));
  });
  cells.forEach((c, i) => {
    const full = i < GOAL ? i < a : i - GOAL < b;
    c.className = bad.has(i) ? "bad" : full ? "full" : "";
  });
  if (!running) setPad(pad, a + b >= LEAST ? "Tes lagi" : "Mulai tes", "lalu scroll terus ke satu arah");
  else if (!second) setPad(pad, "Scroll terus", "ke satu arah saja", true, a / GOAL / 2);
  else setPad(pad, "Sekarang balik", "scroll ke arah sebaliknya", true, (GOAL + b) / GOAL / 2);
}

function reset() {
  (turns = [[], []]), (second = false), (rest = 0), (rested = false), (run = 0);
  tell(null);
  say(HOW);
  draw();
}

async function start() {
  if (running) return;
  reset();
  running = true;
  say("Scroll ke satu arah sampai diminta berbalik. Klik atau tekan Esc untuk berhenti.");
  draw();
  if (!(await startRaw(60, onTick))) (running = false), reset();
}

function onTick(t: Tick) {
  t.wheel.forEach(step);
  rest = t.wheel.length ? 0 : rest + 1;
  rested ||= rest >= REST;
  if (t.done) return finish(t.done);
  if (good(1) >= GOAL) return stopRaw(), finish("stop");
  draw();
}

function finish(why: Tick["done"]) {
  running = false;
  const n = jumps();
  if (good(0) + good(1) < LEAST) {
    reset();
    if (why === "away") say(AWAY, "warn");
    else if (why !== "esc") say("Scroll-nya kurang. Coba lagi, dan scroll terus sampai tes selesai.", "warn");
    return;
  }
  const text = !n
    ? "Aman: scroll tidak pernah loncat ke arah sebaliknya."
    : n === 1
      ? "Scroll loncat balik sekali. Tes sekali lagi untuk memastikan."
      : `Scroll loncat balik ${n} kali. Biasanya scroll-nya kotor atau mulai aus: coba semprot celahnya dengan udara bertekanan, lalu tes lagi.`;
  say(text, n ? "warn" : "ok");
  tell({ kind: n ? "warn" : "ok", short: n ? `${n}× loncat balik` : "aman", text });
  draw();
}

export function initScroll(t: Tell) {
  tell = t;
  pad.addEventListener("click", start);
  return reset;
}
