import type { Button, Caps, DevState } from "../core/types";
import { comboName } from "./keys";

// Button slots as the mouse reports them (command 0x08).
export const BUTTON_NAMES = ["Kiri", "Kanan", "Tengah", "Samping belakang", "Samping depan", "Tombol DPI", "Scroll atas", "Scroll bawah"];
// Slots the app lets you change on the Spirit. Left, DPI and the wheel stay as they are (same rule as the Rust side).
const REMAPPABLE = [1, 2, 3, 4];
/** Slots the connected mouse lets you change, in list order (front side button before the back one). */
export function remappable(c: Caps | null, limits?: DevState["limits"]): number[] {
  const own = limits?.remappable ?? c?.remappable ?? // limits: what the connected mouse itself allows (Noir E1: no DPI button)
    REMAPPABLE;
  const order = c?.buttons_on_save ? [0, 1, 2, 4, 3] : [1, 2, 4, 3];
  return [...order.filter((i) => own.includes(i)), ...own.filter((i) => !order.includes(i))];
}
/** A button whose action the driver cannot read: shown as "?" and, like every raw record not in the list, never written. */
export const unreadable = (b: Button) => b[0] === 0xc0 && b[1] === 0xff && b[2] === 0xff && b[3] === 0xff;
export const buttonName = (c: Caps | null, i: number) => c?.button_labels?.[i] || BUTTON_NAMES[i];
/** Factory layout (what the mouse had out of the box, read on device). */
export const DEFAULT_BUTTONS: Button[] = [
  [0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0],
  [0x20, 16, 0, 0], [0x21, 0x55, 0, 0], [0x21, 0x38, 1, 0], [0x21, 0x38, 0xff, 0],
];

// Same allow-list as protocol::action_allowed in Rust.
export const ACTIONS: { label: string; code: Button }[] = [
  { label: "Klik kiri", code: [0x20, 0x01, 0, 0] },
  { label: "Klik kanan", code: [0x20, 0x02, 0, 0] },
  { label: "Klik tengah", code: [0x20, 0x04, 0, 0] },
  { label: "Back", code: [0x20, 0x08, 0, 0] },
  { label: "Forward", code: [0x20, 0x10, 0, 0] },
  { label: "Ganti stage DPI", code: [0x21, 0x55, 0, 0] },
  { label: "DPI +", code: [0xf0, 0x01, 0x01, 0] },
  { label: "DPI −", code: [0xf0, 0x01, 0x02, 0] },
  { label: "Volume +", code: [0x30, 0xe9, 0, 0] },
  { label: "Volume −", code: [0x30, 0xea, 0, 0] },
  { label: "Mute", code: [0x30, 0xe2, 0, 0] },
  { label: "Play / Pause", code: [0x30, 0xcd, 0, 0] },
  { label: "Nonaktif", code: [0, 0, 0, 0] },
];

/** Actions to offer for a button: the mouse's own list when its driver has one. */
export function actionsFor(c: Caps | null): { group?: string; label: string; code: Button }[] {
  return c?.button_actions?.length ? c.button_actions : ACTIONS.slice(1); // no left click on the Spirit
}
let own: { label: string; code: Button }[] = [];
let profileCodes = false; // buttons_on_save: records of the mouse's profile Wispmouse has no name for
let autoclickSlot = true; // slot 10 is the onboard autoclicker's (Spirit); a normal macro slot on other mice
/** The mouse refuses this action on this button: the wheel of some mice takes no DPI action and can't be switched off. */
export const refused = (c: Caps | null, slot: number, b: Button) =>
  slot >= 6 && !!c?.wheel_limited && (b[0] === 0 || (b[0] === 0xf0 && b[1] === 1) || (b[0] === 0x21 && b[1] === 0x55));

/** The connected mouse, so labels know what only it has. */
export function setActionCaps(c: Caps | null) {
  own = c?.button_actions ?? [];
  autoclickSlot = c?.onboard_autoclick !== false;
  profileCodes = !!c?.buttons_on_save;
}

const WHEEL: Record<string, string> = { "33,56,1,0": "Scroll atas", "33,56,255,0": "Scroll bawah" };

export const sameButton = (a: Button, b: Button) => a.every((x, i) => x === b[i]);

let macroNames: string[] = [];
/** Names of the saved macros, so button labels can say which one is bound. */
export const setMacroNames = (names: string[]) => (macroNames = names);

export function actionLabel(b: Button): string {
  if (unreadable(b)) return "?";
  if (b[0] === 0x10) return `Keyboard: ${comboName(b[1], b[2])}`;
  if (b[0] === 0x70) {
    const mode = b[3] === 2 ? "selama ditahan" : b[3] === 3 ? "toggle" : b[3] === 4 ? "sampai tombol lain ditekan" : b[2] > 1 ? `${b[2]}×` : "sekali";
    return b[1] === 9 && autoclickSlot ? `Autoclicker onboard (${mode})` : `Macro: ${macroNames[b[1]] || `slot ${b[1] + 1}`} (${mode})`;
  }
  if (profileCodes && b[0] === 0xc0 && b[1] === 0xfd) return "Macro dari aplikasi lain";
  if (profileCodes && b[0] === 0xc0 && b[1] === 0xfe) return "Fungsi dari aplikasi lain";
  return own.find((a) => sameButton(a.code, b))?.label ?? ACTIONS.find((a) => sameButton(a.code, b))?.label ?? WHEEL[b.join(",")] ?? `Kustom (${b.map((x) => x.toString(16).padStart(2, "0")).join(" ")})`;
}
