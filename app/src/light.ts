// Lighting tab: colour per DPI stage, on/off, effect (static / breathing / blink / rainbow), speed and brightness,
// with a live preview. UI only for now: nothing is sent to the mouse until the lighting bytes are proven on the
// device (safety rule). The choices are kept in localStorage so they survive a restart.

import type { DevState } from "./types";

const KEY = "wisp-light";
export const MODES = ["static", "breath", "blink", "rainbow"] as const;
type Mode = (typeof MODES)[number];
const MODE_NAMES: Record<Mode, string> = { static: "Statis", breath: "Napas", blink: "Kedip", rainbow: "Pelangi" };
const DEFAULT_COLORS = ["#ff3b30", "#34c759", "#0a84ff", "#ffd60a", "#64d2ff", "#bf5af2"];
const CHARGE_DEFAULT = "#ff6fb5"; // the pink the mouse shows while charging
const CHARGE = -1; // picker / preview index of the charging colour
const PALETTE = [
  "#ff3b30", "#ff9500", "#ffd60a", "#34c759", "#00c7be", "#64d2ff",
  "#0a84ff", "#5e5ce6", "#bf5af2", "#ff2d92", "#ffffff", "#8e8e93",
];

interface Light {
  on: boolean;
  mode: Mode;
  speed: number; // 1 slow .. 5 fast
  bright: number; // 10..100 %
  colors: string[]; // one per DPI stage
  charge: string; // while charging
  chargeMode: Mode; // while charging the light has its own effect, speed and brightness
  chargeSpeed: number;
  chargeBright: number;
  chargeOn: boolean;
}
const light: Light = {
  on: true,
  mode: "static",
  speed: 3,
  bright: 80,
  colors: [...DEFAULT_COLORS],
  charge: CHARGE_DEFAULT,
  chargeMode: "static",
  chargeSpeed: 3,
  chargeBright: 80,
  chargeOn: true,
  ...JSON.parse(localStorage.getItem(KEY) ?? "{}"),
};
const save = () => localStorage.setItem(KEY, JSON.stringify(light));

let stages: number[] = [400, 800, 1600, 3200, 6400, 12000];
let active = 1; // the mouse's active stage
let shown = 1; // the stage the preview shows (follows the mouse, or the row last clicked); CHARGE = charging
let seen = false; // got the mouse's stages at least once

/** The right-hand controls edit whatever is selected on the left: the DPI light, or the charging light. */
const charging = () => shown === CHARGE;
function fx() {
  return charging()
    ? { on: light.chargeOn, mode: light.chargeMode, speed: light.chargeSpeed, bright: light.chargeBright }
    : { on: light.on, mode: light.mode, speed: light.speed, bright: light.bright };
}
function setFx(k: "mode" | "speed" | "bright", v: Mode | number) {
  const key = charging() ? ({ mode: "chargeMode", speed: "chargeSpeed", bright: "chargeBright" } as const)[k] : k;
  (light as unknown as Record<string, Mode | number>)[key] = v;
  save();
  renderLight();
}


const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const hexOk = (s: string) => /^#[0-9a-f]{6}$/i.test(s);
const pad2 = (n: number) => String(n).padStart(2, "0");

/** The mouse's stages and active stage (from the state); the preview follows a DPI button press. */
export function setLightDev(dev: DevState | null) {
  const s = dev?.settings;
  if (!s) return;
  const next = s.dpi.slice(0, s.dpi_count);
  if (s.active_stage === active && next.join() === stages.join() && seen) return; // called on every render: skip if nothing changed
  const first = !seen;
  seen = true;
  const changed = s.active_stage !== active;
  stages = next;
  active = s.active_stage;
  if (changed || first) shown = active;
  renderLight();
}

