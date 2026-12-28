// The Mouse tab, and the message over the window when there is no usable mouse.
import { renderButtons } from "../buttons/list";
import { $ } from "../core/dom";
import { view } from "../core/draft";
import { caps } from "../core/limits";
import { render } from "../core/render";
import { app, type Edit } from "../core/state";
import { say } from "../core/status";
import { showTab } from "../core/tabs";
import { renderSupported } from "../pages/devices";
import { renderTests } from "../pages/tests";
import { endTour, maybeStartTour } from "../pages/tour";
import { renderWorks } from "../pages/works";
import { renderDebounce, renderExtras, renderNotes, renderProfiles, renderRates, renderScroll, renderStages } from "./settings";

let tourAsked = false;
let lastErr: string | null = null;

/** Why the connected mouse could not be read last: each try starts without a reason, and the text must not flicker. */
let unreadWhy: string | null = null;

/** Since when the connected mouse is not read. Reading takes a moment; only after that is it "not answering". */
let unreadAt = 0;

const READING_MS = 3000;

export function renderBody() {
  const v = view();
  const msg = blockerText(v);
  showBlocker(msg);
  renderTests();
  renderWorks();
  if (!v) return;
  if (!tourAsked && !msg) {
    // first run: the short tour, once the mouse is there and its numbers are filled in
    tourAsked = true;
    window.setTimeout(() => maybeStartTour(true, showTab), 700);
  }

  const s = v.settings;
  // while a DPI slider is held, its row must not be rebuilt (that would drop the drag)
  if (app.dpiDrag == null) renderStages(s);
  renderRates(s);
  renderDebounce(s);
  renderProfiles();
  renderNotes();
  renderScroll(s);
  renderExtras(s);
  renderButtons(v);
}

/** What stands in the way of using the window; "" = nothing. */
function blockerText(v: Edit | null): string {
  let msg = "";
  if (!app.dev) msg = "Memuat…";
  else if (app.dev.official_app) msg = `App ${caps()?.official_app ?? "SPIRIT"} resmi sedang terbuka. Tutup dulu supaya tidak bentrok, lalu coba lagi.`;
  // the driver's reason (dev.error) wins: e.g. a receiver that is there but answers oddly is not "plug it in"
  // plugged in but not usable: "not connected" would contradict it. The driver's technical part is in the mouse report.
  else if (!app.dev.connected && app.dev.error?.startsWith("Mouse terdeteksi")) msg = app.dev.error.replace(/ \([^)]*(gagal|:).*\)$/, "");
  else if (!app.dev.connected) msg = app.dev.error ? `Mouse tidak terhubung: ${app.dev.error}` : "Mouse tidak terhubung. Colokkan dongle 2.4 GHz atau kabel USB.";
  else if (app.dev.caps && !app.dev.caps.settings)
    msg = `${app.dev.firmware?.model || app.dev.caps.name} terdeteksi. Pengaturannya belum bisa diubah dari Wispmouse (driver masih dibuat). Statistik, autoclicker software, popup, dan tes mouse tetap jalan.`;
  // connected but settings not readable: say why (dev.error from the driver) instead of "reading…" forever
  else if (!v) {
    if (!unreadAt) (unreadAt = Date.now()), setTimeout(render, READING_MS + 50);
    const late = Date.now() - unreadAt >= READING_MS;
    unreadWhy = app.dev.error ?? unreadWhy;
    msg = unreadWhy ?? (late && !app.dev.responding ? "Mouse tidak merespon. Gerakkan mouse untuk membangunkannya, lalu coba lagi." : "Membaca setting…");
  }
  if (v || !app.dev?.connected) (unreadWhy = null), (unreadAt = 0);
  return msg;
}

function showBlocker(msg: string) {
  const blocker = $("blocker");
  blocker.hidden = !msg;
  // settings on screen: a driver error (a failed write from the tray, saver, app rule or preset) still shows, once, in the title strip
  const err = app.dev?.error ?? null;
  if (!msg && err && err !== lastErr) say(err, "err"), (app.stateErr = true);
  else if (app.stateErr && (msg || !err)) say(""); // over, or said in the middle of the window
  lastErr = err;
  // detected only: the tabs that work without settings (stats, software autoclicker, battery) stay open
  const detected = !!app.dev?.connected && !!app.dev.caps && !app.dev.caps.settings;
  blocker.dataset.why = app.dev && !app.dev.connected && !app.dev.official_app ? "unplugged" : detected ? "detected" : "";
  $("blocker-msg").textContent = msg;
  $("retry").hidden = !app.dev || app.dev.official_app || !app.dev.connected || (!!app.dev.caps && !app.dev.caps.settings);
  renderSupported(!!app.dev && !app.dev.connected && !app.dev.official_app);
  // not while it is only loading or the maker's app is in the way
  $("blocker-report").hidden = !app.dev || !!app.dev.official_app || (app.dev.connected && app.dev.responding && !app.dev.error && !detected);
  $("blocker-ask").textContent = detected ? "Ada fitur yang kurang?" : app.dev?.connected || app.dev?.error?.startsWith("Mouse terdeteksi") ? "Mouse tidak terbaca?" : "Mouse tidak terdeteksi?";
  // the tour points at live numbers: only with the mouse there (greyed out with a hint otherwise)
  // (no blocker message = connected, answering and settings read; the last settings stay in memory after unplugging)
  const ready = !msg;
  $<HTMLButtonElement>("tour-again").disabled = !ready;
  if (ready) delete $("tour-wrap").dataset.tip;
  else $("tour-wrap").dataset.tip = detected ? "Tur butuh mouse yang setingnya bisa diubah" : "Hubungkan mouse dulu";
  if (!ready) endTour(); // unplugged during the tour: the blocker takes over
}

