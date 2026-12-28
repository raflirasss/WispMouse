// "Salin laporan mouse": a short guide that records while the user follows it, so nobody has to explain what to press.
// 1 move the mouse and click left, 2 press every other button once, 3 say what is wrong and repeat it, then the text goes
// on the clipboard as a file. The guide only listens: Rust says which mouse was pressed ("mouse-press"); nothing on the
// mouse is changed. Rust also keeps the recording and its time limit, because the window can be closed and rebuilt while it
// runs; the bar above the page is what is left of the guide then. Nothing is sent anywhere.
import { $ } from "../core/dom";
import { invoke, listen } from "../core/api";
import { mouseSvg, type Part, type Tag } from "../buttons/mouseshape";
import type { Shape } from "../buttons/shapes";
import { play } from "../widgets/sound";
import { numLocale, tr } from "../i18n";
import type { DevState } from "../core/types";

/** One button to try. `sends`: what Windows gets from it ("dpi" = only the driver hears it, null = it has another function now). */
export type Try = { part: Part; sends: string | null };
/** What can be wrong, and the tab where it is repeated ("" = stay). */
export type Problem = { name: string; tab: string };
/** The connected mouse, or what is likely for one Wispmouse does not know. No `problems`: it can't be set, so no third step. */
export type MouseNow = { shape: Shape; tries: Try[]; problems: Problem[]; state: DevState | null };

type RecState = { state: "idle" | "recording" | "done"; secs: number; max_secs: number; ended?: "user" | "time" | "size" | null };
type Press = { id: string; what: string };
type Mark = "ok" | "deaf" | "none" | "other";
type App = { say: (text: string, kind?: "ok" | "err" | "info") => void; mouse: () => MouseNow; go: (tab: string) => void };

const ASK: Partial<Record<Part, [chip: string, ask: string]>> = {
  left: ["Klik kiri", "Klik kiri"],
  right: ["Kanan", "Klik kanan"],
  middle: ["Tengah", "Tekan scroll ke dalam"],
  up: ["Scroll atas", "Putar scroll ke atas"],
  down: ["Scroll bawah", "Putar scroll ke bawah"],
  front: ["Samping depan", "Tekan tombol samping depan"],
  back: ["Samping belakang", "Tekan tombol samping belakang"],
  dpi: ["Tombol DPI", "Tekan tombol DPI 2 kali"],
};
const SAID: Record<Mark, string> = { ok: "ok", deaf: "DITEKAN, TIDAK TERBACA", none: "tidak ada tombolnya", other: "fungsinya diganti, tidak dites" };
/** Nothing heard for this long: say what to do. */
const SLOW_MS = 6000;

const fold = (s: string) => s.trim().replace(/\s+/g, " ");

/**
 * The report in the language of the window: Rust writes it in Indonesian, line by line (replay.rs reads both).
 * The recorded traffic is long and mostly bytes, so there only the words around them are looked up.
 */
const inLang = (text: string) =>
  numLocale() === "id-ID" ? text : text.split("\n").map((l) => {
    if (!/^\d+ (==|\w+ K\d)/.test(l)) return tr(l);
    return l
      .replace(/== (.+) ==$/, (_, what) => `== ${tr(what)} ==`)
      .replace(/ -> GAGAL: (.+?)( x\d+)?$/, (_, why, times = "") => ` -> FAILED: ${tr(why)}${times}`)
      .replace(/ -> kosong(?= x\d+$|$)/, " -> empty")
      .replace(/\[disembunyikan, (\d+) byte\]/g, "[hidden, $1 bytes]");
  }).join("\n");
let app: App;
/** The DPI in use, to notice the DPI button by what it does. */
let dpiNow = "";
const dpiOf = (d: DevState | null) => (d?.settings ? `${d.settings.active_stage}:${d.settings.dpi[d.settings.active_stage - 1]}` : dpiNow);

// ---------------------------------------------------------------- the recording and its bar

