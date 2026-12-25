// "Sensitivitas" tab: converts a mouse sensitivity between games and DPIs, with cm/360 and eDPI.
//   degrees per count = sensitivity × yaw,  cm/360 = 360 × 2.54 / (degrees per count × DPI)
// Two settings feel the same when a full turn takes the same distance, so everything goes through cm/360.
// The scale of each game was taken from public tables where two sources agree: fpsmath (github.com/animafps/fpsmath,
// AGPL-3.0), SensitivityMatcher (github.com/KovaaK/SensitivityMatcher, GPL-3.0) and the table on steamdb.com;
// the usual pairs were compared with the calculator on gamingsmart.com. No game is written to and nothing goes online.
import { $ } from "../core/dom";
import { numLocale } from "../i18n";
import { saveUi, ui } from "../widgets/sound";

type Game = {
  id: string;
  name: string;
  /** degrees one count turns at sensitivity 1 */
  yaw?: number;
  /** games without a straight scale: degrees per count of a setting, and back */
  deg?: (s: number) => number;
  sens?: (deg: number) => number;
  /** the turn also grows with the field of view: the FOV `yaw` / `deg` is for */
  fov?: number;
  /** decimals the game takes */
  dec: number;
  unit?: "%";
  min?: number;
  max?: number;
};

const CM = "cm360";
const GAMES: Game[] = [
  { id: "aimlabs", name: "Aim Labs", yaw: 0.05, dec: 3 },
  { id: "apex", name: "Apex Legends", yaw: 0.022, dec: 2 },
  { id: "arc", name: "ARC Raiders", yaw: 0.001361, dec: 2 },
  // a fixed turn plus the slider's: fits the published values within 0.02%
  { id: "bf6", name: "Battlefield 6", deg: (s) => s / 576 + 1 / 432, sens: (d) => (d - 1 / 432) * 576, dec: 0, min: 1 },
  { id: "cod", name: "Call of Duty / Warzone", yaw: 0.0066, dec: 2 },
  { id: "cs2", name: "Counter-Strike 2 / CS:GO", yaw: 0.022, dec: 3 },
  { id: "deadlock", name: "Deadlock", yaw: 0.044, dec: 2 },
  { id: "delta", name: "Delta Force", yaw: 0.01, dec: 2 },
  { id: "destiny2", name: "Destiny 2", yaw: 0.0066, dec: 0 },
  { id: "tarkov", name: "Escape from Tarkov", yaw: 0.125, dec: 2 },
  { id: "fortnite", name: "Fortnite", yaw: 0.005555, dec: 1, unit: "%" },
  { id: "halo", name: "Halo Infinite", yaw: 0.0225, dec: 1 },
  { id: "hunt", name: "Hunt: Showdown 1896", yaw: 0.042972, dec: 2 },
  { id: "l4d2", name: "Left 4 Dead 2", yaw: 0.022, dec: 2 },
  { id: "rivals", name: "Marvel Rivals", yaw: 0.0175, dec: 2 },
  { id: "minecraft", name: "Minecraft (Java)", deg: (s) => 1.2 * (0.003 * s + 0.2) ** 3, sens: (d) => (Math.cbrt(d / 1.2) - 0.2) / 0.003, dec: 0, unit: "%", min: 0, max: 200 },
  { id: "ow2", name: "Overwatch 2", yaw: 0.0066, dec: 2 },
  { id: "pubg", name: "PUBG: Battlegrounds", deg: (s) => (10 ** (s / 50)) / 225, sens: (d) => 50 * Math.log10(d * 225), fov: 80, dec: 0, min: 1, max: 100 },
  { id: "r6", name: "Rainbow Six Siege", yaw: 0.00572957795, dec: 0 },
  { id: "rust", name: "Rust", yaw: 0.135, fov: 90, dec: 2 },
  { id: "tf2", name: "Team Fortress 2", yaw: 0.022, dec: 2 },
  { id: "finals", name: "THE FINALS", yaw: 0.001, dec: 1 },
  { id: "titanfall2", name: "Titanfall 2", yaw: 0.022, dec: 2 },
  { id: "valorant", name: "Valorant", yaw: 0.07, dec: 3 },
];
const game = (id: string) => GAMES.find((g) => g.id === id);

/** cm for a full turn: 360 × 2.54 / (degrees per count × DPI) */
const TURN = 360 * 2.54;
/** cm/360 of a setting; the pseudo game "cm/360" is already one. */
export function cmOf(id: string, sens: number, dpi: number, fov?: number): number {
  const g = game(id);
  if (!g) return sens;
  const deg = (g.deg ? g.deg(sens) : sens * g.yaw!) * (g.fov ? (fov || g.fov) / g.fov : 1);
  return TURN / (deg * dpi);
}
/** The setting of a game for that cm/360, not rounded. */
export function sensOf(id: string, cm: number, dpi: number, fov?: number): number {
  const g = game(id);
  if (!g) return cm;
  const deg = TURN / (cm * dpi) / (g.fov ? (fov || g.fov) / g.fov : 1);
  return g.sens ? g.sens(deg) : deg / g.yaw!;
}

