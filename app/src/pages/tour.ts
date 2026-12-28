// First-run tour: a walk past every part of the window. Each step lights up one part and explains it in a small card.
// Steps for features this mouse does not have (lighting, macros, battery...) are left out, so the length differs per mouse.
// Shown once (ui.tourDone), again from Settings > App. Built on start and removed at the end: nothing stays running.
// The dim + blur around the lit part is four panels (top / bottom / left / right), so the lit part stays sharp.
// Texts are Indonesian sources; the window's translator turns them into English like every other text.
// A new feature: add its step here, next to the tab it lives in.

import { saveUi, ui } from "../widgets/sound";

type Step = {
  tab: string | null; // tab to show first (null = stay)
  target: () => HTMLElement | null; // part to light up (null = none: the card points at the tray instead)
  title: string;
  text: string;
};

const q = (sel: string) => () => document.querySelector<HTMLElement>(sel);
/** The page exists for this mouse (applyCaps hides the tabs of what it can't do). */
const has = (tab: string) => !!document.querySelector(`.nav button[data-tab="${tab}"]:not(.cap-off)`);

function buildSteps(): Step[] {
  const side = !!document.querySelector('.page[data-page="mouse"] .panel.side > .field:not(.cap-off)'); // a few mice only have DPI
  const all: (Step | false)[] = [
    {
      tab: "mouse",
      target: q("#readouts"),
      title: "Status mouse, live",
      text: "Baterai, DPI aktif dan polling rate selalu terlihat di sini. Klik angkanya untuk membuka halamannya.",
    },
    {
      tab: "mouse",
      target: q("#tabs"),
      title: "Menu utama",
      text: "Semua fitur ada di tab ini. Yang tampil hanya yang didukung mouse-mu, jadi tiap mouse bisa berbeda.",
    },
    {
      tab: "mouse",
      target: q('.page[data-page="mouse"] section.panel'),
      title: side ? "Mouse: DPI dan sensor" : "Mouse: DPI",
      text: side
        ? "Geser atau ketik DPI tiap stage, lalu klik nomornya untuk memakainya. Pengaturan mouse lainnya, seperti polling rate, ada di sebelahnya. Arahkan kursor ke tulisan bergaris titik untuk penjelasannya."
        : "Geser atau ketik angka DPI yang kamu mau.",
    },
    {
      tab: "mouse",
      target: q(".bar"),
      title: "Terapkan perubahan",
      text: "Perubahan baru masuk ke mouse setelah kamu tekan Terapkan, dan bisa diurungkan. Mau langsung terkirim? Nyalakan \"Terapkan otomatis\". Impor dan ekspor ada di tombol titik tiga.",
    },
    has("buttons") && {
      tab: "buttons",
      target: q(".bt-view"),
      title: "Tombol: ganti fungsinya",
      text: "Klik tombol di gambar atau pilih dari daftar, lalu tentukan fungsinya, misalnya media, DPI, atau tombol keyboard.",
    },
    has("macro") && {
      tab: "macro",
      target: q(".mc-edit"),
      title: "Macro: rekam rangkaian tombol",
      text: "Tekan Rekam, ketik rangkaiannya, lalu simpan dan pasang ke tombol mouse.",
    },
    has("light") && {
      tab: "light",
      target: q(".lt-right"),
      title: "Lampu: warna dan efek",
      text: "Pilih efek, kecerahan dan warna lampu mouse. Gambarnya menunjukkan hasilnya sebelum disimpan.",
    },
    has("screen") && {
      tab: "screen",
      target: q(".sc-left"),
      title: "Layar: gambar di mouse",
      text: "Pilih gambar dari file atau gambar sendiri, lalu tampilkan di layar kecil mouse.",
    },
    {
      tab: "presets",
      target: q('.page[data-page="presets"] .panel'),
      title: "Preset: satu setelan per game",
      text: "Simpan setting mouse sekarang sebagai preset. Di Profil per aplikasi, preset bisa terpasang sendiri saat game-nya dibuka. Bagikan menyalinnya sebagai kode untuk teman.",
    },
    has("battery")
      ? {
          tab: "battery",
          target: q('.page[data-page="battery"] .panel'),
          title: "Statistik: baterai dan pemakaian",
          text: "Lihat riwayat baterai dan perkiraan kapan harus ngecas. Di Pemakaian ada jumlah klik dan jarak gerak mouse.",
        }
      : {
          tab: "stats",
          target: q("#usage-tiles"), // not the whole panel: the card needs room below it
          title: "Statistik: pemakaian mouse",
          text: "Lihat jumlah klik dan jarak gerak mouse, per jam atau per hari.",
        },
    {
      tab: "autoclick",
      target: q("#subtabs"),
      title: "Alat: fitur tambahan",
      text: "Autoclicker, kalkulator sensitivitas antar game, set kursor Windows, dan tes mouse untuk mengecek tombol, double-click, scroll, dan polling rate.",
    },
    {
      tab: "settings",
      target: q(".s-app"),
      title: "Pengaturan",
      text: "Tema, bahasa, suara, popup, notifikasi dan update ada di ikon gerigi. Klik kaca pembesar di sebelahnya untuk mencari. Ada yang tidak jalan? Pakai Laporan mouse. Tur ini juga bisa diulang dari sini.",
    },
    {
      tab: null,
      target: () => null,
      title: "Tetap jalan di tray",
      text: "Menutup jendela tidak mematikan app: app tetap di tray (pojok kanan bawah layar). Klik kanan ikonnya untuk ganti DPI atau polling dengan cepat.",
    },
    {
      tab: null,
      target: q("#donate"),
      title: "Dukung Wispmouse",
      text: "Wispmouse gratis, dan semua fiturnya tetap gratis. Kalau kamu terbantu, donasimu dipakai untuk memperbaiki bug dan menambah fitur, menambah dan mengetes mouse baru, serta sertifikat installer. Tombol ini membuka halaman donasi di browser.",
    },
  ];
  return all.filter((s) => !!s) as Step[];
}

