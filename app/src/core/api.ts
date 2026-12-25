// Tauri bridge. In a plain browser (`npm run dev`, no Tauri) a mock with sample data is used instead,
// so the UI can be designed without building the app or touching the mouse. The mock is dev-only.
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

type Invoke = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
type Listen = <T>(event: string, cb: (e: { payload: T }) => void) => Promise<unknown>;

const inTauri = "__TAURI_INTERNALS__" in window;
const mock = import.meta.env.DEV && !inTauri ? await import("../preview/mock") : null;

export const invoke: Invoke = mock ? mock.invoke : (tauriInvoke as Invoke);
export const listen: Listen = mock ? mock.listen : (tauriListen as Listen);

// Window buttons of the custom title bar. In the browser preview they do nothing.
const w = inTauri ? getCurrentWindow() : null;
export const win = {
  drag: () => w?.startDragging(),
  minimize: () => w?.minimize(),
  toggleMaximize: () => w?.toggleMaximize(),
  close: () => w?.close(),
  isMaximized: async () => (w ? w.isMaximized() : false),
  onResized: (cb: () => void) => w?.onResized(cb),
};