const saved = (ui.sens = { from: "cs2", to: "valorant", sens: "1", dpiA: "", dpiB: "", fovA: "", fovB: "", ...ui.sens });
const FIELDS = [["sn-sens", "sens"], ["sn-dpi-a", "dpiA"], ["sn-dpi-b", "dpiB"], ["sn-fov-a", "fovA"], ["sn-fov-b", "fovB"]] as const;

/** Active DPI and stages of the connected mouse; an empty DPI field follows it. */
let mouseDpi = 0;
let stages: number[] = [];

/** Both decimal marks work; anything that is not a number above 0 counts as empty. */
const num = (s: string) => {
  const n = Number(s.trim().replace("%", "").replace(",", "."));
  return n > 0 && Number.isFinite(n) ? n : 0;
};
/** A sensitivity as the game shows it: always a point, without trailing zeros. */
const show = (id: string, v: number) => {
  const g = game(id);
  return String(Number(v.toFixed(g ? g.dec : 2))) + (g?.unit ?? "");
};
const loc = (v: number, d: number) => v.toLocaleString(numLocale(), { maximumFractionDigits: d });
/** Rounded to what the game takes, or null when its slider does not go there. */
function rounded(id: string, v: number): number | null {
  const g = game(id);
  const r = Number(v.toFixed(g ? g.dec : 2));
  return !Number.isFinite(r) || r < (g?.min ?? 0) || r > (g?.max ?? Infinity) || (r === 0 && g?.min !== 0) ? null : r;
}
const tile = (label: string, value: string, sub: string, copy = "", cls = "") =>
  copy
    ? `<button class="tile ${cls}" data-sn-copy="${copy}" title="Klik untuk menyalin"><span>${label}</span><b>${value}</b><small>${sub}</small></button>`
    : `<div class="tile ${cls}"><span>${label}</span><b>${value}</b><small>${sub}</small></div>`;

const dash = "–";

function render() {
  const a = game(saved.from);
  const b = game(saved.to);
  const auto = mouseDpi || 800;
  const dpiA = num(saved.dpiA) || auto;
  const dpiB = num(saved.dpiB) || auto;
  const [fovA, fovB] = [num(saved.fovA), num(saved.fovB)];
  renderInputs(a, b, auto);

  // Minecraft starts at 0%, so 0 is a value there
  const sens = num(saved.sens);
  const ok = sens > 0 || (a?.min === 0 && saved.sens.trim() === "0");
  const cm = ok ? cmOf(saved.from, sens, dpiA, fovA) : 0;
  const exact = ok ? sensOf(saved.to, cm, dpiB, fovB) : NaN;
  const out = ok ? rounded(saved.to, exact) : null;

  const res = $<HTMLButtonElement>("sn-out");
  res.textContent = out == null ? "–" : show(saved.to, out);
  res.disabled = out == null;
  if (out == null) delete res.dataset.snCopy;
  else res.dataset.snCopy = String(out);

  // what is worth knowing about the result, one line
  $("sn-note").textContent = noteText(ok, cm, exact, out, dpiB, fovB);

  $("sn-tiles").innerHTML =
    tile("cm/360", ok ? loc(cm, 1) : dash, "jarak mouse untuk putar 360°") +
    tile("inci/360", ok ? loc(cm / 2.54, 1) : dash, "sama, dalam inci") +
    tile("eDPI asal", ok && a ? loc(sens * dpiA, 1) : dash, "sensitivitas × DPI") +
    tile("eDPI tujuan", out != null && b ? loc(out * dpiB, 1) : dash, "sensitivitas × DPI");

  $("sn-dpis").closest("section")!.hidden = !a || !ok;
  if (a && ok) renderDpis(a, sens, cm, dpiA, fovA);

  $("sn-all").closest("section")!.hidden = !ok;
  if (ok) renderGames(cm, dpiB, fovA, fovB);
  $("sn-all-dpi").textContent = `di ${dpiB} DPI, klik untuk menyalin`;
}

function renderInputs(a: Game | undefined, b: Game | undefined, auto: number) {
  for (const [side, g] of [["a", a], ["b", b]] as const) {
    $<HTMLInputElement>(`sn-dpi-${side}`).placeholder = String(auto);
    $<HTMLInputElement>(`sn-dpi-${side}`).disabled = !g; // cm/360 is the same at every DPI
    $(`sn-from-mouse-${side}`).hidden = !g || !mouseDpi || !!num(side === "a" ? saved.dpiA : saved.dpiB);
    $(`sn-fov-${side}`).closest("label")!.hidden = !g?.fov;
    $<HTMLInputElement>(`sn-fov-${side}`).placeholder = String(g?.fov ?? "");
  }
  $("sn-sens-lbl").textContent = a ? "Sensitivitas" : "cm/360";
  $("sn-out-lbl").textContent = b ? "Sensitivitas" : "cm/360";
}

