// Every mouse the drivers know, by brand, and going from one to another (each has its own address).
import { brandOf } from "../../data/brands";
import { DEV_MOUSE } from "../devmouse";
import { framed, OPEN } from "./frame";
import { ctl, URL_OPTS } from "./mice";
import { esc } from "../../core/dom";
import { byName, fold } from "./text";
import { isUnknown, type Row, UNKNOWN } from "./types";

function listAll(rows: Row[]) {
  const seenModel = new Set<string>();
  return rows
    .flatMap(({ caps: c, model }) => (model ? [model] : c.models.length ? c.models : [c.name]).map((name) => ({ id: c.id, model: name, detectOnly: !c.settings })))
    .filter((m) => !seenModel.has(`${m.id}|${m.model}`) && !!seenModel.add(`${m.id}|${m.model}`))
    .map((m) => ({ ...m, brand: isUnknown(m.model) ? UNKNOWN : brandOf(m.id) }))
    .map((m) => ({ ...m, brand: m.brand === "Lainnya" ? UNKNOWN : m.brand, shown: isUnknown(m.model) ? UNKNOWN : m.model, sub: isUnknown(m.model) ? `mirip ${m.id}` : m.id }))
    .map((m) => (m.id === DEV_MOUSE ? { ...m, brand: "Semua fitur", sub: "bukan mouse asli" } : m))
    .sort((a, b) => Number(b.id === DEV_MOUSE) - Number(a.id === DEV_MOUSE) || byName(a.brand, b.brand) || byName(a.shown, b.shown) || byName(a.id, b.id));
}
type Mouse = ReturnType<typeof listAll>[number];
export let mice: Mouse[] = [];
/** The mouse of the address, and its place in the list. */
export let cur!: Mouse;
export let at = 0;

export function initCatalog() {
  mice = listAll(ctl.rows);
  const firstOf = ctl.rows.find((r) => r.caps.id === ctl.current.id && !r.model)?.caps.models[0];
  const curModel = ctl.current.model ?? firstOf;
  at = Math.max(0, mice.findIndex((m) => m.id === ctl.current.id && m.model === curModel));
  cur = mice[at];
}

export const brandCount = () => new Set(mice.map((m) => m.brand)).size - 1; // without DEV MOUSE

export function go(i: number) {
  const m = mice[(i + mice.length) % mice.length];
  const p = new URLSearchParams(location.search);
  URL_OPTS.forEach((k) => p.delete(k));
  p.set("mouse", m.id);
  p.set("model", m.model);
  sessionStorage.setItem("wisp-dev-tab", document.body.dataset.tab ?? "mouse");
  reload(p);
}
export function reload(p: URLSearchParams) {
  // the outer page keeps the same address, so F5 stays on this mouse
  if (framed) parent.history.replaceState(null, "", `?${p}`);
  location.search = p.toString();
}

export function openPanel(on: boolean) {
  if (on) sessionStorage.setItem(OPEN, "1");
  else sessionStorage.removeItem(OPEN);
  (framed ? parent : window).location.reload();
}

/** The mice that match, by brand. `row`: one of them as HTML. */
export function rowsOf(text: string, row: (m: Mouse, i: number) => string) {
  const f = fold(text);
  let brand = "";
  const hits = mice.map((m, i) => ({ m, i })).filter(({ m }) => fold(m.brand + m.shown + m.id).includes(f) || fold(m.brand + m.sub).includes(f));
  const count = new Map<string, number>();
  hits.forEach(({ m }) => count.set(m.brand, (count.get(m.brand) ?? 0) + 1));
  return hits.map(({ m, i }) => (m.brand === brand ? "" : `<h4>${esc((brand = m.brand))}<i>${count.get(m.brand)}</i></h4>`) + row(m, i)).join("") || "<p>Tidak ada yang cocok.</p>";
}
export const label = (m: Mouse) => `<span>${esc(m.shown)}</span><small>${esc(m.sub)}</small>`;
