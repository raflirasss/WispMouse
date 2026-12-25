// Profile files: export and import.
import { remappable, unreadable } from "../buttons/actions";
import { invoke } from "../core/api";
import { view } from "../core/draft";
import { caps, DEB_KEEP, debOpts, dpiValid, limits, rateOk, rates, snapDpi, takesStages } from "../core/limits";
import { render } from "../core/render";
import { app } from "../core/state";
import { run, say } from "../core/status";
import { fromMouse } from "../core/stored";
import type { Button, DevState, Settings } from "../core/types";
import { importLight } from "../pages/light";

export async function exportProfile() {
  const path = await run("Mengekspor…", () => invoke<string>("export_profile"));
  if (path) say(`Profil disimpan: ${path}`, "ok");
}

/** Rate list behind the index in a profile file without rate_hz. Such files are old: every list then started like this
 * one, only Razer's changed since (its newer ids never had the old list, so from another mouse their index says nothing). */
function fileRates(driver?: string): number[] {
  if (driver === "razer") return [125, 250, 500, 1000];
  if (driver && driver === caps()?.id) return rates();
  return driver?.startsWith("razer-") ? [] : [125, 250, 500, 1000, 2000, 4000];
}

/** What a profile file holds. */
type ProfileFile = { format?: string; version?: number; driver?: string; model?: string; rate_hz?: number; settings?: Partial<Settings>; buttons?: Button[]; light?: DevState["light"] };
/** Reading it: `cs` = the settings this mouse has now, `fixed` collects what could not be taken as it is. */
type Fit = { p: ProfileFile; s: Partial<Settings>; cs: Settings; sameModel: boolean; fixed: string[] };

/** null = not a profile (and the user was told so). */
async function readProfile(file: File): Promise<ProfileFile | null> {
  let p: ProfileFile;
  try {
    p = JSON.parse(await file.text());
  } catch {
    say("File bukan JSON yang valid.", "err");
    return null;
  }
  // profiles exported before the rename (spirit-tray-profile) still load
  const okButton = (b: unknown) => Array.isArray(b) && b.length === 4 && b.every((x) => Number.isFinite(Number(x)));
  if (!["wispmouse-profile", "spirit-tray-profile"].includes(p.format ?? "") || !p.settings || !Array.isArray(p.buttons) || !p.buttons.length || !p.buttons.every(okButton) || !view()) {
    say("Bukan file profil Wispmouse.", "err");
    return null;
  }
  return p;
}

function fitRate({ p, s, cs, fixed }: Fit): number {
  const c = caps();
  // polling goes by Hz, each mouse has its own list; a rate this mouse does not have is not rounded, it keeps its own.
  // before version 3 rate_hz could be from another list (as Preset.own_rate): on the very same model the index is right
  const byIdx = Number(p.version ?? 1) < 3 && !!p.driver && p.driver === c?.id && !!p.model && p.model === app.dev?.firmware?.model ? rates()[Number(s.rate_idx) - 1] : null;
  const hz = Number(byIdx ?? p.rate_hz ?? fileRates(p.driver)[Number(s.rate_idx) - 1]);
  const rateFits = rates().includes(hz) && rateOk(hz);
  const rate_idx = rateFits ? rates().indexOf(hz) + 1 : cs.rate_idx;
  if (!rateFits && rates().length && (hz ? hz !== rates()[cs.rate_idx - 1] : s.rate_idx != null && Number(s.rate_idx) !== cs.rate_idx)) fixed.push("polling");
  return rate_idx;
}

