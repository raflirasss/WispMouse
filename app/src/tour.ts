// Short first-run tour: 4 steps, each lights up one part of the real window and explains it in a small card.
// Shown once (ui.tourDone), again from Settings > App. Built on start and removed at the end: nothing stays running.
// The dim + blur around the lit part is four panels (top / bottom / left / right), so the lit part stays sharp.
// Texts are Indonesian sources; the window's translator turns them into English like every other text.

import { saveUi, ui } from "./sound";

type Step = {
  tab: string | null; // tab to show first (null = stay)
  target: () => HTMLElement | null; // part to light up (null = none: the card points at the tray instead)
  title: string;
  text: string;
};

const STEPS: Step[] = [
  {
    tab: null,
    target: () => document.getElementById("readouts"),
    title: "Status mouse, live",
    text: "Baterai, DPI aktif dan polling rate selalu terlihat di sini. Arahkan kursor ke angka atau tulisan bergaris titik untuk penjelasannya.",
  },
  {
    tab: "mouse",
    target: () => document.querySelector<HTMLElement>('.page[data-page="mouse"] section.panel'),
    title: "Atur mouse",
    text: "Ubah DPI, polling, debounce dan tombol di tab Mouse. Nyalakan \"Terapkan otomatis\" di kiri bawah supaya perubahan langsung dikirim ke mouse.",
  },
  {
    tab: null,
    target: () => null,
    title: "Tetap jalan di tray",
    text: "Menutup jendela tidak mematikan app: app tetap di tray (pojok kanan bawah layar). Klik kanan ikonnya untuk ganti DPI atau polling dengan cepat.",
  },
  {
    tab: "settings",
    target: () => document.getElementById("osd")?.closest("section") ?? null,
    title: "Popup & notifikasi",
    text: "Atur popup DPI dan baterai, pengingat ngecas dan ringkasan mingguan di sini. Pengaturan selalu ada di ikon gerigi kanan atas, dan tur ini bisa diulang dari sana.",
  },
];

const PAD = 6; // px of room around the lit part

let root: HTMLDivElement | null = null;
let step = 0;
let showTab: (name: string) => void = () => {};

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls: string, text = "") {
  const e = document.createElement(tag);
  e.className = cls;
  if (text) e.textContent = text;
  return e;
}

/** Lay the four dim panels, the ring and the card around the target (or the tray corner). */
function place() {
  if (!root) return;
  const s = STEPS[step];
  const t = s.target();
  const vw = innerWidth;
  const vh = innerHeight;
  const r = t?.getBoundingClientRect();
  const hole = r ? { x: Math.max(0, r.left - PAD), y: Math.max(0, r.top - PAD), w: Math.min(vw, r.width + PAD * 2), h: Math.min(vh, r.height + PAD * 2) } : { x: vw, y: vh, w: 0, h: 0 };
  hole.h = Math.min(hole.h, vh - hole.y); // a tall panel is cut at the window edge
  if (r) hole.w = Math.min(r.right + PAD, vw - 4) - hole.x; // the ring stays visible at the right edge
  const [top, bottom, left, right, ring, card] = [...root.children] as HTMLElement[];
  const set = (e: HTMLElement, x: number, y: number, w: number, h: number) => Object.assign(e.style, { left: `${x}px`, top: `${y}px`, width: `${Math.max(0, w)}px`, height: `${Math.max(0, h)}px` });
  set(top, 0, 0, vw, hole.y);
  set(bottom, 0, hole.y + hole.h, vw, vh - hole.y - hole.h);
  set(left, 0, hole.y, hole.x, hole.h);
  set(right, hole.x + hole.w, hole.y, vw - hole.x - hole.w, hole.h);
  set(ring, hole.x, hole.y, hole.w, hole.h);
  ring.style.opacity = r ? "1" : "0";

  const cw = card.offsetWidth;
  const ch = card.offsetHeight;
  let x: number;
  let y: number;
  if (!r) {
    // tray step: bottom-right corner, pointing at the tray just outside the window
    x = vw - cw - 20;
    y = vh - ch - 20;
  } else {
    x = Math.min(vw - cw - 12, Math.max(12, hole.x + hole.w / 2 - cw / 2));
    y = hole.y + hole.h + 12 + ch <= vh - 12 ? hole.y + hole.h + 12 : hole.y - ch - 12;
    if (y < 12) {
      // no room above or below (a tall panel): beside it, right or left; inside near the top as the last resort
      y = Math.min(vh - ch - 12, hole.y + 24);
      if (hole.x + hole.w + 12 + cw <= vw - 12) x = hole.x + hole.w + 12;
      else if (hole.x - 12 - cw >= 12) x = hole.x - 12 - cw;
    }
  }
  card.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
  card.dataset.tray = r ? "" : "1";
}

function render() {
  if (!root) return;
  const s = STEPS[step];
  if (s.tab) showTab(s.tab);
  s.target()?.scrollIntoView({ block: "nearest" });
  const card = root.lastElementChild as HTMLElement;
  card.querySelector(".tour-title")!.textContent = s.title;
  card.querySelector(".tour-text")!.textContent = s.text;
  card.querySelector(".tour-dots")!.innerHTML = STEPS.map((_, i) => `<i class="${i === step ? "on" : ""}"></i>`).join("");
  (card.querySelector(".tour-next") as HTMLElement).textContent = step === STEPS.length - 1 ? "Selesai" : "Lanjut →";
  requestAnimationFrame(place); // after the tab switch has laid out
}

/** Close it from outside (the mouse was unplugged); does nothing when no tour is open. */
export function endTour() {
  end();
}

function end() {
  if (!root) return;
  root.remove();
  root = null;
  removeEventListener("resize", place);
  document.removeEventListener("keydown", onKey, true);
  ui.tourDone = true;
  saveUi();
}

function onKey(e: KeyboardEvent) {
  if (e.key === "Escape") end();
  else if (e.key === "Enter" || e.key === "ArrowRight") next();
  else if (e.key === "ArrowLeft" && step > 0) (step--, render());
  else return;
  e.preventDefault();
  e.stopPropagation();
}

function next() {
  if (step >= STEPS.length - 1) return end();
  step++;
  render();
}

export function startTour(tabSwitch: (name: string) => void) {
  if (root) return;
  showTab = tabSwitch;
  step = 0;
  root = el("div", "tour");
  for (const side of ["top", "bottom", "left", "right"]) {
    const p = el("div", `tour-dim ${side}`);
    p.addEventListener("click", end); // a click outside the card closes the tour
    root.append(p);
  }
  root.append(el("div", "tour-ring"));
  const card = el("div", "tour-card");
  card.setAttribute("role", "dialog");
  card.append(el("b", "tour-title"), el("p", "tour-text"));
  const foot = el("div", "tour-foot");
  const skip = el("button", "tour-skip", "Lewati");
  const go = el("button", "tour-next primary");
  skip.addEventListener("click", end);
  go.addEventListener("click", next);
  foot.append(el("span", "tour-dots"), skip, go);
  card.append(foot);
  root.append(card);
  document.body.append(root);
  addEventListener("resize", place);
  document.addEventListener("keydown", onKey, true);
  render();
  go.focus();
}

/** First run: once, when the mouse is there (so the numbers it points at are filled in). */
export function maybeStartTour(ready: boolean, tabSwitch: (name: string) => void) {
  if (!ui.tourDone && ready) startTour(tabSwitch);
}