const PAD = 6; // px of room around the lit part

let root: HTMLDivElement | null = null;
const sizes = new ResizeObserver(() => place());
let steps: Step[] = [];
let step = 0;
let back: () => void = () => {}; // to the page the tour was started from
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
  const s = steps[step];
  const t = s.target();
  const vw = innerWidth;
  const vh = innerHeight;
  const r = t?.getBoundingClientRect();
  const pad = t?.closest(".titlebar") ? 2 : PAD; // the title bar has no room for more
  const hole = r ? { x: Math.max(0, r.left - pad), y: Math.max(0, r.top - pad), w: Math.min(vw, r.width + pad * 2), h: Math.min(vh, r.height + pad * 2) } : { x: vw, y: vh, w: 0, h: 0 };
  const page = t?.closest("main")?.getBoundingClientRect();
  if (page) {
    // part of a page: never over the tabs or the footer, however tall it is
    const end = Math.min(hole.y + hole.h, page.bottom);
    hole.y = Math.max(hole.y, page.top);
    hole.h = end - hole.y;
  }
  if (r) hole.w = Math.min(r.right + pad, vw - 4) - hole.x; // the ring stays visible at the right edge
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
      // no room above or below (a tall panel): beside it, right or left; in its bottom right corner as the last resort
      y = Math.min(vh - ch - 12, hole.y + 24);
      if (hole.x + hole.w + 12 + cw <= vw - 12) x = hole.x + hole.w + 12;
      else if (hole.x - 12 - cw >= 12) x = hole.x - 12 - cw;
      else (x = hole.x + hole.w - cw - 24), (y = hole.y + hole.h - ch - 24);
    }
  }
  card.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
  card.dataset.tray = r ? "" : "1";
}

function render() {
  if (!root) return;
  const s = steps[step];
  if (s.tab) showTab(s.tab);
  s.target()?.scrollIntoView({ block: "nearest" });
  const card = root.lastElementChild as HTMLElement;
  card.querySelector(".tour-title")!.textContent = s.title;
  card.querySelector(".tour-text")!.textContent = s.text;
  card.querySelector(".tour-count")!.textContent = `${step + 1} / ${steps.length}`;
  (card.querySelector(".tour-back") as HTMLElement).hidden = step === 0;
  (card.querySelector(".tour-skip") as HTMLElement).hidden = step === steps.length - 1; // only "Selesai" is left
  const go = card.querySelector<HTMLElement>(".tour-next")!;
  go.textContent = step === steps.length - 1 ? "Selesai" : "Lanjut →";
  go.focus();
  requestAnimationFrame(place); // after the tab switch has laid out
  sizes.disconnect(); // and again when the part grows (charts and lists that load a moment later)
  const t = s.target();
  if (t) sizes.observe(t);
}

/** Close it from outside (the mouse was unplugged); does nothing when no tour is open. */
export function endTour() {
  end();
}

function end() {
  if (!root) return;
  root.remove();
  root = null;
  sizes.disconnect();
  removeEventListener("resize", place);
  document.removeEventListener("keydown", onKey, true);
  ui.tourDone = true;
  back();
  saveUi();
}

function onKey(e: KeyboardEvent) {
  if (e.key === "Escape") end();
  else if (e.key === "Enter" || e.key === "ArrowRight") next();
  else if (e.key === "ArrowLeft") prev();
  else return;
  e.preventDefault();
  e.stopPropagation();
}

function next() {
  if (step >= steps.length - 1) return end();
  step++;
  render();
}

function prev() {
  if (step > 0) step--, render();
}

export function startTour(tabSwitch: (name: string) => void) {
  if (root) return;
  showTab = tabSwitch;
  steps = buildSteps();
  step = 0;
  const from = document.body.dataset.tab ?? "mouse";
  const sub = ui.sub; // the tour opens pages itself: they don't count as "used last"
  back = () => (showTab(from), (ui.sub = sub));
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
  const prevBtn = el("button", "tour-back", "←");
  prevBtn.title = "Kembali";
  prevBtn.setAttribute("aria-label", "Kembali");
  prevBtn.addEventListener("click", prev);
  const go = el("button", "tour-next primary");
  skip.addEventListener("click", end);
  go.addEventListener("click", next);
  const count = el("span", "tour-count");
  count.dataset.noTr = "";
  foot.append(count, skip, prevBtn, go);
  card.append(foot);
  root.append(card);
  document.body.append(root);
  addEventListener("resize", place);
  document.addEventListener("keydown", onKey, true);
  render();
}

/** First run: once, when the mouse is there (so the numbers it points at are filled in). */
export function maybeStartTour(ready: boolean, tabSwitch: (name: string) => void) {
  if (!ui.tourDone && ready) startTour(tabSwitch);
}
