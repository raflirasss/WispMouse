// What the window knows right now. One object, so every part reads and changes the same values.
import type { BatteryInfo, Button, DevState, Prefs, Settings, Snap, StoredProfile, Supported } from "./types";

// Edits not yet sent to the mouse. null = showing what the mouse has.
export type Edit = { settings: Settings; buttons: Button[]; stored?: StoredProfile };
export type Setup = Pick<DevState, "settings" | "buttons" | "stored">;

export const app = {
  dev: null as DevState | null,
  prefs: null as Prefs | null,
  battery: null as BatteryInfo | null,
  draft: null as Edit | null,
  /** Onboard profile the draft was made on; Rust refuses to write it into another one. */
  draftProfile: null as number | null,
  busy: false,
  undo: [] as Snap[],
  /** True while apply() is writing: the draft is brought up to date when it is done. */
  sending: false,
  /** Button layer shown in the list: 0 = main, 1 = G-Shift. */
  layer: 0,
  /** A macro on a button was changed in the app after it was put in the mouse. */
  macrosNew: false,
  /** The title strip shows `dev.error`, not the answer to something the user did. */
  stateErr: false,
  /** a profile switch is waiting for an answer: auto apply pauses */
  switching: false,
  supported: [] as Supported[],
  sdBrand: "", // "" = all
  dpiDrag: null as number | null,
};
