// Logitech: its own memory or "Dari PC"; and which extra settings are shown.
import { anyDirty, edit, live, view, withStagesOf } from "../core/draft";
import { caps, stagesOnSave } from "../core/limits";
import { app } from "../core/state";
import { say } from "../core/status";
import { apply } from "./apply";

/** Logitech on its onboard profile: the stages are shown but only "Dari PC" takes a DPI. That option's value, else null. */
export const pcMode = () => {
  const c = caps();
  return (c?.dpi_readonly && !c.read_only && c.extras.find((x) => x.key === "profile_mode")?.options.find(([, l]) => l === "Dari PC")?.[0]) || null;
};

/** The Logitechs whose memory Wispmouse can write (BOARDS in logitech.rs), and whether they have lights. In "Dari PC" their caps no longer say so, only the name does. */
const MEMORY_MODELS: Record<string, { lights: boolean }> = { "PRO X Superlight": { lights: false }, "G PRO Wireless": { lights: true }, G703: { lights: true } };
const memoryModel = () => MEMORY_MODELS[app.dev?.firmware?.model ?? ""];

export const memoryUnused = () => {
  const c = caps();
  return c?.id === "logitech" && !c.read_only && !c.stages_on_save && !app.dev?.unknown_model && !!memoryModel() && app.dev?.settings?.extras?.profile_mode === 2;
};

/** What is missing in the window while that memory is not used. G HUB is what leaves the mouse like this. */
export const memoryUnusedText = () =>
  memoryModel()?.lights
    ? "Tombol, macro, lampu, profil, dan stage DPI ada di memori mouse, tapi sekarang mouse diatur dari PC, biasanya oleh G HUB. Tutup G HUB dulu (juga ikonnya di dekat jam), lalu klik Pakai memori mouse."
    : "Tombol, macro, profil, dan stage DPI ada di memori mouse, tapi sekarang mouse diatur dari PC, biasanya oleh G HUB. Tutup G HUB dulu (juga ikonnya di dekat jam), lalu klik Pakai memori mouse.";

/** Its DPI is set in the mouse's memory only: no "Mode profil" to choose. */
export const memoryMouse = () => stagesOnSave() || memoryUnused();

// a PAW3955 Master or a Viper V3 Pro without a readable value for a setting does not have it (older firmware, no receiver
// over the cable): the driver refuses it, and ATK HUB hides it too
const READ_OR_NONE = ["atk-3955", "razer-viper-v3"];

/** The two heights of the lift-off mode "Asimetris"; in the other modes they do nothing. */
const HEIGHTS = ["lift_off", "landing"];

export const shownExtras = () =>
  (caps()?.extras ?? []).filter((x) => {
    if (HEIGHTS.includes(x.key)) return view()?.settings.extras?.lod === 4;
    if (x.key === "profile_mode" && memoryMouse()) return false;
    return !(READ_OR_NONE.includes(caps()!.id) && app.dev?.settings && app.dev.settings.extras?.[x.key] === undefined);
  });

/** Back to the mouse's own memory at once, with the other open edits; a DPI typed for "Dari PC" has no place there. */
export function toMemory() {
  if (!memoryUnused() || app.busy || !live()) return;
  edit((d) => (d.settings = { ...withStagesOf(d.settings, app.dev!.settings!), extras: { ...d.settings.extras, profile_mode: 1 } }));
  apply();
}

/** From the DPI card: switch to "Dari PC" at once; with other unapplied edits only add it, the user applies them all. */
export function toPcDpi() {
  const mode = pcMode();
  if (mode == null || app.busy || !live()) return;
  const others = anyDirty();
  edit((d) => (d.settings.extras = { ...d.settings.extras, profile_mode: mode }));
  if (others) say("Mode profil \"Dari PC\" dipilih. Tekan Terapkan untuk memakainya.", "info");
  else apply();
}
