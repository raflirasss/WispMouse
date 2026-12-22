// "Rekam masalah": Rust records what goes between Wispmouse and the mouse while the user repeats what fails.
// This file is the bar on top of every tab and the result dialog. Rust keeps the time and the text, because the
// window can be closed and rebuilt while it runs. Nothing is sent anywhere: the user copies or saves the text.
import { invoke, listen } from "./api";
import { ask } from "./dialog";
import { tr } from "./i18n";
import { play } from "./sound";

interface RecState {
  state: "idle" | "recording" | "done";
  secs: number;
  max_secs: number;
  /** why it ended; "time" and "size" = by itself */
  ended?: "user" | "time" | "size" | null;
}
type Say = (text: string, kind?: "ok" | "err" | "info") => void;

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
let rec: RecState = { state: "idle", secs: 0, max_secs: 180 };
let since = 0; // performance.now() at second 0
let timer = 0;
let stopping = false; // "Selesai" was clicked and the text is on its way
let say: Say = () => {};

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
  document.body.classList.toggle("recording", r.state !== "idle");
  $("rec-bar").hidden = r.state === "idle";
  $("rec-bar").dataset.state = r.state;
  $("rec-text").textContent = on ? "Merekam. Ulangi hal yang gagal, lalu klik Selesai." : r.ended === "time" ? "Rekaman berhenti sendiri karena sudah 3 menit." : r.ended === "size" ? "Rekaman berhenti sendiri karena sudah penuh." : "Rekaman selesai.";
  $("rec-time").hidden = !on;
  $("rec-stop").textContent = on ? "Selesai" : "Lihat hasil";
  $("rec-cancel").textContent = on ? "Batal" : "Buang";
  document.querySelectorAll<HTMLButtonElement>(".rec-start").forEach((b) => (b.disabled = r.state !== "idle"));
  clearInterval(timer);
  if (!on) return;
  since = performance.now() - r.secs * 1000;
  timer = window.setInterval(tick, 1000);
  tick();
}

const fail = (e: unknown) => say(String(e), "err");
const discard = () => invoke<RecState>("record_cancel").then(take, fail);

async function start() {
  const ok = await ask(
    "Klik Mulai, ulangi hal yang gagal, lalu klik Selesai.\n\nYang direkam: komunikasi Wispmouse dengan mouse, ditambah info mouse dan perangkat USB lain yang tercolok, setting, dan versi Windows. Fungsi tombol, termasuk kombinasi keyboard di tombol, ikut terlihat.\n\nKetikan, gerakan mouse, isi macro, dan nama profil tidak ikut.\n\nMouse bisa terlihat terputus sebentar saat rekaman dimulai.",
    { title: "Rekam masalah", ok: "Mulai" },
  );
  if (ok) invoke<RecState>("record_start").then(take, fail);
}

async function stop() {
  const bs = [$<HTMLButtonElement>("rec-stop"), $<HTMLButtonElement>("rec-cancel")];
  bs.forEach((b) => (b.disabled = true));
  // Rust adds the mouse report to it, which can take some seconds
  stopping = true;
  if (rec.state === "recording") take({ ...rec, state: "done", ended: "user" });
  $("rec-text").textContent = "Menyiapkan hasil…";
  try {
    const text = await invoke<string>("record_stop");
    result(text);
  } catch (e) {
    fail(e);
  }
  stopping = false;
  bs.forEach((b) => (b.disabled = false));
  invoke<RecState>("record_state").then(take, () => {});
}

/** The recording, with what failed on top. Closed before it was copied or saved, it stays in the bar. */
function result(text: string) {
  const back = document.createElement("div");
  back.className = "modal-back";
  back.innerHTML = `<div class="modal rec-result" role="dialog" aria-modal="true">
    <h3></h3><p></p>
    <input type="text" maxlength="300" />
    <textarea readonly></textarea>
    <p class="rec-note" role="status"></p>
    <div class="modal-actions"><button data-do="close"></button><button data-do="save"></button><button data-do="copy" class="primary"></button></div>
  </div>`;
  const q = <T extends HTMLElement>(s: string) => back.querySelector<T>(s)!;
  const what = q<HTMLInputElement>("input");
  const box = q<HTMLTextAreaElement>("textarea");
  const note = q(".rec-note");
  q("h3").textContent = tr("Hasil rekaman");
  q("p").textContent = tr("Salin atau simpan, lalu kirim ke pembuat Wispmouse. Aplikasi ini tidak mengirim apa pun.");
  what.placeholder = tr("Apa yang gagal? (boleh kosong)");
  q('[data-do="close"]').textContent = tr("Tutup");
  q('[data-do="save"]').textContent = tr("Simpan ke file");
  q('[data-do="copy"]').textContent = tr("Salin");
  const fill = () => (box.value = what.value.trim() ? `Apa yang gagal: ${what.value.trim()}\n\n${text}` : text);
  fill();
  what.addEventListener("input", fill);

  let kept = false;
  const tell = (s: string, bad = false) => ((note.textContent = tr(s)), note.classList.toggle("bad", bad));
  const close = () => {
    document.removeEventListener("keydown", keys, true);
    back.classList.add("out");
    setTimeout(() => back.remove(), 160);
    if (kept) discard();
  };
  // the keys stay in the dialog (macro editor, shortcuts); no close on a click outside: too easy by accident
  const keys = (e: KeyboardEvent) => {
    if (e.key === "Escape") e.preventDefault(), e.stopPropagation(), close();
  };
  back.addEventListener("keydown", (e) => e.stopPropagation());
  back.addEventListener("click", async (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-do]")?.dataset.do;
    if (act === "close") close();
    else if (act === "copy") {
      try {
        await navigator.clipboard.writeText(box.value);
        kept = true;
        tell("Disalin. Tempel di chat ke pembuat Wispmouse.");
      } catch {
        box.select();
        tell("Tidak bisa disalin otomatis. Tekan Ctrl+C untuk menyalinnya.", true);
      }
    } else if (act === "save") {
      try {
        const path = await invoke<string>("record_save", { text: box.value });
        kept = true;
        tell(`Disimpan: ${path}`);
      } catch (err) {
        tell(String(err), true);
      }
    }
  });
  document.addEventListener("keydown", keys, true);
  document.body.append(back);
  play("open", "dialog");
  what.focus();
}

export function initRecord(sayFn: Say) {
  say = sayFn;
  document.addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest(".rec-start")) start();
  });
  $("rec-stop").addEventListener("click", stop);
  $("rec-cancel").addEventListener("click", discard);
  listen<RecState>("recording", (e) => stopping || take(e.payload));
  invoke<RecState>("record_state").then(take, () => {}); // the window was reopened during a recording
}