export function renderLight() {
  const list = $("lt-stages");
  if (!list) return;
  while (light.colors.length < stages.length) light.colors.push(DEFAULT_COLORS[light.colors.length % DEFAULT_COLORS.length]);
  list.innerHTML = stages
    .map(
      (dpi, i) => `<li class="${i + 1 === active ? "active" : ""} ${i + 1 === shown ? "shown" : ""}" data-lt-row="${i + 1}">
        <span class="lt-num">${pad2(i + 1)}</span>
        <span class="lt-dpi">${dpi} DPI</span>
        <button type="button" class="lt-sw" data-lt-pick="${i}" style="--c:${light.colors[i]}" aria-label="Warna stage ${i + 1}"><i></i><span>${light.colors[i].toUpperCase()}</span></button>
      </li>`,
    )
    .join("");
  $("lt-charge").innerHTML = `<li class="${shown === CHARGE ? "shown" : ""} ${light.chargeMode === "rainbow" ? "rainbow" : ""} ${light.chargeOn ? "" : "off"}" data-lt-row="${CHARGE}">
      <span class="lt-num lt-bolt">⚡</span>
      <span class="lt-dpi">Mengisi daya</span>
      <button type="button" class="lt-sw" data-lt-pick="${CHARGE}" style="--c:${light.charge}" aria-label="Warna saat dicas"><i></i><span>${light.charge.toUpperCase()}</span></button>
    </li>`;
  const f = fx();
  $("lt-ctx").textContent = charging() ? "Mengatur lampu saat dicas" : "Mengatur lampu stage DPI";
  $("lt-ctx").classList.toggle("charge", charging());
  $<HTMLInputElement>("lt-on").checked = f.on;
  document.querySelectorAll<HTMLButtonElement>("#lt-mode button").forEach((b) => b.classList.toggle("on", b.dataset.mode === f.mode));
  $<HTMLInputElement>("lt-speed").value = String(f.speed);
  $<HTMLInputElement>("lt-bright").value = String(f.bright);
  $("lt-bright-out").textContent = `${f.bright}%`;
  // speed means nothing for a static colour; everything waits while the light is off
  $<HTMLInputElement>("lt-speed").disabled = !f.on || f.mode === "static";
  $<HTMLInputElement>("lt-bright").disabled = !f.on;
  document.querySelectorAll<HTMLButtonElement>("#lt-mode button").forEach((b) => (b.disabled = !f.on));
  $("lt-stages").classList.toggle("off", !light.on || light.mode === "rainbow");
  preview();
}

function preview() {
  const p = $("lt-preview");
  const f = fx();
  const c = charging() ? light.charge : (light.colors[shown - 1] ?? DEFAULT_COLORS[0]);
  p.style.setProperty("--c", c);
  p.style.setProperty("--b", String(f.bright / 100));
  p.style.setProperty("--dur", `${(6 - f.speed) * 0.55 + 0.4}s`);
  // charging has its own effect; it shows even with the normal light switched off
  p.dataset.mode = f.on ? f.mode : "off";
  $("lt-caption").textContent = charging()
    ? !light.chargeOn
      ? "Saat dicas · lampu mati"
      : light.chargeMode === "rainbow"
      ? "Saat dicas · Pelangi"
      : `Saat dicas · ${MODE_NAMES[light.chargeMode]}`
    : !light.on
    ? "Lampu mati"
    : light.mode === "rainbow"
      ? "Pelangi · semua warna bergantian"
      : `Stage ${shown} · ${stages[shown - 1] ?? ""} DPI · ${MODE_NAMES[light.mode]}`;
}

// ---- colour picker: a small themed panel with a palette and a hex field

const pop = document.createElement("div");
pop.className = "lt-pop";
pop.hidden = true;
document.body.append(pop);
let picking = -2; // NONE

const colorOf = (i: number) => (i === CHARGE ? light.charge : light.colors[i]);

