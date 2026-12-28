// Alat > Tes mouse: a card per test, and the chosen test under them. "Cek semua" walks through the six tests that can
// find a fault, one after the other, and ends with a summary to copy. Results are kept until the app closes or another
// mouse is connected; nothing is sent anywhere.
import { $, esc } from "../../core/dom";
import { caps, rates } from "../../core/limits";
import { app } from "../../core/state";
import { say } from "../../core/status";
import { numLocale, tr } from "../../i18n";
import { ask } from "../../widgets/dialog";
import { appVersion } from "../update";
import { initButtons, renderButtonTest } from "./buttons";
import { initDouble } from "./double";
import { initDpi, renderDpi } from "./dpi";
import { initHold } from "./hold";
import type { Found, Kind, Tell } from "./parts";
import { initPoll, renderPoll } from "./poll";
import { initRaw } from "./raw";
import { initScroll } from "./scroll";
import { initSpeed } from "./speed";

type Test = { id: string; name: string; about: string; icon: string; init?: (t: Tell) => () => void };
const TESTS: Test[] = [
  { id: "buttons", name: "Tombol", about: "mati atau nyangkut?", icon: "M7 9a5 5 0 0 1 10 0v6a5 5 0 0 1-10 0ZM12 4v6M7 10h10", init: (t) => initButtons(t, () => document.body.dataset.tab === "clicktest" && open === "buttons") },
  { id: "double", name: "Double-click", about: "satu klik jadi dua?", icon: "M14 10a5 5 0 1 1-10 0 5 5 0 0 1 10 0ZM20 14a5 5 0 1 1-10 0 5 5 0 0 1 10 0Z", init: initDouble },
  { id: "hold", name: "Tahan klik", about: "lepas sendiri?", icon: "M12 3v10M8 9l4 4 4-4M5 19h14", init: initHold },
  { id: "scroll", name: "Scroll", about: "loncat balik?", icon: "M12 3v18M8 7l4-4 4 4M8 17l4 4 4-4", init: initScroll },
  { id: "poll", name: "Polling rate", about: "yang sampai ke PC", icon: "M3 12h4l3-7 4 14 3-7h4", init: initPoll },
  { id: "dpi", name: "DPI asli", about: "diukur penggaris", icon: "M3 8h18v8H3ZM7 8v3M11 8v4M15 8v3M19 8v4", init: initDpi },
  { id: "speed", name: "Kecepatan klik", about: "klik per detik", icon: "M13 3 5 14h6l-1 7 8-11h-6Z", init: initSpeed },
  { id: "all", name: "Cek semua", about: "satu per satu", icon: "M4 6.5 5.5 8l3-3M4 12.5 5.5 14l3-3M4 18.5 5.5 20l3-3M12 6.5h8M12 12.5h8M12 18.5h8" },
];
/** The tests of "Cek semua": click speed is about the hand, not the mouse. */
const STEPS = TESTS.slice(0, 6);

let open = "buttons";
/** The step "Cek semua" is at; -1 = it does not run. */
let step = -1;
const found: Record<string, Found | null> = {};
const resets: Record<string, () => void> = {};

const kindOf = (id: string): Kind | "none" => found[id]?.kind ?? "none";

function draw() {
  for (const t of TESTS) {
    const card = $("tests").querySelector<HTMLElement>(`[data-card="${t.id}"]`)!;
    card.classList.toggle("on", t.id === open);
    card.setAttribute("aria-pressed", String(t.id === open));
    const small = card.querySelector("small")!;
    small.textContent = found[t.id]?.short ?? t.about;
    small.dataset.kind = t.id === open && found[t.id]?.going ? "" : kindOf(t.id);
  }
  $("tests").hidden = step >= 0;
  $("test-run").hidden = step < 0;
  if (step >= 0) {
    $("run-steps").querySelectorAll<HTMLElement>("li").forEach((li, i) => {
      li.className = i === step ? "now" : "";
      li.dataset.kind = i > step ? "none" : kindOf(STEPS[i].id);
    });
    $("run-now").textContent = `Langkah ${step + 1} dari ${STEPS.length}`;
    const got = !!found[STEPS[step].id];
    $("run-next").textContent = !got ? "Lewati" : step === STEPS.length - 1 ? "Lihat hasil" : "Lanjut";
    $("run-next").className = got ? "primary" : "";
  }
  if (open === "all") drawSummary();
}