let rec: RecState = { state: "idle", secs: 0, max_secs: 180 };
let since = 0; // performance.now() at second 0
let timer = 0;
let tested = ""; // what the guide saw, for the top of the report
let trouble = "";
let story = ""; // what the user typed: still there when the sheet is closed and opened again

/** The bar is for a recording without the sheet over it. */
function showBar() {
  const bar = rec.state !== "idle" && !sheet;
  document.body.classList.toggle("recording", bar);
  $("rec-bar").hidden = !bar;
}

const mmss = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

function tick() {
  const s = Math.floor((performance.now() - since) / 1000);
  $("rec-time").textContent = `${mmss(Math.min(s, rec.max_secs))} / ${mmss(rec.max_secs)}`;
  // Rust stops it by itself; in case its event was missed, ask
  if (s > rec.max_secs + 1) invoke<RecState>("record_state").then(take, () => {});
}

function take(r: RecState) {
  rec = r;
  const on = r.state === "recording";
  showBar();
  $("rec-bar").dataset.state = r.state;
  $("rec-text").textContent = on ? "Ulangi masalahnya di sini, lalu klik Selesai." : r.ended === "time" ? "Rekaman berhenti sendiri karena sudah 3 menit." : r.ended === "size" ? "Rekaman berhenti sendiri karena sudah penuh." : "Laporan sudah jadi.";
  $("rec-time").hidden = !on;
  $("rec-stop").textContent = on ? "Selesai" : "Lihat hasil";
  $("rec-cancel").textContent = on ? "Batal" : "Buang";
  document.querySelectorAll<HTMLButtonElement>(".mouse-report").forEach((b) => (b.disabled = r.state !== "idle"));
  clearInterval(timer);
  if (!on) return void onLimit?.();
  since = performance.now() - r.secs * 1000;
  timer = window.setInterval(tick, 1000);
  tick();
}

const fail = (e: unknown) => app.say(String(e), "err");
const discard = () => invoke<RecState>("record_cancel").then(take, fail);

// ---------------------------------------------------------------- the sheet everything is shown in

let sheet: HTMLElement | null = null;
let onPress: ((p: Press) => void) | null = null;
let onLimit: (() => void) | null = null;
let step = 0; // counts screens: a timer of an earlier one does nothing
let wait = 0;
const later = (f: () => void, ms: number) => ((at) => (clearTimeout(wait), (wait = window.setTimeout(() => at === step && f(), ms))))(step);

/** Shows one screen. `n` of `of`: the dots on top (0 = none). */
function screen(html: string, n = 0, of = 0): HTMLElement {
  step++;
  clearTimeout(wait);
  onPress = null;
  if (!sheet) {
    sheet = document.createElement("div");
    sheet.className = "modal-back";
    sheet.innerHTML = `<div class="modal mr" role="dialog" aria-modal="true" aria-label="Laporan mouse" tabindex="-1"><button type="button" class="mr-x" aria-label="Tutup">×</button><ol class="mr-dots" aria-hidden="true"></ol><div></div></div>`;
    // the buttons are pressed on purpose here: no menu, no autoscroll, no page back, no scrolling behind it
    // (a click beside the sheet would take the focus, and Esc with it)
    const quiet = (e: MouseEvent) => (e.button > 0 || e.target === sheet) && e.preventDefault();
    for (const t of ["mousedown", "mouseup", "auxclick"] as const) sheet.addEventListener(t, quiet);
    sheet.addEventListener("contextmenu", (e) => e.preventDefault());
    sheet.addEventListener("wheel", (e) => (e.target as Element).closest("textarea") || e.preventDefault(), { passive: false });
    sheet.addEventListener("keydown", (e) => (e.key === "Escape" ? (e.preventDefault(), closed()) : 0, e.stopPropagation())); // no app shortcuts
    sheet.querySelector(".mr-x")!.addEventListener("click", () => closed());
    document.body.append(sheet);
    showBar();
    play("open", "dialog");
  }
  sheet.querySelector(".mr-dots")!.innerHTML = Array.from({ length: of }, (_, i) => `<li class="${i + 1 < n ? "ok" : i + 1 === n ? "now" : ""}"></li>`).join("");
  const body = document.createElement("div"); // a new one, without the listeners of the screen before
  body.className = "mr-body";
  body.innerHTML = html;
  sheet.querySelector(".mr")!.lastElementChild!.replaceWith(body);
  sheet.querySelector<HTMLElement>(".mr")!.focus({ preventScroll: true });
  return body;
}

