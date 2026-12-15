// Keyboard keys as the mouse sends them: KeyboardEvent.code -> HID usage, and readable names.
// Used by the macro editor and by "button -> keyboard key" remapping.

// KeyboardEvent.code -> HID usage (what the mouse sends as a keyboard)
export const HID: Record<string, number> = {
  Enter: 40, Escape: 41, Backspace: 42, Tab: 43, Space: 44, Minus: 45, Equal: 46, BracketLeft: 47, BracketRight: 48,
  Backslash: 49, Semicolon: 51, Quote: 52, Backquote: 53, Comma: 54, Period: 55, Slash: 56, CapsLock: 57,
  PrintScreen: 70, ScrollLock: 71, Pause: 72, Insert: 73, Home: 74, PageUp: 75, Delete: 76, End: 77, PageDown: 78,
  ArrowRight: 79, ArrowLeft: 80, ArrowDown: 81, ArrowUp: 82, NumLock: 83, NumpadDivide: 84, NumpadMultiply: 85,
  NumpadSubtract: 86, NumpadAdd: 87, NumpadEnter: 88, NumpadDecimal: 99, IntlBackslash: 100, ContextMenu: 101,
  ControlLeft: 224, ShiftLeft: 225, AltLeft: 226, MetaLeft: 227, ControlRight: 228, ShiftRight: 229, AltRight: 230, MetaRight: 231,
};
for (let i = 0; i < 26; i++) HID[`Key${String.fromCharCode(65 + i)}`] = 4 + i;
for (let i = 1; i <= 9; i++) HID[`Digit${i}`] = 29 + i;
HID.Digit0 = 39;
for (let i = 1; i <= 12; i++) HID[`F${i}`] = 57 + i;
for (let i = 13; i <= 24; i++) HID[`F${i}`] = 91 + i;
for (let i = 1; i <= 9; i++) HID[`Numpad${i}`] = 88 + i;
HID.Numpad0 = 98;

const NICE: Record<string, string> = {
  Space: "Space", Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";", Quote: "'",
  Backquote: "`", Comma: ",", Period: ".", Slash: "/", ArrowRight: "→", ArrowLeft: "←", ArrowDown: "↓", ArrowUp: "↑",
  ControlLeft: "Ctrl", ShiftLeft: "Shift", AltLeft: "Alt", MetaLeft: "Win", ControlRight: "Ctrl kanan",
  ShiftRight: "Shift kanan", AltRight: "Alt kanan", MetaRight: "Win kanan", PageUp: "Page Up", PageDown: "Page Down",
  CapsLock: "Caps Lock", PrintScreen: "Print Screen", NumpadEnter: "Num Enter", IntlBackslash: "\\ (ISO)",
};
export const KEY_NAME: Record<number, string> = {};
for (const [code, usage] of Object.entries(HID)) {
  KEY_NAME[usage] =
    NICE[code] ?? code.replace(/^Key|^Digit/, "").replace(/^Numpad(.+)/, "Num $1").replace("Divide", "/").replace("Multiply", "*")
      .replace("Subtract", "-").replace("Add", "+").replace("Decimal", ".");
}

/** Modifier bits in a [0x10, mods, usage, 0] button action (official Hub): 1 Ctrl, 2 Shift, 4 Alt, 8 Win. */
export const MOD = { ctrl: 1, shift: 2, alt: 4, win: 8 } as const;
const MOD_CODES: Record<string, number> = { ControlLeft: 1, ControlRight: 1, ShiftLeft: 2, ShiftRight: 2, AltLeft: 4, AltRight: 4, MetaLeft: 8, MetaRight: 8 };
export const isModifier = (code: string) => code in MOD_CODES;

export function modsOf(e: KeyboardEvent): number {
  return (e.ctrlKey ? 1 : 0) | (e.shiftKey ? 2 : 0) | (e.altKey ? 4 : 0) | (e.metaKey ? 8 : 0);
}

/** "Ctrl+Shift+S" for a modifier mask and key usage. */
export function comboName(mods: number, usage: number): string {
  const parts: string[] = [];
  if (mods & 1) parts.push("Ctrl");
  if (mods & 2) parts.push("Shift");
  if (mods & 4) parts.push("Alt");
  if (mods & 8) parts.push("Win");
  if (usage) parts.push(KEY_NAME[usage] ?? `#${usage}`);
  return parts.join("+");
}

/** HID usage of a key press: by physical key (`code`), or from the character when a code is missing. */
export function usageOf(e: KeyboardEvent): number | undefined {
  if (HID[e.code]) return HID[e.code];
  const k = e.key;
  if (/^[a-z]$/i.test(k)) return HID[`Key${k.toUpperCase()}`];
  if (/^[0-9]$/.test(k)) return HID[`Digit${k}`];
  if (/^F\d{1,2}$/.test(k)) return HID[k];
  return HID[k];
}
