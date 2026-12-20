// Auto update: Rust checks GitHub Releases in the background and downloads a newer version (update.rs). Once it
// is ready, the "Update" pill in the title bar shows; one click restarts into the new version.
import { invoke, listen } from "./api";
import { ask } from "./dialog";

export function initUpdate(say: (text: string, kind?: "ok" | "err" | "info") => void) {
  const btn = document.getElementById("upd") as HTMLButtonElement;
  const show = (v: string | null) => (btn.hidden = !v);
  invoke<string | null>("update_ready").then(show, () => {});
  listen<string>("update-ready", (e) => show(e.payload));
  btn.addEventListener("click", async () => {
    const yes = await ask("Wispmouse ditutup sebentar, memasang versi baru, lalu terbuka lagi. Setting mouse-mu tidak berubah.", {
      title: "Pasang versi baru sekarang?",
      ok: "Restart & update",
    });
    if (!yes) return;
    btn.disabled = true;
    say("Memasang versi baru…");
    try {
      await invoke("update_install");
    } catch {
      btn.disabled = false;
      say("Update gagal dipasang. Coba lagi nanti.", "err");
    }
  });
}
