// Clicks per second, for fun. The best score is kept on this PC.
import { $ } from "../../core/dom";
import { choices, num, setPad, type Tell, tiles, verdict } from "./parts";

const BEST_KEY = "spirit-cps";
/** Clicks after the end still belong to the test that is over. */
const COOL_MS = 1200;
const HOW = "Waktunya mulai jalan dari klik pertama.";

let secs = 5;
let n = 0;
let from = 0;
let ended = -COOL_MS;
let timer = 0;
let best: Record<number, number> = {};
let tell: Tell = () => {};

const pad = $("speed-pad");
const fill = tiles($("speed-tiles"), ["Klik", "Per detik", "Rekor"]);
const say = verdict($("speed-verdict"));

function draw() {
  const gone = timer ? (performance.now() - from) / 1000 : 0;
  const done = !timer && n > 0;
  fill(0, n ? num(n) : "–", `dalam ${secs} detik`);
  fill(1, done ? num(n / secs, 1) : "–", "rata-rata");
  fill(2, best[secs] ? num(best[secs], 1) : "–", `klik per detik, tes ${secs} detik`);
  if (timer) setPad(pad, num(n), `${num(Math.max(0, secs - gone), 1)} detik lagi`, true, gone / secs);
  else setPad(pad, done ? "Klik untuk ulang" : "Klik untuk mulai", "lalu klik secepat mungkin");
}

function finish() {
  clearInterval(timer);
  timer = 0;
  ended = performance.now();
  const rate = n / secs;
  const record = rate > (best[secs] ?? 0);
  const text = record ? `Rekor baru: ${num(rate, 1)} klik per detik!` : `${num(rate, 1)} klik per detik. Rekormu ${num(best[secs], 1)}.`;
  if (record) localStorage.setItem(BEST_KEY, JSON.stringify((best = { ...best, [secs]: rate })));
  say(text, record ? "ok" : "");
  tell({ kind: "", short: `${num(rate, 1)} per detik`, text });
  draw();
}

function reset() {
  clearInterval(timer);
  timer = 0;
  n = 0;
  tell(null);
  say(HOW);
  draw();
}

export function initSpeed(t: Tell) {
  tell = t;
  try {
    best = JSON.parse(localStorage.getItem(BEST_KEY) || "{}");
  } catch {
    // a damaged score starts over
  }
  choices($("speed-secs"), [5, 10], "dtk", secs, (s) => ((secs = s), reset()));
  pad.addEventListener("mousedown", (e) => {
    e.preventDefault();
    if (e.button > 2 || (!timer && performance.now() - ended < COOL_MS)) return;
    if (timer && performance.now() - from >= secs * 1000) return finish(); // the timer looks only ten times a second
    if (!timer) {
      reset();
      from = performance.now();
      say("Terus klik!");
      timer = window.setInterval(() => (performance.now() - from >= secs * 1000 ? finish() : draw()), 100);
    }
    n++;
    draw();
  });
  pad.addEventListener("contextmenu", (e) => e.preventDefault());
  return reset;
}