function noteText(ok: boolean, cm: number, exact: number, out: number | null, dpiB: number, fovB: number): string {
  if (!ok) return saved.sens.trim() ? "Isi sensitivitas dengan angka di atas 0." : "Isi sensitivitas untuk melihat hasilnya.";
  if (out == null) return exact < (game(saved.to)?.max ?? Infinity) ? "Terlalu lambat untuk game tujuan. Turunkan DPI tujuan." : "Terlalu cepat untuk game tujuan. Naikkan DPI tujuan.";
  const real = cmOf(saved.to, out, dpiB, fovB);
  return Math.abs(real / cm - 1) > 0.005 && loc(real, 1) !== loc(cm, 1) ? `Dibulatkan sesuai game: 360° jadi ${loc(real, 1)} cm, aslinya ${loc(cm, 1)} cm.` : "";
}

/** The same game at other DPIs: the common ones plus the mouse's own stages. */
function renderDpis(a: Game, sens: number, cm: number, dpiA: number, fovA: number) {
  const dpis = [...new Set([400, 800, 1600, 3200, ...stages])].filter((d) => d > 0).sort((x, y) => x - y);
  $("sn-dpi-now").textContent = `${a.name} · ${show(saved.from, sens)} · ${dpiA} DPI`;
  $("sn-dpis").innerHTML = dpis
    .map((d) => {
      const v = rounded(a.id, sensOf(a.id, cm, d, fovA));
      const at = stages.indexOf(d);
      return tile(`${d} DPI`, v == null ? dash : show(a.id, v), at >= 0 ? `stage ${at + 1} mouse-mu` : "", v == null ? "" : String(v), d === dpiA ? "on" : "");
    })
    .join("");
}

/** Every game at the DPI of the second one. */
function renderGames(cm: number, dpiB: number, fovA: number, fovB: number) {
  $("sn-all").innerHTML = GAMES.map((g) => {
    const v = rounded(g.id, sensOf(g.id, cm, dpiB, g.id === saved.to ? fovB : g.id === saved.from ? fovA : 0));
    return `<button data-sn-copy="${v ?? ""}" title="Klik untuk menyalin" ${v == null ? "disabled" : ""} class="${g.id === saved.to ? "on" : ""}"><span>${g.name}</span><b>${v == null ? dash : show(g.id, v)}</b></button>`;
  }).join("");
}

/** The mouse's DPI changed (or it was unplugged: 0). */
export function setSensDpi(active: number, list: number[]) {
  if (active === mouseDpi && list.join() === stages.join()) return;
  mouseDpi = active;
  stages = list;
  render();
}
export { render as renderSens };

export function initSens(say: (text: string, kind?: "ok" | "err") => void) {
  const opts = `<option value="${CM}">cm/360 (game apa pun)</option>` + GAMES.map((g) => `<option value="${g.id}">${g.name}</option>`).join("");
  for (const [id, key] of [["sn-from", "from"], ["sn-to", "to"]] as const) {
    const sel = $<HTMLSelectElement>(id);
    sel.innerHTML = opts;
    if (saved[key] !== CM && !game(saved[key])) saved[key] = key === "from" ? "cs2" : "valorant";
    sel.value = saved[key];
    sel.addEventListener("change", () => {
      saved[key] = sel.value;
      const [fov, box] = key === "from" ? (["fovA", "sn-fov-a"] as const) : (["fovB", "sn-fov-b"] as const);
      saved[fov] = $<HTMLInputElement>(box).value = ""; // it was for the other game
      saveUi();
      render();
    });
  }
  for (const [id, key] of FIELDS) {
    $<HTMLInputElement>(id).value = saved[key];
    $(id).addEventListener("input", () => {
      saved[key] = $<HTMLInputElement>(id).value;
      saveUi();
      render();
    });
  }
  // the result becomes the new starting point
  $("sn-swap").addEventListener("click", () => {
    const out = $("sn-out").dataset.snCopy;
    [saved.from, saved.to] = [saved.to, saved.from];
    [saved.dpiA, saved.dpiB] = [saved.dpiB, saved.dpiA];
    [saved.fovA, saved.fovB] = [saved.fovB, saved.fovA];
    if (out) saved.sens = out;
    saveUi();
    $<HTMLSelectElement>("sn-from").value = saved.from;
    $<HTMLSelectElement>("sn-to").value = saved.to;
    for (const [id, key] of FIELDS) $<HTMLInputElement>(id).value = saved[key];
    render();
  });
  document.querySelector('.page[data-page="sens"]')!.addEventListener("click", async (e) => {
    const v = (e.target as HTMLElement).closest<HTMLElement>("[data-sn-copy]")?.dataset.snCopy;
    if (!v) return;
    try {
      await navigator.clipboard.writeText(v);
      say(`${v} disalin`, "ok");
    } catch {
      say("Gagal menyalin", "err");
    }
  });
  render();
}
