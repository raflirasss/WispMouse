// Hold test: a worn switch lets go for a moment while the finger still presses. That breaks off dragging and stops the
// fire in games, and the double-click test does not always see it.
import { $ } from "../../core/dom";
import { debounceAdvice } from "./double";
import { BUTTONS, type Found, num, setPad, type Tell, tiles, verdict } from "./parts";

const HOLD_MS = 5000;
/** The same button down again this soon after it came up: the switch let go, not the finger. */
const SLIP_MS = 150;
const HOW = "Tombol mana saja bisa dites. Klik kiri paling sering aus, jadi mulai dari situ.";

let button = 0;
let from = 0;
/** When the button came up; 0 while it is down. */
let up = 0;
/** The last time any button came up: a finger that lets go late does not start a new test. */
let last = -SLIP_MS;
let slips: number[] = [];
/** Buttons that let go: still the result after another button turned out fine. */
const bad = new Map<number, Found>();
let timer = 0;
let tell: Tell = () => {};

const pad = $("hold-pad");
const fill = tiles($("hold-tiles"), ["Tombol", "Ditahan", "Lepas sendiri"]);
const say = verdict($("hold-verdict"));
const secs = (ms: number) => num(Math.min(ms, HOLD_MS) / 1000, 1);

function draw(ms: number) {
  fill(0, ms ? BUTTONS[button] : "–", "yang dites");
  fill(1, ms ? `${secs(ms)} dtk` : "–", "dari 5 detik");
  fill(2, ms ? `${slips.length}×` : "–", slips.slice(-3).map((g) => `${g} ms`).join(" · ") || "saat masih ditahan");
  if (timer) setPad(pad, `${secs(ms)} dtk`, "tahan terus, geser mouse pelan", true, ms / HOLD_MS);
  else setPad(pad, ms ? "Tahan lagi" : "Tekan dan tahan", ms ? "coba juga tombol lain" : "sampai 5 detik");
}

function finish(ms: number) {
  clearInterval(timer);
  timer = 0;
  const name = BUTTONS[button];
  const n = slips.length;
  draw(ms);
  if (!n && ms < HOLD_MS) return say(`Baru ${secs(ms)} detik. Tahan terus sampai 5 detik.`);
  const text = !n
    ? `Aman: tombol ${name} tertahan 5 detik tanpa lepas sendiri.`
    : debounceAdvice
      ? `Tombol ${name} lepas sendiri ${n} kali saat ditahan. Naikkan debounce 2–4 ms di tab Mouse, lalu tes lagi. Kalau tetap terjadi, switch-nya mulai aus.`
      : `Tombol ${name} lepas sendiri ${n} kali saat ditahan. Switch-nya kotor atau mulai aus.`;
  const found: Found = { kind: n ? "warn" : "ok", short: n ? `lepas ${n}× (${name})` : "aman", text };
  say(text, found.kind);
  n ? bad.set(button, found) : bad.delete(button);
  tell([...bad.values()][0] ?? found);
}

function reset() {
  clearInterval(timer);
  timer = 0;
  slips = [];
  bad.clear();
  tell(null);
  say(HOW);
  draw(0);
}

function start(e: MouseEvent) {
  e.preventDefault();
  if (timer || e.button >= BUTTONS.length || performance.now() - last < SLIP_MS * 2) return;
  (button = e.button), (from = performance.now()), (up = 0), (slips = []);
  say("Tahan terus sampai 5 detik.");
  timer = window.setInterval(() => {
    const now = performance.now();
    if (up && now - up > SLIP_MS) finish(up - from);
    else if (now - from >= HOLD_MS) finish(HOLD_MS);
    else draw(now - from);
  }, 50);
  draw(1);
}

export function initHold(t: Tell) {
  tell = t;
  pad.addEventListener("mousedown", start);
  pad.addEventListener("contextmenu", (e) => e.preventDefault());
  // while it runs the pointer may be anywhere on the page: a slip there must not press something
  window.addEventListener("mousedown", (e) => {
    if (!timer) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.button !== button || !up) return;
    slips.push(Math.round(performance.now() - up));
    up = 0;
  }, true);
  window.addEventListener("mouseup", (e) => {
    last = performance.now();
    if (timer && e.button === button) up = last;
  }, true);
  for (const kind of ["click", "auxclick", "contextmenu"] as const)
    window.addEventListener(kind, (e) => {
      if (timer) e.preventDefault(), e.stopPropagation();
    }, true);
  window.addEventListener("blur", () => timer && !up && (up = performance.now()));
  return reset;
}