/** Takes the sheet off the screen. */
function hide() {
  const old = sheet;
  sheet = onPress = onLimit = null;
  step++;
  clearTimeout(wait);
  showBar();
  if (!old) return;
  old.classList.add("out");
  setTimeout(() => old.remove(), 160);
}
let kept = false; // the finished report was copied or saved

/** × or Esc: a finished report nobody took yet stays in the bar, anything else is over. */
function closed() {
  hide();
  if (rec.state !== "idle" && (rec.state === "recording" || kept)) discard();
}
const on = (root: HTMLElement, sel: string, f: (e: HTMLElement) => void) =>
  root.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>(sel);
    if (b) f(b);
  });

// ---------------------------------------------------------------- the steps

function start() {
  if (rec.state !== "idle" || sheet) return;
  const m = app.mouse();
  tested = trouble = story = "";
  kept = false;
  dpiNow = dpiOf(m.state);
  const steps = ["Gerakkan mouse, lalu klik kiri", "Tekan tiap tombol sekali", ...(m.problems.length ? ["Pilih yang bermasalah"] : [])];
  const b = screen(`<h3>Laporan mouse</h3><p>Ikuti panduan singkat ini, sekitar 30 detik.\nHasilnya tinggal ditempel di chat.</p>
    <ol class="mr-plan">${steps.map((s, i) => `<li><i>${i + 1}</i><span>${s}</span></li>`).join("")}</ol>
    <div class="modal-actions"><button type="button" data-do="quick">Salin tanpa rekam</button><button type="button" data-do="go" class="primary">Mulai</button></div>
    <small>Yang ikut: komunikasi Wispmouse dengan mouse, tombol mouse yang ditekan, info mouse dan perangkat USB lain yang tercolok, setting, fungsi tombol (termasuk kombinasi keyboard), dan versi Windows. Ketikan, isi macro, nama profil, dan nomor seri tidak ikut.</small>`);
  on(b, "[data-do]", async (el) => {
    b.querySelectorAll("button").forEach((x) => (x.disabled = true));
    if (el.dataset.do === "quick") return finish(() => invoke<string>("mouse_report"));
    try {
      take(await invoke<RecState>("record_start"));
    } catch (e) {
      return hide(), fail(e);
    }
    if (sheet) buttons(m); // closed meanwhile: the recording is thrown away there
    else discard();
  });
  b.querySelector<HTMLElement>(".primary")!.focus();
}

