// What the dev panel knows about each mouse that is "connected" in the browser preview.
import type { Caps, DevState, Prefs, Settings } from "../../core/types";

export type Row = { caps: Caps; sample_settings: Settings | null; model?: string | null };
/** What the mock does for the panel. `bag`: all it keeps for one mouse. */
export interface Ctl {
  rows: Row[];
  current: { id: string; model: string | null };
  get(): DevState;
  /** replaces the state and tells the app, like the driver does */
  set(d: DevState): void;
  emit(event: string, payload: unknown): void;
  prefs(): Prefs;
  profiles(): number;
  setProfile(n: number): void;
  setReject(on: boolean): void;
  setClicker(on: boolean): void;
  setUpdate(kind: "none" | "download" | "ready" | "offline"): void;
  bag(): unknown;
  unbag(b: unknown): void;
  /** another mouse becomes the one in use, fresh */
  open(id: string, model: string | null): void;
}

export interface Sim {
  conn: "24" | "bt" | "sleep" | "off" | "official" | "new";
  plug: "none" | "cable" | "dock";
  /** null = not readable, -1 = the mouse has no battery */
  pct: number | null;
  unknown: boolean;
  readonly: boolean;
  reject: boolean;
  unread: boolean;
  slow: boolean;
  error: boolean;
  /** the battery level is the last known one */
  stale: boolean;
}
export const FRESH: Sim = { conn: "24", plug: "none", pct: 62, unknown: false, readonly: false, reject: false, unread: false, slow: false, error: false, stale: false };
export const KEY = "wisp-dev-sim";

/** One of the connected mice. The first is the one of the address, chosen in the list; one of them is in use. */
export interface Unit {
  id: string;
  driver: string;
  model: string | null;
  /** as the app names it */
  name: string;
  battery: boolean;
  sim: Sim;
  /** its state without the changes in `sim`, once it was in use */
  base: DevState | null;
  bag: unknown | null;
  /** what comes back when a change is switched off again */
  kept: Pick<DevState, "settings" | "buttons" | "light" | "firmware"> | null;
  known: { rate_idx: number; dpi: number[] } | null;
  capsKey: string;
  /** it answered at least once: before that nothing is known of its settings */
  read: boolean;
}

/** The other mice, kept like the changes. */
export const MORE = "wisp-dev-more";
export type Saved = Pick<Unit, "driver" | "model" | "sim">;

/** Models the drivers list as "some other mouse of this family". */
export const isUnknown = (name: string) => /belum dikenal|^Mouse .+ lain\b/.test(name);
export const UNKNOWN = "WISPMOUSE";
