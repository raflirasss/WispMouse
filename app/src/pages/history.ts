// Settings history.
import { invoke } from "../core/api";
import { $, esc } from "../core/dom";
import { writable } from "../core/draft";
import { otherMouse } from "../core/limits";
import { render } from "../core/render";
import { app } from "../core/state";
import { run, say } from "../core/status";
import { snapIssue, snapText, timeText } from "../core/stored";
import type { DevState, Snap } from "../core/types";
import { renderFooter } from "../mouse/footer";
import { ask } from "../widgets/dialog";

export function renderUndo() {
  const can = writable();
  $("undo-list").innerHTML =
    app.undo
      .map(
        (s, i) => {
          const issue = snapIssue(s);
          const other = otherMouse(s.driver) ? " · mouse lain" : s.profile ? ` · profil ${s.profile}` : "";
          return `<li><span class="pname mono">${timeText(s.t)}</span><span class="psum" title="${snapText(s)}${other}">${snapText(s)}${other}</span>
          <span class="tour-wrap" ${issue ? `data-tip="Tidak bisa dipulihkan: ${esc(issue)}"` : ""}><button data-undo="${i}" ${can && !issue ? "" : "disabled"}>Pulihkan</button></span><span></span></li>`;
        },
      )
      .join("") || `<li class="empty">Belum ada perubahan. Setiap kali setting mouse diubah, setting sebelumnya dicatat di sini.</li>`;
  $<HTMLButtonElement>("undo-clear").disabled = !app.undo.length;
  if (app.prefs) $<HTMLSelectElement>("undo-keep").value = String(app.prefs.undo_keep ?? 30);
}

export async function loadUndo() {
  app.undo = await invoke<Snap[]>("undo_list");
  renderUndo();
  renderFooter();
}

export async function restoreUndo(index: number) {
  const st = await run("Memulihkan setting…", () => invoke<DevState>("undo_restore", { index }));
  if (st) {
    app.dev = st;
    app.draft = null;
    say("Setting dipulihkan.", "ok");
    render();
    loadUndo();
  }
}

/** How many to keep (older ones are dropped by the app) and "clear all". */
export function initHistory() {
  // Settings history: how many to keep (older ones are dropped by the app) and "clear all"
  $("undo-keep").addEventListener("change", async (e) => {
    const keep = Number((e.target as HTMLSelectElement).value);
    app.undo = await invoke<Snap[]>("set_undo_keep", { keep });
    if (app.prefs) app.prefs.undo_keep = keep;
    renderUndo();
    renderFooter();
  });
  $("undo-clear").addEventListener("click", async () => {
    if (!app.undo.length) return;
    const ok = await ask("Setting mouse sekarang tidak berubah, tapi setting lama tidak bisa dipulihkan lagi (termasuk tombol Urungkan).", {
      title: "Hapus semua riwayat setting?",
      ok: "Hapus semua",
      danger: true,
    });
    if (!ok) return;
    app.undo = await invoke<Snap[]>("undo_clear");
    renderUndo();
    renderFooter();
    say("Riwayat setting dihapus.", "ok");
  });
}
