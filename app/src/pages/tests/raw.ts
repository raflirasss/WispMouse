// The mouse as Rust hears it (mousetest.rs), for the tests that need every report: polling rate, wheel and real DPI. The
// page itself would hear merged moves and wheel steps. While a test runs an invisible window lies over the page: a click
// anywhere ends it, and so does Esc. Nothing is sent to the mouse.
import { invoke, listen } from "../../core/api";
import { live } from "../../core/draft";
import { app } from "../../core/state";
import { say } from "../../core/status";

/** Ten times a second. New since the last one: `n` reports in `ms` of movement, and the wheel (120 = one notch). `x` and
 *  `y` are counts from where the test started. `done` is set in the last one. */
export type Tick = { id: string; supported: boolean; n: number; ms: number; wheel: number[]; x: number; y: number; done: "time" | "click" | "away" | "stop" | "esc" | null };

export const AWAY = "Tes berhenti karena jendela lain muncul di depan. Selama tes, Wispmouse harus di depan.";

let hears: ((t: Tick) => void) | null = null;

/** False when it could not start (the reason is on screen then). */
export async function startRaw(secs: number, f: (t: Tick) => void): Promise<boolean> {
  hears = f;
  try {
    await invoke("mouse_test_start", { secs });
    return true;
  } catch (e) {
    hears = null;
    say(String(e), "err");
    return false;
  }
}

export function stopRaw() {
  hears = null;
  void invoke("mouse_test_stop");
}

/** The settings of the mouse that was tested; null when they are not known, or could be those of another mouse. */
export const settingsOf = (t: Pick<Tick, "id" | "supported">) => (live() && !app.dev?.mice?.length && (t.supported || !t.id) ? (app.dev?.settings ?? null) : null);

export function initRaw() {
  listen<Tick>("mouse-test", ({ payload: t }) => {
    const f = hears;
    if (t.done) hears = null;
    f?.(t);
  });
  document.addEventListener("keydown", (e) => {
    const f = hears;
    if (!f || e.key !== "Escape") return;
    e.preventDefault();
    stopRaw();
    f({ id: "", supported: false, n: 0, ms: 0, wheel: [], x: 0, y: 0, done: "esc" });
  });
}
