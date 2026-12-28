// Double-click test: a worn switch makes two clicks of one press.
import { $ } from "../../core/dom";
import { numLocale } from "../../i18n";
import { BUTTONS, num, type Tell, tiles, verdict } from "./parts";

/** Two presses of the same button closer than this are almost certainly switch chatter, not a person. */
const CHATTER_MS = 80;
/** Clicks for a result. */
const ENOUGH = 20;

/** Finished tests, newest last, kept on this PC: shows whether a switch starts to chatter over time. */
const HIST_KEY = "spirit-tests";
const HIST_MAX = 12;
type TestRun = { t: number; presses: number; chatter: number; fastest: number | null };
let runId = 0; // this test's entry in the history (0 = not saved yet)

let presses = 0;
let chatter: { button: number; ms: number }[] = [];
let fastest = Infinity;
let last: Record<number, number> = {};
let tell: Tell = () => {};

const pad = $("pad");
const fill = tiles($("test-tiles"), ["Klik", "Klik ganda < 80 ms", "Jeda tercepat"]);
const say = verdict($("verdict"));

/** The connected mouse has a debounce setting in Wispmouse (the advice points at it only then). */
export let debounceAdvice = true;
export function setDebounceAdvice(on: boolean) {
  if (on === debounceAdvice) return;
  debounceAdvice = on;
  show(); // a verdict already on screen follows the mouse that is connected now
}

function loadHist(): TestRun[] {
  try {
    return JSON.parse(localStorage.getItem(HIST_KEY) || "[]");
  } catch {
    return [];
  }
}

function saveRun() {
  const list = loadHist().filter((r) => r.t !== runId);
  runId ||= Date.now();
  list.push({ t: runId, presses, chatter: chatter.length, fastest: Number.isFinite(fastest) ? fastest : null });
  localStorage.setItem(HIST_KEY, JSON.stringify(list.slice(-HIST_MAX)));
}

function renderHist() {
  const list = loadHist();
  if (!list.length) return void ($("test-hist").innerHTML = "");
  const day = (t: number) => new Date(t).toLocaleDateString(numLocale(), { day: "numeric", month: "short" });
  const rows = list
    .slice(-5)
    .reverse()
    .map((r) => `<li class="${r.chatter ? "warn" : "ok"}"><span>${day(r.t)}</span><b>${r.chatter ? `${num(r.chatter)} klik ganda` : "aman"}</b><small>${num(r.presses)} klik</small></li>`)
    .join("");
  // a switch that was clean before and chatters now is wearing out
  const now = list[list.length - 1];
  const cleanBefore = list.slice(0, -1).some((r) => !r.chatter);
  const trend = now.chatter && cleanBefore ? `<p class="trend">Dulu aman, sekarang ada klik ganda: switch mungkin mulai aus.</p>` : "";
  $("test-hist").innerHTML = `<h3>Riwayat tes</h3><ul>${rows}</ul>${trend}`;
}

function show() {
  const n = chatter.length;
  fill(0, num(presses), "kiri, kanan, atau tengah");
  fill(1, num(n), chatter.slice(-3).map((c) => `${BUTTONS[c.button]} ${c.ms} ms`).join(" · "));
  fill(2, Number.isFinite(fastest) ? `${fastest} ms` : "–", "antara dua klik tombol yang sama");
  if (presses < ENOUGH) say(`Klik minimal 20 kali dulu (${presses}/20). Klik biasa atau double-click seperti di Windows.`);
  else {
    const text = !n
      ? debounceAdvice ? "Aman: tidak ada klik ganda yang tidak wajar. Debounce sekarang sudah cukup." : "Aman: tidak ada klik ganda yang tidak wajar."
      : debounceAdvice
        ? `Terdeteksi ${n} klik ganda sangat cepat (switch "chattering"). Naikkan debounce 2–4 ms di tab Mouse, lalu tes lagi.`
        : `Terdeteksi ${n} klik ganda sangat cepat (switch "chattering"). Debounce mouse ini belum bisa diatur dari Wispmouse; kalau terus terjadi, switch-nya perlu dibersihkan atau diganti.`;
    say(text, n ? "warn" : "ok");
    tell({ kind: n ? "warn" : "ok", short: n ? `${num(n)} klik ganda` : "aman", text });
    saveRun(); // the same test keeps updating its one entry
  }
  renderHist();
}

function reset() {
  runId = 0; // the next test is a new entry
  presses = 0;
  chatter = [];
  fastest = Infinity;
  last = {};
  tell(null);
  show();
}

export function initDouble(t: Tell) {
  tell = t;
  pad.addEventListener("pointerdown", (e) => {
    if (e.button > 2) return;
    e.preventDefault();
    presses++;
    if (last[e.button] != null) {
      const ms = Math.round(e.timeStamp - last[e.button]);
      fastest = Math.min(fastest, ms);
      if (ms < CHATTER_MS) chatter.push({ button: e.button, ms });
    }
    last[e.button] = e.timeStamp;
    pad.classList.remove("hit");
    void pad.offsetWidth;
    pad.classList.add("hit");
    show();
  });
  pad.addEventListener("contextmenu", (e) => e.preventDefault());
  pad.addEventListener("mousedown", (e) => e.button === 1 && e.preventDefault()); // no autoscroll on middle click
  $("test-reset").addEventListener("click", reset);
  return reset;
}