/** Steps 1 and 2 on one drawing: the mouse moves, then each button blinks until it is pressed. */
function buttons(m: MouseNow) {
  const all: Try[] = [{ part: "left", sends: "left" }, ...m.tries];
  const marks = new Map<Part, Mark>(all.filter((t) => t.sends === null).map((t) => [t.part, "other"]));
  const slots: Partial<Record<Part, number>> = {};
  all.forEach((t, i) => (slots[t.part] = i));
  const tags: Tag[] = all.map((t, i) => ({ part: t.part, slot: i, n: i + 1 }));
  // ids of its own: the drawing on the Tombol page has the same ones
  const drawing = mouseSvg(m.shape, slots, tags, "").replace(/(id="|url\(#)ms-/g, "$1mr-");
  const of = m.problems.length ? 3 : 2;
  const ids = new Set<string>(), heard: string[] = [];
  let moved = false;
  let asked: Part | null = null;

  const view = (n: 1 | 2) => {
    const chips = n === 1 ? `<li data-chip="move">Gerakkan mouse</li><li data-chip="left">Klik kiri</li>` : all.slice(1).map((t) => `<li data-chip="${t.part}">${ASK[t.part]![0]}</li>`).join("");
    const b = screen(
      `<h3 aria-live="polite"></h3><p class="mr-hint"></p>
      <div class="mr-stage"><svg class="ms-svg mr-svg" viewBox="0 0 200 212" aria-hidden="true">${drawing}<g class="mr-tap"><circle class="ring" r="8"/><circle class="ring" r="8"/><circle class="tip" r="4"/><path class="arrow" d="M0 9V-9M-5 -4L0 -9L5 -4"/></g></svg></div>
      <ul class="mr-chips">${chips}</ul>
      <div class="modal-actions"${n === 1 ? " hidden" : ""}><button type="button" data-do="none">Tidak ada tombolnya</button><button type="button" data-do="deaf">Sudah ditekan</button></div>
      <button type="button" class="mr-skip" data-do="skip">Lewati langkah ini</button>`,
      n,
      of,
    );
    onPress = hear;
    on(b, "[data-do]", (el) => {
      const what = el.dataset.do as "none" | "deaf" | "skip";
      if (what === "skip") return n === 1 ? view2() : done();
      if (asked) set(asked, what);
    });
    return b;
  };
  let body = view(1);
  const view2 = () => ((body = view(2)), show());

  /** The next thing to do: on the drawing, in the heading and in the chips. */
  function show() {
    const first = body.querySelector('[data-chip="move"]');
    const open = all.filter((t) => !marks.has(t.part));
    asked = first ? (moved ? "left" : null) : open.find((t) => t.part !== "left")?.part ?? null;
    const over = first ? marks.has("left") : !asked;
    if (over) asked = null;
    paint();
    const svg = body.querySelector<SVGElement>(".mr-svg")!;
    svg.dataset.do = over ? "" : asked ?? "move";
    if (over) return later(first ? view2 : done, 550);
    const dot = asked && svg.querySelector(`.tags g[data-slot="${slots[asked]}"] .dot`);
    svg.querySelector(".mr-tap")!.setAttribute("transform", dot ? `translate(${dot.getAttribute("cx")} ${dot.getAttribute("cy")})` : "translate(-99 -99)");
    body.querySelector("h3")!.textContent = asked ? ASK[asked]![1] : "Gerakkan mouse ke kiri dan kanan";
    const hint = body.querySelector<HTMLElement>(".mr-hint")!;
    hint.classList.remove("slow");
    hint.textContent = !asked ? "Pakai mouse yang mau dilaporkan." : asked === "dpi" ? "Kalau tidak lanjut sendiri, klik Sudah ditekan." : asked === "left" ? "Klik di mana saja di jendela ini." : "Ikuti yang berkedip. Urutannya bebas.";
    later(() => {
      hint.classList.add("slow");
      hint.textContent = first ? "Tidak terbaca? Klik Lewati langkah ini, itu juga dicatat." : "Tidak lanjut sendiri? Klik Sudah ditekan, itu juga dicatat.";
    }, SLOW_MS);
  }
  function paint() {
    body.querySelectorAll<HTMLElement>("[data-chip]").forEach((c) => {
      const p = c.dataset.chip as Part | "move";
      const mark = p === "move" ? (moved ? "ok" : "") : marks.get(p) ?? "";
      c.className = mark || ((p === "move" || p === asked) ? "now" : "");
      if (mark === "other") c.dataset.tip = "Fungsinya sudah diganti, jadi tidak dites";
    });
    // the wheel is one part for its click and both directions
    const at = asked === "up" || asked === "down" ? "middle" : asked;
    body.querySelectorAll<SVGElement>(".mr-svg [data-part]").forEach((el) => {
      const p = el.dataset.part as Part;
      el.classList.toggle("now", p === at);
      el.classList.toggle("ok", p !== at && marks.get(p) === "ok");
    });
  }
  function set(part: Part, mark: Mark) {
    marks.set(part, mark);
    if (mark === "ok") play("pick");
    show();
  }
  function hear(p: Press) {
    if (p.what !== "dpi") {
      if (!p.id) return; // a touchpad: not the mouse this is about
      ids.add(p.id);
    }
    if (p.what === "move") return moved ? undefined : ((moved = true), show());
    heard.push(p.what);
    const open = all.filter((t) => !marks.has(t.part) && t.sends === p.what && (t.part === "left") === !!body.querySelector('[data-chip="left"]'));
    const hit = open.find((t) => t.part === asked) ?? open[0];
    if (hit) set(hit.part, "ok");
  }
  function done() {
    const order = heard.filter((w, i) => w !== heard[i - 1]).join(" ");
    tested = [
      "== Tes tombol ==",
      `Mouse yang dipakai saat tes: ${[...ids].join(", ") || "tidak terbaca"}`,
      `Digerakkan: ${moved ? "ok" : "tidak terbaca"}`,
      ...all.map((t) => `${t.part === "left" ? "Kiri" : ASK[t.part]![0]}: ${SAID[marks.get(t.part)!] ?? "tidak dites"}`),
      `Urutan yang terbaca: ${order || "-"}`,
    ].join("\n");
    if (m.problems.length) problem(m);
    else finish();
  }
  // the time ran out in the middle: go on with what is there
  onLimit = () => rec.state === "done" && done();
  show();
}

function problem(m: MouseNow) {
  const b = screen(
    `<h3>Ada yang bermasalah?</h3><p></p>
    <div class="mr-pick">${m.problems.map((p, i) => `<button type="button" data-p="${i}">${p.name}</button>`).join("")}</div>
    <div class="modal-actions"><button type="button" data-p="" class="primary">Tidak ada</button></div>`,
    3,
    3,
  );
  // nothing can be repeated once the recording has stopped, but what was wrong can still be said
  onLimit = () => (b.querySelector("p")!.textContent = rec.state === "done" ? "Rekaman sudah berhenti. Pilih yang bermasalah, atau klik Tidak ada." : "Pilih satu, lalu ulangi yang gagal. Kalau semua lancar, klik Tidak ada.");
  onLimit();
  on(b, "[data-p]", (el) => {
    const p = m.problems[Number(el.dataset.p || -1)];
    if (!p) return finish();
    trouble = p.name;
    if (rec.state === "done") return finish();
    hide();
    if (p.tab) app.go(p.tab);
  });
}

// ---------------------------------------------------------------- the finished report

/** Reads the mouse, then shows the report. Without `read`: the recording's (the same text again when asked twice). */
async function finish(read = () => invoke<string>("record_stop")) {
  onLimit = null;
  screen(`<div class="mr-load" role="status"><i></i><h3>Menyiapkan laporan…</h3><p>Mouse sedang dibaca, tunggu sebentar.</p></div>`);
  const at = step;
  let text = "";
  try {
    text = inLang(await read());
  } catch (e) {
    if (at === step) hide(), fail(e);
  }
  take(await invoke<RecState>("record_state").catch(() => rec));
  if (at === step) result(text); // not when it was closed meanwhile
}

function result(text: string) {
  const b = screen(`<h3></h3><p></p>
    <div class="mr-paste" aria-hidden="true"><div class="mr-chat"><i></i><i></i><b><svg viewBox="0 0 16 16"><path d="M4 1.5h5l3 3v10H4zM9 1.5v3h3"/></svg>wispmouse-laporan.txt</b></div><div class="mr-keys"><kbd>Ctrl</kbd><kbd>V</kbd></div></div>
    <input type="text" maxlength="300" placeholder="Ceritakan masalahnya (boleh kosong)" aria-label="Ceritakan masalahnya (boleh kosong)" />
    <textarea readonly hidden aria-label="Isi laporan"></textarea>
    <p class="rec-note" role="status"></p>
    <div class="modal-actions"><button type="button" data-do="save">Simpan ke file</button><button type="button" data-do="copy" class="primary">Salin laporan</button></div>
    <button type="button" class="mr-skip" data-do="peek">Lihat isinya</button>`);
  const q = <T extends HTMLElement>(s: string) => b.querySelector<T>(s)!;
  const what = q<HTMLInputElement>("input"), box = q<HTMLTextAreaElement>("textarea"), note = q(".rec-note"), main = q(".primary");
  const fill = () => {
    const told = [trouble && tr(`Bermasalah: ${trouble}`), fold(what.value) && `${tr("Cerita")}: ${fold(what.value)}`].filter(Boolean).join("\n");
    box.value = [told, inLang(tested), text].filter(Boolean).join("\n\n");
  };
  const tell = (s: string, bad = false) => ((note.textContent = s), note.classList.toggle("bad", bad));
  /** Ready to copy, or copied: then the way into the chat plays. */
  const copied = (yes: boolean) => {
    b.classList.toggle("copied", yes);
    q("h3").textContent = yes ? "Laporan disalin" : "Laporan siap";
    q("p").textContent = yes ? "Buka chat ke pembuat Wispmouse, lalu tekan Ctrl+V." : "Aplikasi ini tidak mengirim apa pun. Salin, lalu tempel sendiri di chat.";
    main.dataset.do = yes ? "close" : "copy";
    main.textContent = yes ? "Selesai" : "Salin laporan";
    tell("");
  };
  what.value = story;
  copied(false);
  fill();
  what.addEventListener("input", () => ((story = what.value), (kept = false), fill(), copied(false))); // what was copied lacks this
  what.addEventListener("keydown", (e) => e.key === "Enter" && q('[data-do="copy"]')?.click());
  const peek = () => ((box.hidden = !box.hidden), b.classList.toggle("peek", !box.hidden), (q(".mr-skip").textContent = box.hidden ? "Lihat isinya" : "Tutup isinya"));

  on(b, "[data-do]", async (el) => {
    const act = el.dataset.do;
    if (act === "peek") peek();
    else if (act === "close") closed();
    else if (act === "save") {
      try {
        const path = await invoke<string>("record_save", { text: box.value });
        kept = true;
        tell(`Disimpan: ${path}`);
      } catch (e) {
        tell(String(e), true);
      }
    } else if (act === "copy") {
      try {
        // as a file; the plain text when Windows refuses that
        await invoke("report_copy", { text: box.value }).catch(() => navigator.clipboard.writeText(box.value));
      } catch {
        if (box.hidden) peek();
        box.select();
        return tell("Tidak bisa disalin otomatis. Tekan Ctrl+C untuk menyalinnya.", true);
      }
      kept = true;
      play("ok");
      copied(true);
    }
  });
  what.focus();
}

export const startReport = () => start();

export function initReport(a: App) {
  app = a;
  document.addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest(".mouse-report")) start();
  });
  $("rec-stop").addEventListener("click", () => finish());
  $("rec-cancel").addEventListener("click", discard);
  listen<RecState>("recording", (e) => take(e.payload));
  listen<Press>("mouse-press", (e) => onPress?.(e.payload));
  // the DPI button never reaches Windows: the driver hears it, or the mouse shows another DPI
  const dpi = () => onPress?.({ id: "", what: "dpi" });
  listen("dpi-button", dpi);
  listen<DevState>("state", (e) => {
    const now = dpiOf(e.payload);
    if (dpiNow && now !== dpiNow) dpi();
    dpiNow = now;
  });
  invoke<RecState>("record_state").then(take, () => {}); // the window was reopened during a recording
}
