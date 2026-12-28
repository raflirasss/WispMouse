// "Mouse-ku jalan lancar": the owner of a mouse that has not been confirmed yet says that it works. Three days after
// Wispmouse first saw the model, the line under the Mouse tab asks it once; Settings has the same as a button. The
// answer is a short text on the clipboard, which the user sends to the maker: nothing is sent from here.
import { mouseNow } from "../buttons/report-guide";
import { $, esc } from "../core/dom";
import { live } from "../core/draft";
import { caps } from "../core/limits";
import { app } from "../core/state";
import { say } from "../core/status";
import { STABLE } from "../data/brands";
import { tr } from "../i18n";
import { ask } from "../widgets/dialog";
import { saveUi, ui } from "../widgets/sound";
import { startReport } from "./mousereport";
import { appVersion } from "./update";

const DAYS = 3;
const fold = (s: string) => s.toUpperCase().replace(/[^A-Z0-9+]/g, "");
const today = () => Math.floor(Date.now() / 86400_000);

/** The model the question is about; "" = none: not connected, only basic settings, or already confirmed. */
function model(): string {
  const d = app.dev;
  const c = caps();
  if (!live() || !d?.settings || !c?.settings || c.read_only || d.unknown_model || !app.supported.length) return "";
  const name = d.firmware?.model || c.name;
  const family = app.supported.filter((m) => m.driver === c.id);
  const known = family.some((m) => STABLE.has(m.name) && (family.length === 1 || fold(m.name) === fold(name)));
  return known || STABLE.has(name) ? "" : name;
}

/** The line under the Mouse tab, and the row in Settings. */
export function renderWorks() {
  const name = model();
  $("works-row").hidden = !name;
  if (name && ui.works?.[name] == null) (ui.works = { ...ui.works, [name]: today() }), saveUi();
  const asks = !!name && ui.works![name] !== 0 && today() - ui.works![name] >= DAYS;
  $("works-ask").hidden = !asks;
  $("works-line").hidden = asks;
  if (asks) $("works-name").textContent = name;
}

/** Asked once per model: 0 = answered. */
function answered(name: string) {
  if (name) (ui.works = { ...ui.works, [name]: 0 }), saveUi();
  renderWorks();
}

async function report() {
  const name = model();
  if (!name) return;
  const d = app.dev!;
  const parts = [...mouseNow().problems.filter((p) => p.tab).map((p) => p.name), "Tetap jalan setelah mouse tidur"];
  const box = document.createElement("div");
  box.className = "works-list";
  box.innerHTML = parts.map((p, i) => `<label class="chk"><span>${esc(tr(p))}</span><input type="checkbox" value="${i}"></label>`).join("");
  // OK waits for the first tick
  const okay = () => ((box.closest(".modal")!.querySelector<HTMLButtonElement>(".modal-ok")!.disabled = !box.querySelector(":checked")));
  box.addEventListener("change", okay);
  const answer = ask("Yang disalin hanya nama mouse, koneksi, firmware, versi Wispmouse, dan pilihan di atas. Kirim sendiri ke pembuat Wispmouse lewat chat.", {
    title: "Yang sudah kamu coba dan jalan",
    ok: "Salin laporan",
    body: box,
  });
  okay();
  if (!(await answer)) return;
  const tried = new Set([...box.querySelectorAll<HTMLInputElement>(":checked")].map((c) => parts[Number(c.value)]));
  const not = parts.filter((p) => !tried.has(p));
  const text = tr([
    `Wispmouse ${appVersion()}: mouse ini jalan lancar`,
    `Mouse: ${name} (${caps()!.id})`,
    `Koneksi: ${d.cable ? "kabel" : (d.mode ?? "?")}`,
    d.firmware?.mouse ? `Firmware: ${d.firmware.mouse}` : "",
    `Dicoba dan jalan: ${[...tried].join(", ")}`,
    not.length ? `Belum dicoba: ${not.join(", ")}` : "",
  ].filter(Boolean).join("\n"));
  answered(name);
  try {
    await navigator.clipboard.writeText(text);
    say("Laporan disalin. Tempel di chat ke pembuat Wispmouse, ya. Terima kasih!", "ok");
  } catch {
    await ask("Tidak bisa disalin otomatis. Tekan Ctrl+C untuk menyalinnya.", { title: "Laporan siap", ok: "Selesai", notice: true, text });
  }
}

export function initWorks() {
  $("works-yes").addEventListener("click", report);
  $("works-copy").addEventListener("click", report);
  $("works-no").addEventListener("click", () => (answered(model()), startReport()));
  $("works-x").addEventListener("click", () => answered(model()));
}
