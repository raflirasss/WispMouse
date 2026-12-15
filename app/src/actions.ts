import type { Button } from "./types";
import { comboName } from "./keys";

// Button slots as the mouse reports them (command 0x08).
export const BUTTON_NAMES = ["Kiri", "Kanan", "Tengah", "Samping belakang", "Samping depan", "Tombol DPI", "Scroll atas", "Scroll bawah"];
// Slots the app lets you change. Left, DPI and the wheel stay as they are (same rule as the Rust side).
export const REMAPPABLE = [1, 2, 3, 4];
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

const WHEEL: Record<string, string> = { "33,56,1,0": "Scroll atas", "33,56,255,0": "Scroll bawah" };

export const sameButton = (a: Button, b: Button) => a.every((x, i) => x === b[i]);

let macroNames: string[] = [];
/** Names of the saved macros, so button labels can say which one is bound. */
export const setMacroNames = (names: string[]) => (macroNames = names);

export function actionLabel(b: Button): string {
  if (b[0] === 0x10) return `Keyboard: ${comboName(b[1], b[2])}`;
  if (b[0] === 0x70) {
    const mode = b[3] === 2 ? "selama ditahan" : b[3] === 3 ? "toggle" : b[2] > 1 ? `${b[2]}×` : "sekali";
    return b[1] === 9 ? `Autoclicker onboard (${mode})` : `Macro: ${macroNames[b[1]] || `slot ${b[1] + 1}`} (${mode})`;
  }
  return ACTIONS.find((a) => sameButton(a.code, b))?.label ?? WHEEL[b.join(",")] ?? `Kustom (${b.map((x) => x.toString(16).padStart(2, "0")).join(" ")})`;
}
