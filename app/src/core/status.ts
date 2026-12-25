// The message strip in the title bar, and work that keeps the window busy.
import { $ } from "./dom";
import { render } from "./render";
import { app } from "./state";
import { play } from "../widgets/sound";

let msgTimer = 0;

export function say(text: string, kind: "ok" | "err" | "info" = "info") {
  const m = $("msg");
  m.textContent = text;
  m.dataset.kind = kind;
  app.stateErr = false;
  // a message too long for the title strip is shown in full in the info box
  if (text && m.scrollWidth > m.clientWidth) m.dataset.tip = text;
  else delete m.dataset.tip;
  if (text && kind !== "info") play(kind);
  clearTimeout(msgTimer);
  if (kind !== "err") msgTimer = window.setTimeout(() => (m.textContent = ""), 5000);
}

export async function run<T>(label: string, fn: () => Promise<T>): Promise<T | undefined> {
  app.busy = true;
  say(label);
  clearTimeout(msgTimer); // stays until it is done: a save into the mouse's memory can take two minutes
  render();
  try {
    return await fn();
  } catch (e) {
    say(String(e), "err");
    return undefined;
  } finally {
    app.busy = false;
    render();
  }
}
