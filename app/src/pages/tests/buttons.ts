// Button test: every button of the mouse lights up on the drawing while it is pressed. One that stays dark is dead, one
// that stays lit is stuck.
import { mouseSvg, type Part } from "../../buttons/mouseshape";
import { mouseNow } from "../../buttons/report-guide";
import { listen } from "../../core/api";
import { $ } from "../../core/dom";
import { app } from "../../core/state";
import type { Try } from "../mousereport";
import { type Tell, verdict } from "./parts";

const NAMES: Partial<Record<Part, string>> = {
  left: "Kiri", right: "Kanan", middle: "Tengah", up: "Scroll atas", down: "Scroll bawah", front: "Samping depan", back: "Samping belakang", dpi: "Tombol DPI",
};
/** What `MouseEvent.button` is called in a `Try`. */
const SENT = ["left", "middle", "right", "back", "forward"];
/** Held this long, a button could be stuck. */
const STUCK_MS = 4000;

let tries: Try[] = [];
let drawn = "";
/** How often each was pressed, by what Windows gets from it. */
let count: Record<string, number> = {};
/** Buttons that are down now, with the timer that calls them stuck. */
const down = new Map<string, number>();
const stuck = new Set<string>();
let dpiNow = "";
let tell: Tell = () => {};
let shows = () => false;

const stage = $("keys-stage");
const say = verdict($("keys-verdict"));

/** The drawing and the list, for the mouse and the button functions of now. */
function build() {
  const m = mouseNow();
  const all: Try[] = [{ part: "left", sends: "left" }, ...m.tries];
  // two buttons with the same function sound the same: only the first one can be told
  const list = all.map((t, i) => (all.findIndex((o) => o.sends === t.sends) < i ? { ...t, sends: null } : t));
  const key = JSON.stringify([m.shape, list]);
  if (key === drawn) return false;
  drawn = key;
  tries = list;
  const slots = Object.fromEntries(tries.map((t, i) => [t.part, i]));
  // ids of its own: the drawing on the Tombol page has the same ones
  const svg = mouseSvg(m.shape, slots, tries.map((t, i) => ({ part: t.part, slot: i, n: i + 1 })), "").replace(/(id="|url\(#)ms-/g, "$1mt-");
  stage.innerHTML = `<svg class="ms-svg mr-svg mt-svg" viewBox="0 0 200 212" aria-hidden="true">${svg}</svg>`;
  $("keys-list").innerHTML = tries.map((t) => `<li data-key="${t.part}"><i></i><b>${NAMES[t.part]}</b><small></small></li>`).join("");
  return true;
}

function draw() {
  if (!tries.length) return; // not on screen yet
  for (const t of tries) {
    const n = t.sends ? (count[t.sends] ?? 0) : 0;
    const now = !!t.sends && down.has(t.sends);
    const li = $("keys-list").querySelector<HTMLElement>(`[data-key="${t.part}"]`)!;
    for (const el of [li, ...stage.querySelectorAll(`[data-part="${t.part}"]`)]) el.classList.toggle("ok", n > 0), el.classList.toggle("down", now);
    li.classList.toggle("other", !t.sends);
    li.querySelector("small")!.textContent = !t.sends ? "fungsinya diganti" : t.sends === "dpi" ? (n ? "terbaca" : "opsional") : n ? `${n}×` : "";
  }
  // Windows never hears the DPI button and not every mouse tells the app, so it is not asked for
  const asked = tries.filter((t) => t.sends && t.sends !== "dpi");
  const quiet = asked.filter((t) => !count[t.sends!]).map((t) => NAMES[t.part]!);
  const held = asked.filter((t) => stuck.has(t.sends!)).map((t) => NAMES[t.part]!);
  const read = `${asked.length - quiet.length} dari ${asked.length}`;
  if (held.length) {
    const text = `Masih tertekan: ${held.join(", ")}. Kalau sudah kamu lepas, tombolnya nyangkut.`;
    say(text, "warn");
    tell({ kind: "warn", short: "ada yang nyangkut", text });
  } else if (!quiet.length) {
    const text = "Aman: semua tombol terbaca, dan tidak ada yang nyangkut.";
    say(text, "ok");
    tell({ kind: "ok", short: `${read} terbaca`, text });
  } else if (quiet.length < asked.length) {
    const text = `Belum terbaca: ${quiet.join(", ")}. Kalau sudah ditekan tapi tetap gelap, tombolnya bermasalah. Kalau tidak ada di mouse-mu, abaikan saja.`;
    say(text);
    tell({ kind: "warn", short: `${read} terbaca`, text, going: true });
  } else say("Tekan semua tombol satu per satu, termasuk scroll ke atas dan ke bawah.");
}

function press(what: string) {
  count[what] = (count[what] ?? 0) + 1;
  draw();
}

function release(what: string) {
  clearTimeout(down.get(what));
  stuck.delete(what);
  if (down.delete(what)) draw();
}

function reset() {
  count = {};
  for (const t of down.values()) clearTimeout(t);
  down.clear();
  stuck.clear();
  tell(null);
  draw();
}

/** Another mouse or other button functions: draw it again, and start over. */
export function renderButtonTest() {
  if (!shows()) return void (dpiNow = "");
  if (build()) reset();
  // the DPI button: the mouse shows another DPI
  const s = app.dev?.settings;
  const now = s ? `${s.active_stage}:${s.dpi[s.active_stage - 1]}` : dpiNow;
  if (dpiNow && now !== dpiNow) press("dpi");
  dpiNow = now;
}

/** `visible`: this test is the one on screen. */
export function initButtons(t: Tell, visible: () => boolean) {
  tell = t;
  shows = visible;
  stage.addEventListener("mousedown", (e) => {
    e.preventDefault(); // no autoscroll on the middle button, no "back" on the side ones
    const what = SENT[e.button];
    if (!what) return;
    clearTimeout(down.get(what));
    down.set(what, window.setTimeout(() => (stuck.add(what), draw()), STUCK_MS));
    press(what);
  });
  window.addEventListener("mouseup", (e) => {
    if (down.has(SENT[e.button])) e.preventDefault(), release(SENT[e.button]);
  });
  window.addEventListener("blur", () => [...down.keys()].forEach(release)); // the other window hears them come up
  stage.addEventListener("contextmenu", (e) => e.preventDefault());
  let turning = 0;
  stage.addEventListener("wheel", (e) => {
    e.preventDefault();
    e.stopPropagation(); // the page does not glide
    if (!e.deltaY) return;
    const way = e.deltaY < 0 ? "up" : "down";
    stage.firstElementChild!.setAttribute("data-do", way);
    clearTimeout(turning);
    turning = window.setTimeout(() => stage.firstElementChild!.removeAttribute("data-do"), 400);
    press(way);
  }, { passive: false });
  listen("dpi-button", () => shows() && press("dpi"));
  $("keys-reset").addEventListener("click", reset);
  return reset;
}