function fitDpi({ s, cs, fixed }: Fit): Pick<Settings, "dpi" | "dpi_count" | "active_stage"> {
  // caps.dpi_readonly: DPI is never written on this mouse, so the file's DPI and stage count aren't taken (like watch::fit_to_mouse)
  const dpiRO = !!caps()?.dpi_readonly;
  // a file with one DPI says nothing about the stage: its "stage 1" must not move this mouse to stage 1
  const stage = dpiRO && Number(s.dpi_count) === 1 && cs.dpi_count > 1 ? cs.active_stage : Number(s.active_stage ?? cs.active_stage);
  const count = !dpiRO && takesStages(Number(s.dpi_count)) && Array.isArray(s.dpi) && s.dpi.length >= Number(s.dpi_count) ? Number(s.dpi_count) : cs.dpi_count;
  const stageFits = stage >= 1 && stage <= count;
  if (!stageFits && stage !== cs.active_stage && cs.dpi_count > 1) fixed.push("stage aktif");
  const active_stage = stageFits ? stage : Math.min(cs.active_stage, count);
  if (dpiRO && Array.isArray(s.dpi) && (Number(s.dpi_count) !== cs.dpi_count || s.dpi.slice(0, cs.dpi_count).some((v, i) => Number(v) !== 0 && Number(v) !== cs.dpi[i])))
    fixed.push("DPI tidak diambil");
  const dpi = cs.dpi.map((d, i) => {
    if (dpiRO || i >= count) return d; // stages the mouse does not use stay as they are (often 0)
    const v = Array.isArray(s.dpi) && i < s.dpi.length ? Number(s.dpi[i]) : d;
    // 0 = "leave as is" (sent back unchanged); a value the mouse already holds is kept too (like dpiBad)
    const ok = v === 0 || dpiValid(v) || v === d ? v : snapDpi(v);
    if (ok !== v) fixed.push(`DPI stage ${i + 1}`);
    return ok;
  });
  return { dpi, dpi_count: count, active_stage };
}

function fitDebounce({ p, s, cs, sameModel, fixed }: Fit): number {
  const c = caps();
  let debounce_ms = cs.debounce_ms;
  // a model without debounce only held a stand-in; 255 = keep this mouse's own
  const fakeDeb = !sameModel && fromMouse(p.driver)?.debounce === false;
  if (c && c.debounce_max > 0 && !fakeDeb && s.debounce_ms != null && Number(s.debounce_ms) !== DEB_KEEP && Number.isFinite(Number(s.debounce_ms))) {
    const want = Number(s.debounce_ms);
    const opts = debOpts();
    debounce_ms = opts.length ? opts.reduce((a, b) => (Math.abs(b - want) < Math.abs(a - want) ? b : a)) : Math.min(c.debounce_max, Math.max(0, want));
    if (debounce_ms !== want) fixed.push("debounce");
  }
  return debounce_ms;
}

export async function importProfile(file: File) {
  const p = await readProfile(file);
  const cur = view();
  if (!p || !cur) return;
  // fit the file to this mouse: a profile from another model must not offer values this mouse refuses
  const s = p.settings!;
  const c = caps();
  const cs = cur.settings;
  const fixed: string[] = [];
  // only report a change when the file carried a different value (0 = unknown on both sides is no fix)
  const sameModel = p.driver ? p.driver === c?.id : !!p.model && p.model === app.dev?.firmware?.model;
  const fit: Fit = { p, s, cs, sameModel, fixed };
  const next: Settings = {
    ...cs,
    rate_idx: fitRate(fit),
    ...fitDpi(fit),
    scroll_reversed: c?.scroll_reverse === false || (!sameModel && fromMouse(p.driver)?.scroll_reverse === false) ? cs.scroll_reversed : Boolean(s.scroll_reversed ?? cs.scroll_reversed),
    debounce_ms: fitDebounce(fit),
  };
  // only the remappable slots are taken from the file (and only on a mouse that remaps); the rest stay as the mouse has them
  // buttons and light only from the same mouse model (files from older versions name just the model), and not the
  // filler table older versions exported for a mouse whose buttons they could not read (version 1: only the Spirit's
  // buttons, and those of a Spirit Pro file with a light, are real)
  const ownParts = sameModel && (Number(p.version) >= 2 || c?.id === "spirit" || !!p.light);
  if (!ownParts && c?.buttons !== false) fixed.push("tombol tidak diambil");
  if (!ownParts && p.light && c?.lighting) fixed.push("lampu tidak diambil");
  const buttons = c?.buttons === false || !ownParts ? cur.buttons : cur.buttons.map((b, i) => (remappable(c, limits()).includes(i) && p.buttons![i] && !unreadable(p.buttons![i].map(Number) as Button) ? (p.buttons![i].map(Number) as Button) : b));
  app.draft = { settings: next, buttons };
  app.draftProfile = app.dev?.profile ?? null;
  render();
  const withLight = ownParts && importLight(p.light);
  say(fixed.length ? `Profil dimuat dan disesuaikan dengan mouse ini (${[...new Set(fixed)].join(", ")}). Cek lalu tekan Terapkan.` : withLight ? "Profil dimuat. Tekan Terapkan, lalu simpan lampunya di tab Lampu." : "Profil dimuat. Cek lalu tekan Terapkan.", "info");
}