function openPicker(i: number, anchor: HTMLElement) {
  picking = i;
  pop.innerHTML = `<div class="lt-pal">${PALETTE.map((c) => `<button type="button" data-c="${c}" style="--c:${c}" class="${c === colorOf(i).toLowerCase() ? "on" : ""}" aria-label="${c}"></button>`).join("")}</div>
    <label class="lt-hex"><i style="--c:${colorOf(i)}"></i><input id="lt-hex" maxlength="7" spellcheck="false" value="${colorOf(i).toUpperCase()}" /></label>`;
  pop.hidden = false;
  const r = anchor.getBoundingClientRect();
  const p = pop.getBoundingClientRect();
  const below = r.bottom + 4 + p.height <= innerHeight - 8;
  pop.style.top = `${below ? r.bottom + 4 : Math.max(8, r.top - 4 - p.height)}px`;
  pop.style.left = `${Math.max(8, Math.min(r.right - p.width, innerWidth - p.width - 8))}px`;
}
const NONE = -2;
const closePicker = () => ((pop.hidden = true), (picking = NONE));

function setColor(c: string) {
  if (picking === NONE || !hexOk(c)) return;
  if (picking === CHARGE) light.charge = c.toLowerCase();
  else light.colors[picking] = c.toLowerCase();
  shown = picking === CHARGE ? CHARGE : picking + 1; // show what is being edited
  save();
  const i = picking;
  renderLight();
  picking = i; // renderLight doesn't touch the picker; keep editing the same stage
  pop.querySelectorAll<HTMLElement>(".lt-pal button").forEach((b) => b.classList.toggle("on", b.dataset.c === colorOf(i)));
  pop.querySelector<HTMLElement>(".lt-hex i")?.style.setProperty("--c", colorOf(i));
}

pop.addEventListener("click", (e) => {
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-c]");
  if (b) {
    setColor(b.dataset.c!);
    closePicker();
  }
});
pop.addEventListener("input", (e) => {
  const t = e.target as HTMLInputElement;
  if (t.id !== "lt-hex") return;
  const v = t.value.startsWith("#") ? t.value : `#${t.value}`;
  if (hexOk(v)) setColor(v);
});
pop.addEventListener("keydown", (e) => e.key === "Enter" && closePicker());
document.addEventListener(
  "pointerdown",
  (e) => {
    if (pop.hidden) return;
    const t = e.target as HTMLElement;
    if (pop.contains(t) || t.closest(`[data-lt-pick="${picking}"]`)) return;
    closePicker();
  },
  true,
);
document.addEventListener("keydown", (e) => e.key === "Escape" && !pop.hidden && closePicker());
window.addEventListener("blur", closePicker);
document.addEventListener("scroll", (e) => !pop.contains(e.target as Node) && closePicker(), true);

export function initLight() {
  $("lt-mode").innerHTML = MODES.map((m) => `<button type="button" data-mode="${m}">${MODE_NAMES[m]}</button>`).join("");
  document.addEventListener("click", (e) => {
    const t = e.target as HTMLElement;
    const pick = t.closest<HTMLElement>("[data-lt-pick]");
    if (pick) {
      const i = Number(pick.dataset.ltPick);
      return picking === i ? closePicker() : openPicker(i, pick);
    }
    const row = t.closest<HTMLElement>("[data-lt-row]");
    if (row) return ((shown = Number(row.dataset.ltRow)), renderLight());
    const mode = t.closest<HTMLButtonElement>("#lt-mode button");
    if (mode) return setFx("mode", mode.dataset.mode as Mode);
    if (t.id === "lt-reset") return ((light.colors = [...DEFAULT_COLORS]), (light.charge = CHARGE_DEFAULT), save(), renderLight());
  });
  document.addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id === "lt-speed") setFx("speed", Number(t.value));
    else if (t.id === "lt-bright") setFx("bright", Number(t.value));
  });
  document.addEventListener("change", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id !== "lt-on") return;
    if (charging()) light.chargeOn = t.checked;
    else light.on = t.checked;
    save();
    renderLight();
  });
  renderLight();
}
