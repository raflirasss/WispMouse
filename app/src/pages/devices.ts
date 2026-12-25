// The list of supported mice.
import { $, esc } from "../core/dom";
import { app } from "../core/state";
import type { Supported } from "../core/types";
import { brandOf, STABLE } from "../data/brands";
import { tr } from "../i18n";

 // "" = all
let sdQuery = "";

/** for search: case, spaces, dashes and dots don't matter ("gpro x" finds "G PRO X", "a9" finds "A-9") */
const fold = (s: string) => s.toLowerCase().replace(/[\s\-_.·/]+/g, "");

/** the name with every match of the search marked; matches ignore spaces/dashes like fold() */
function marked(name: string) {
  const q = fold(sdQuery);
  if (!q) return esc(name);
  // map each folded character back to its place in the name
  const pos: number[] = [];
  let f = "";
  for (let i = 0; i < name.length; i++) {
    const c = fold(name[i]);
    if (c) (f += c), pos.push(i);
  }
  const hit = new Array<boolean>(name.length).fill(false);
  for (let at = f.indexOf(q); at >= 0; at = f.indexOf(q, at + q.length))
    for (let k = pos[at]; k <= pos[at + q.length - 1]; k++) hit[k] = true;
  let out = "";
  for (let i = 0; i < name.length; i++) {
    if (hit[i] && !hit[i - 1]) out += "<mark>";
    out += esc(name[i]);
    if (hit[i] && !hit[i + 1]) out += "</mark>";
  }
  return out;
}

/** Unplugged: a link to the Supported devices page instead of the full list. */
export function renderSupported(show: boolean) {
  $("to-devices").hidden = !show || app.supported.length === 0;
}

/** Detected-only rows already carry the "terdeteksi" tag: drop the same words from the driver's model name. */
const detName = (n: string) => n.replace(/; terdeteksi saja\)$/, ")").replace(/ \(terdeteksi saja(?:, ([^)]+))?\)$/, (_, rest) => (rest ? ` (${rest})` : ""));

/** Supported devices page (opened from Settings): brands A-Z on the left, their models on the right. */
export function renderDevices() {
  const groups = new Map<string, Supported[]>();
  for (const m of app.supported.filter((x) => !x.hidden)) {
    const b = brandOf(m.driver);
    if (!groups.has(b)) groups.set(b, []);
    // one model can sit in two sensor tables of one driver family (ATK): list it once
    const key = (n: string) => n.toUpperCase().replace(/\s+/g, "");
    if (!groups.get(b)!.some((x) => key(x.name) === key(m.name))) groups.get(b)!.push(m);
  }
  for (const ms of groups.values()) ms.sort((a, b) => +STABLE.has(b.name) - +STABLE.has(a.name)); // tested ones first
  if (app.sdBrand && !groups.has(app.sdBrand)) app.sdBrand = "";
  const names = [...groups.keys()].sort((a, b) => a.localeCompare(b, "en", { sensitivity: "base" }));
  // search: by model name or brand
  const q = fold(sdQuery);
  if (q)
    for (const [b, ms] of groups) {
      const hits = fold(b).includes(q) ? ms : ms.filter((m) => fold(m.name).includes(q));
      if (hits.length || b === app.sdBrand) groups.set(b, hits);
      else groups.delete(b);
    }
  const brands = names.filter((b) => groups.has(b));
  const row = (key: string, label: string, n: number) =>
    `<button data-sd="${esc(key)}"${app.sdBrand === key ? ` class="on" aria-current="true"` : ""}><b>${esc(label)}</b><span>${n}</span></button>`;
  const total = [...groups.values()].reduce((n, ms) => n + ms.length, 0);
  const list = $("sd-brands");
  const keepFocus = list.contains(document.activeElement);
  list.innerHTML = row("", "Semua", total) + brands.map((b) => row(b, b, groups.get(b)!.length)).join("");
  if (keepFocus) list.querySelector<HTMLElement>(".on")?.focus();
  $("sd-main").scrollTop = 0;
  $("sd-list").innerHTML = (brands
    .filter((b) => (!app.sdBrand || b === app.sdBrand) && groups.get(b)!.length)
    .map((b) => `<h3>${esc(b)}</h3><ul>${groups.get(b)!
      .map((m) =>
        m.settings === false
          ? `<li class="det" title="Terdeteksi saja: pengaturannya belum bisa diubah dari Wispmouse">${marked(detName(m.name))}<i>terdeteksi</i></li>`
          : STABLE.has(m.name)
            ? `<li title="Stable">${marked(m.name)}<i class="sd-ok">SUPPORTED</i></li>`
            : `<li title="${m.verified ? "" : "Dibuat dari software resmi, belum dites di mouse asli"}">${marked(m.name)}</li>`,
      )
      .join("")}</ul>`)
    .join("") || `<p class="sd-empty">${esc(tr("Belum ada mouse yang cocok dengan"))} “${esc(sdQuery.trim())}”${app.sdBrand ? ` ${esc(tr("di"))} ${esc(app.sdBrand)}` : ""}.</p>`) + notYet();
}

/** Mice with a driver that cannot open them yet: one plain line, no promise of features. */
function notYet() {
  const q = fold(sdQuery);
  const ms = app.supported.filter((m) => m.hidden && (!app.sdBrand || brandOf(m.driver) === app.sdBrand) && (!q || fold(`${brandOf(m.driver)}${m.name}`).includes(q)));
  return ms.length ? `<p class="hint sd-not-yet">${ms.map((m) => `<span>${esc(`${brandOf(m.driver)} ${m.name}`)}</span>`).join(", ")}: <span>belum didukung</span></p>` : "";
}

export function initDevices() {
  $<HTMLInputElement>("sd-search").addEventListener("input", (e) => ((sdQuery = (e.target as HTMLInputElement).value), renderDevices()));
  $<HTMLInputElement>("sd-search").addEventListener("keydown", (e) => {
    const t = e.target as HTMLInputElement;
    if (e.key === "Escape" && t.value) e.stopPropagation(), (t.value = sdQuery = ""), renderDevices();
  });
}
