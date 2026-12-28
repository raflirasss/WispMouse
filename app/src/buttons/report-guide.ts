// What the mouse report guide asks about this mouse.
import { actionLabel, BUTTON_NAMES, unreadable } from "./actions";
import { partSlots, shapeNow } from "./drawing";
import { live } from "../core/draft";
import { caps } from "../core/limits";
import { app } from "../core/state";
import type { MouseNow, Try } from "../pages/mousereport";

/** What Windows hears of a button with this function (the names Rust uses in "mouse-press"); "dpi" goes to the driver. */
const SENDS: [RegExp, string][] = [
  [/^klik kiri$/i, "left"], [/^klik kanan$/i, "right"], [/^klik tengah$/i, "middle"], [/^back$/i, "back"], [/^forward$/i, "forward"],
  [/^scroll atas$/i, "up"], [/^scroll bawah$/i, "down"], [/dpi/i, "dpi"],
];

const USUAL: Try[] = [
  { part: "right", sends: "right" }, { part: "middle", sends: "middle" }, { part: "up", sends: "up" }, { part: "down", sends: "down" },
  { part: "front", sends: "forward" }, { part: "back", sends: "back" }, { part: "dpi", sends: "dpi" },
];

/** For the report guide and the button test: the drawing, the buttons to try and what can be wrong. A mouse that is not known gets the usual
 *  buttons; the user can say that one is not there. */
export function mouseNow(): MouseNow {
  const c = app.dev?.connected ? caps() : null;
  const shape = shapeNow(c);
  const own = c?.button_labels ?? [];
  const at = c?.buttons ? partSlots(own.length ? own : BUTTON_NAMES, own.length > 0) : null;
  const tries = USUAL.filter((t) => (!at || at[t.part] != null || ["right", "middle", "up", "down"].includes(t.part)) && !(t.part === "dpi" && shape.dpi === "none")).map((t) => {
    const b = at?.[t.part] != null ? app.dev?.buttons?.[at[t.part]!] : null;
    // the wheel of some mice is only filler in the list
    if (!b || unreadable(b) || ((t.part === "up" || t.part === "down") && b.every((x) => !x))) return t;
    return { part: t.part, sends: SENDS.find(([re]) => re.test(actionLabel(b)))?.[1] ?? null };
  });
  const has = (tab: string) => !!document.querySelector(`.nav button[data-tab="${tab}"]:not(.cap-off)`);
  const problems = !live() || !c?.settings || !app.dev?.settings ? [] : [
    { name: "DPI", tab: "mouse" },
    ...(c.rates_hz?.length ? [{ name: "Polling rate", tab: "mouse" }] : []),
    ...(has("buttons") ? [{ name: "Tombol", tab: "buttons" }] : []),
    ...(has("light") ? [{ name: "Lampu", tab: "light" }] : []),
    ...(has("battery") ? [{ name: "Baterai", tab: "battery" }] : []),
    { name: "Lainnya", tab: "" },
  ];
  return { shape, tries, problems, state: app.dev };
}