function drawSummary() {
  const got = STEPS.filter((t) => found[t.id]);
  const bad = got.filter((t) => found[t.id]!.kind === "warn").length;
  $("all-list").innerHTML = STEPS.map((t) => {
    const f = found[t.id];
    return `<li data-kind="${kindOf(t.id)}"><i></i><b>${t.name}</b><span>${esc(f?.short ?? "belum dites")}</span>${f?.kind === "warn" ? `<small>${esc(f.text)}</small>` : ""}</li>`;
  }).join("");
  const v = $("all-verdict");
  v.dataset.kind = !got.length ? "" : bad ? "warn" : "ok";
  v.textContent = !got.length ? "Cocok sebelum membeli mouse bekas, atau saat mouse terasa aneh. Tes yang tidak perlu bisa dilewati." : bad ? `${bad} hal perlu dicek.` : got.length === STEPS.length ? "Semua aman." : `Aman sejauh ini: ${got.length} dari ${STEPS.length} tes sudah jalan.`;
  $("all-copy").hidden = !got.length;
  $("all-start").textContent = got.length ? "Cek ulang semua" : "Mulai cek semua";
}

function show(id: string) {
  open = id;
  document.querySelectorAll<HTMLElement>('.page[data-page="clicktest"] [data-test]').forEach((p) => (p.hidden = p.dataset.test !== id));
  $("main").scrollTop = 0;
  renderButtonTest();
  draw();
}

/** Step `k` of "Cek semua"; after the last one comes the summary. */
function go(k: number) {
  step = k < STEPS.length ? k : -1;
  show(step < 0 ? "all" : STEPS[step].id);
}

/** The summary as text, in the language of the window. */
async function copy() {
  const c = caps();
  const s = app.dev?.settings;
  const hz = s && rates()[s.rate_idx - 1];
  const set = s ? [`${s.dpi[s.active_stage - 1] || "?"} DPI`, hz ? `${hz} Hz` : ""].filter(Boolean).join(", ") : "";
  const mark = { ok: "[ok]", warn: "[!]", "": "[i]", none: "[-]" };
  const text = [
    `${tr("Hasil cek mouse")} · Wispmouse ${appVersion()} · ${new Date().toLocaleDateString(numLocale(), { dateStyle: "medium" })}`,
    `Mouse: ${app.dev?.firmware?.model || c?.name || "?"}${set ? ` (${set})` : ""}`,
    ...STEPS.map((t) => {
      const f = found[t.id];
      return `${mark[kindOf(t.id)]} ${tr(t.name)}: ${tr(f?.short ?? "belum dites")}${f?.kind === "warn" ? `\n     ${tr(f.text)}` : ""}`;
    }),
  ].join("\n");
  try {
    await navigator.clipboard.writeText(text);
    say("Hasil disalin. Tinggal tempel di chat.", "ok");
  } catch {
    await ask("Tidak bisa disalin otomatis. Tekan Ctrl+C untuk menyalinnya.", { title: "Hasil cek mouse", ok: "Selesai", notice: true, text });
  }
}

/** Called with every new state of the mouse, and when the page opens. */
let was = "";
export function renderTests() {
  const now = JSON.stringify([app.dev?.caps?.id, app.dev?.switches ?? 0]); // like isOther(): the model may come later
  if (app.dev?.caps && now !== was) {
    if (was) resetAll(); // another mouse
    was = now;
  }
  renderPoll();
  renderDpi();
  renderButtonTest();
}

const resetAll = () => Object.values(resets).forEach((f) => f());

export function initTests() {
  $("tests").innerHTML = TESTS.map((t) => `<button data-card="${t.id}"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="${t.icon}"/></svg><b>${t.name}</b><small></small></button>`).join("");
  $("run-steps").innerHTML = STEPS.map((t) => `<li>${t.name}</li>`).join("");
  initRaw();
  for (const t of TESTS) if (t.init) resets[t.id] = t.init((f) => ((found[t.id] = f), draw()));
  resetAll();
  $("tests").addEventListener("click", (e) => {
    const id = (e.target as HTMLElement).closest<HTMLElement>("[data-card]")?.dataset.card;
    if (id) show(id);
  });
  $("all-start").addEventListener("click", () => (resetAll(), go(0)));
  $("all-copy").addEventListener("click", copy);
  $("run-next").addEventListener("click", () => go(step + 1));
  $("run-stop").addEventListener("click", () => go(STEPS.length));
}
