// The dev panel: what it shows and what its buttons do.
import type { DevState, Settings } from "../../core/types";
import { DEV_MOUSE } from "../devmouse";
import { at, brandCount, cur, go, label, mice, openPanel, reload, rowsOf } from "./catalog";
import { framed } from "./frame";
import { awake, base, change, changeUnit, connect, ctl, hasBattery, hasOnboard, main, modeOf, more, moved, onlyMain, params, plugged, push, remove, save, sim, u, units, use } from "./mice";
import { initPicker, openPick, picked } from "./picker";
import { sample } from "./popup";
import { esc } from "../../core/dom";
import { fold } from "./text";
import { KEY, type Sim, type Unit, UNKNOWN } from "./types";

export const panel = document.createElement("aside");
const opener = document.createElement("button");
let list!: HTMLElement;
let search!: HTMLInputElement;
let range!: HTMLInputElement;

const btn = (act: string, label: string, tip = "") => `<button type="button" data-act="${act}"${tip ? ` title="${esc(tip)}"` : ""}>${label}</button>`;

export function initPanel() {
  panel.className = "dv-panel";
  panel.dataset.noTr = "";
  panel.innerHTML = panelHtml();
  opener.className = "dv-open";
  opener.dataset.noTr = "";
  opener.title = "Buka dev mode (cuma ada di preview)";
  opener.innerHTML = `<b>DEV</b><span>${esc(cur.shown)}</span>`;
  list = panel.querySelector<HTMLElement>(".dv-list")!;
  search = panel.querySelector<HTMLInputElement>("input[type=search]")!;
  range = panel.querySelector<HTMLInputElement>("input[type=range]")!;
  initPicker();
  panel.addEventListener("click", (e) => {
    e.stopPropagation(); // the app closes its menus on clicks of its own only
    const b = (e.target as Element).closest<HTMLButtonElement>("button");
    const x = units.find((x) => x.id === b?.dataset.unit);
    const what = b?.dataset.do;
    const row = units.find((o) => o.id === (e.target as Element).closest<HTMLElement>("[data-row]")?.dataset.row);
    if (b?.dataset.pick) picked(Number(b.dataset.pick));
    else if (x && what === "swap") openPick(b!, x);
    else if (!b && row && row !== u) {
      if (!plugged(row)) row.sim.conn = "24";
      use(row.id);
      save();
    } else if (b?.dataset.add) {
      const m = mice[Number(b.dataset.add)];
      connect(m.id, m.model);
      moved();
    } else if (x && what === "gone") {
      remove(x);
    } else if (x) changeUnit(x, { conn: what === "sleep" ? "sleep" : what === "out" ? "off" : "24", ...(what === "wake" && x.sim.pct === 0 ? { pct: 1 } : {}) });
    else if (b?.dataset.i) go(Number(b.dataset.i));
    else if (b?.dataset.act) act(b.dataset.act);
  });
  panel.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Escape") search.value ? ((search.value = ""), drawList()) : openPanel(false);
    if (e.key === "Enter" && e.target === search) list.querySelector<HTMLButtonElement>("button")?.click();
  });
  search.addEventListener("input", drawList);
  range.addEventListener("input", () => (stopRun(), change({ pct: Number(range.value) })));
  opener.addEventListener("click", () => openPanel(true));
}

const panelHtml = () => `
  <div class="dv-head">
    <div class="dv-title"><b>Dev mode</b>${btn("prev", "‹", "Mouse sebelumnya")}${btn("next", "›", "Mouse berikutnya")}${btn("close", "×", "Tutup panel")}</div>
    <div class="dv-now"><strong>${esc(cur.shown)}</strong><small>${esc(cur.brand)} · ${cur.id === DEV_MOUSE ? "bukan mouse asli" : `${at} dari ${mice.length - 1} mouse, ${brandCount()} merek`}</small></div>
    <input type="search" placeholder="Cari merek atau model" aria-label="Cari merek atau model" spellcheck="false">
  </div>
  <div class="dv-list"></div>
  <div class="dv-ctl">
    <h4>Mouse tersambung <output data-o="count"></output></h4>
    <div class="dv-units"></div>
    <div class="dv-row">${btn("pick", "+ Mouse lain", "Pilih mouse yang mau dicolok lagi")}${btn("more:same", "+ Model sama", "Dua mouse dengan model yang sama: di aplikasi diberi #1 dan #2")}${btn("more:one", "Satu saja", "Cabut semua mouse tambahan")}</div>
    <h4>Koneksi <output data-o="who"></output></h4>
    <div class="dv-row">${btn("conn:24", "2.4 GHz")}${btn("conn:cable", "Kabel USB-C", "Mouse dicolok langsung ke PC, sekalian mengisi baterai")}${btn("conn:bt", "Bluetooth")}</div>
    <div class="dv-row c4">${btn("conn:sleep", "Tidur")}${btn("conn:off", "Dicabut")}${btn("conn:official", "App resmi", "App resmi mereknya sedang terbuka")}${btn("conn:new", "Belum ada", "Wispmouse belum pernah melihat mouse")}</div>
    <h4>Casan</h4>
    <div class="dv-row">${btn("plug:none", "Lepas")}${btn("plug:cable", "Kabel USB-C")}${btn("plug:dock", "Dock")}</div>
    <h4>Baterai <output data-o="pct"></output></h4>
    <input type="range" min="0" max="100" aria-label="Isi baterai">
    <div class="dv-row c4">${btn("pct:5", "Sekarat")}${btn("pct:20", "Lemah")}${btn("pct:50", "50%")}${btn("pct:100", "Penuh")}</div>
    <div class="dv-row c2">${btn("run", "Percepat", "Baterai turun cepat, atau naik cepat kalau sedang dicas")}${btn("t:stale", "Data lama", "Mouse tidak mengirim angka baru, yang tampil angka terakhir")}${btn("pct:null", "Tak terbaca")}${btn("pct:-1", "Tanpa baterai")}</div>
    <h4>Ditekan di mouse</h4>
    <div class="dv-row">${btn("stage", "Tombol DPI")}${btn("dpi:-1", "DPI −")}${btn("dpi:1", "DPI +")}${btn("rate", "Polling")}${btn("profile", "Profil")}${btn("onboard", "Onboard", "Logitech memakai profil di dalam mouse")}${btn("onboard-save", "Onboard+", "Logitech yang stage DPI, tombol, macro dan profilnya bisa disimpan permanen")}${btn("swap", "Ganti stage", "Daftar stage di mouse diubah aplikasi lain")}</div>
    <h4>Kondisi</h4>
    <div class="dv-row">${btn("t:unknown", UNKNOWN, "Modelnya belum dikenal: cuma setting dasar")}${btn("t:readonly", "Cuma baca")}${btn("t:reject", "Tolak ubah", "Semua perubahan ditolak mouse")}${btn("t:unread", "Nilai ?", "DPI dan polling tidak terbaca")}${btn("clicker", "Autoclicker", "Autoclicker software menyala atau mati: selama menyala, jendela terkunci")}${btn("t:slow", "Maks 1000 Hz", "Koneksi ini membatasi polling")}${btn("t:error", "Error")}</div>
    <h4>Update app</h4>
    <div class="dv-row c4">${btn("upd:none", "Terbaru")}${btn("upd:download", "Unduh")}${btn("upd:ready", "Siap")}${btn("upd:offline", "Offline")}</div>
    <h4>Contoh popup</h4>
    <div class="dv-row c4">${btn("pop:low", "Lemah")}${btn("pop:full", "Penuh")}${btn("pop:charge", "Dicas")}${btn("pop:uncharge", "Lepas")}${btn("pop:link", "Nyambung")}${btn("pop:dpi", "DPI")}${btn("pop:unplug", "Di dock")}${btn("pop:weekly", "Mingguan")}</div>
    <h4></h4>
    <div class="dv-row c2">${btn("reset", "Kembalikan semua")}${btn("copy", "Salin link", "Link ke mouse ini")}</div>
  </div>`;

function drawList() {
  list.innerHTML = rowsOf(search.value, (m, i) => `<div class="dv-item"><button type="button" data-i="${i}" class="${i === at ? "on" : ""}" title="${esc(m.shown)}">${label(m)}</button><button type="button" data-add="${i}" title="Colok juga, jadi ada dua mouse atau lebih" aria-label="Colok juga ${esc(m.shown)}">+</button></div>`);
  if (!fold(search.value)) list.querySelector(".on")?.scrollIntoView({ block: "center" });
  else list.scrollTop = 0;
}

let run = 0;
let upd = "none";
function drawUnits() {
  const twin = (x: Unit) => (units.filter((o) => o.name === x.name).length > 1 ? ` #${units.filter((o) => o.name === x.name).indexOf(x) + 1}` : "");
  const b = (act: string, id: string, label: string, tip: string) => `<button type="button" data-unit="${id}" data-do="${act}" title="${esc(tip)}">${label}</button>`;
  const focus = (panel.ownerDocument.activeElement as HTMLElement | null)?.dataset;
  const box = panel.querySelector(".dv-units")!;
  box.innerHTML = units
    .map((x) => {
      const on = plugged(x);
      const says = !on ? "Dicabut" : x.sim.conn === "sleep" ? "Tidur" : x.sim.conn === "official" ? "App resmi terbuka" : `${modeOf(x.sim)}${x.battery && x.sim.pct != null && x.sim.pct >= 0 ? ` · ${x.sim.pct}%` : ""}`;
      return `<div class="dv-unit${x === u ? " on" : ""}${awake(x) ? "" : " off"}" data-row="${x.id}"${x === u ? "" : ' title="Klik untuk memakai mouse ini"'}><button type="button" class="nm" data-unit="${x.id}" data-do="swap" title="${esc(x.name)} · klik untuk ganti mouse"><span>${esc(x.name)}${twin(x)}</span></button><small>${x === u ? "Dipakai · " : ""}${says}</small>${
        on ? b(x.sim.conn === "sleep" ? "wake" : "sleep", x.id, x.sim.conn === "sleep" ? "Bangun" : "Tidur", "Mouse tidur atau dibangunkan") : ""
      }${b(on ? "out" : "in", x.id, on ? "Cabut" : "Colok", on ? "Dongle atau kabelnya dicabut" : "Colok lagi")}${x === main ? "" : b("gone", x.id, "×", "Hapus dari daftar ini")}</div>`;
    })
    .join("");
  if (focus?.unit) box.querySelector<HTMLElement>(`[data-unit="${focus.unit}"][data-do="${focus.do}"]`)?.focus();
  out("count", String(units.filter(plugged).length));
  out("who", units.length > 1 ? u.name + twin(u) : "");
}
const out = (o: string, text: string) => (panel.querySelector(`[data-o="${o}"]`)!.textContent = text);
export function drawPanel() {
  drawUnits();
  const d = ctl.get();
  const s = d.settings;
  const seen = sim.conn !== "new";
  const live = d.connected && d.responding && !!s;
  const on: Record<string, boolean> = { [`conn:${sim.conn === "24" && sim.plug === "cable" ? "cable" : sim.conn}`]: true, [`plug:${sim.plug}`]: true, [`pct:${sim.pct}`]: hasBattery, [`upd:${upd}`]: true, run: !!run, clicker: ctl.prefs().autoclick_running, onboard: u === main && params.get("try") === "onboard", "onboard-save": u === main && params.get("try") === "onboard-save" };
  for (const k of ["unknown", "readonly", "reject", "unread", "slow", "error", "stale"] as const) on[`t:${k}`] = sim[k];
  const off: Record<string, boolean> = {
    stage: !live || s!.dpi_count < 2, "dpi:-1": !live, "dpi:1": !live, rate: !live || rates().length < 2, profile: !live || ctl.profiles() < 2 || !d.profile,
    "more:one": units.length < 2, onboard: !hasOnboard || u !== main, "onboard-save": !hasOnboard || u !== main, swap: !live, run: !hasBattery || !seen || sim.pct == null || sim.pct === -1, "plug:dock": !hasBattery,
    "t:slow": !base.caps || base.caps.rates_hz.every((r) => r <= 1000), "t:readonly": !base.settings, "t:unread": !base.settings, "t:reject": !base.settings, "t:stale": !hasBattery || !seen || sim.pct == null || sim.pct === -1,
  };
  panel.querySelectorAll<HTMLButtonElement>(".dv-ctl [data-act]").forEach((b) => {
    const a = b.dataset.act!;
    b.classList.toggle("on", !!on[a]);
    b.disabled = !!off[a] || (a.startsWith("pct:") && !hasBattery);
  });
  range.disabled = !hasBattery || sim.pct === -1;
  range.value = String(Math.max(0, sim.pct ?? 0));
  range.style.setProperty("--p", `${range.value}%`);
  out("pct", !hasBattery || sim.pct === -1 ? "tidak ada" : sim.pct == null ? "?" : `${sim.pct}%`);
}

export const focusUnit = (id: string) => panel.querySelector<HTMLElement>(`[data-unit="${id}"][data-do="swap"]`)?.focus({ preventScroll: true });

const rates = () => {
  const c = ctl.get().caps;
  const lim = ctl.get().limits?.rates_hz;
  return (c?.rates_hz ?? []).map((hz, i) => ({ hz, idx: i + 1 })).filter((r) => !lim || lim.includes(r.hz));
};
export function stopRun() {
  clearInterval(run);
  run = 0;
}
function tick() {
  const p = sim.pct ?? 0;
  const up = sim.plug !== "none";
  if (up ? p >= 100 : p <= 0) return stopRun(), drawPanel();
  const n = p + (up ? 1 : -1);
  change(n === 0 ? { pct: 0, conn: "sleep" } : { pct: n }); // empty: the mouse stops answering
}
/** Something done on the mouse itself. */
function onMouse(fn: (s: Settings, d: DevState) => void) {
  const d = structuredClone(ctl.get());
  fn(d.settings!, d);
  push(d);
}

/** A button on the mouse itself. */
function press(k: string, v: string) {
  const c = ctl.get().caps;
  if (k === "stage") {
    onMouse((s) => (s.active_stage = (Math.max(0, s.active_stage) % s.dpi_count) + 1));
    ctl.emit("dpi-button", ctl.get().settings!.active_stage);
  } else if (k === "dpi")
    onMouse((s, d) => {
      const i = Math.max(0, s.active_stage - 1);
      const r = c!.dpi_ranges?.find((x) => s.dpi[i] >= x.min && s.dpi[i] <= x.max);
      const step = Math.max(100, r?.step ?? c!.dpi_step);
      s.dpi[i] = Math.min(d.firmware?.max_dpi || c!.dpi_max, Math.max(c!.dpi_min, (Math.round(s.dpi[i] / step) + Number(v)) * step));
    });
  else if (k === "rate")
    onMouse((s) => {
      const r = rates();
      s.rate_idx = r[(r.findIndex((x) => x.idx === s.rate_idx) + 1) % r.length].idx;
    });
  else if (k === "profile") {
    // the mouse only goes to an enabled profile
    const on = ctl.get().stored?.enabled;
    let n = ctl.get().profile ?? 0;
    do n = (n % ctl.profiles()) + 1;
    while (on && !on[n - 1] && n !== ctl.get().profile);
    ctl.setProfile(n);
    drawPanel();
  } else if (k === "swap")
    onMouse((s) => (s.dpi = s.dpi.map((v, i) => (i < s.dpi_count ? 400 * (i + 1) : v))));
}

function act(a: string) {
  const [k, v] = a.split(":");
  if (k === "prev") go(at - 1);
  else if (k === "next") go(at + 1);
  else if (k === "close") openPanel(false);
  else if (a === "conn:cable") change({ conn: "24", plug: "cable", ...(sim.pct === 0 ? { pct: 1 } : {}) }); // the cable is a connection and a charger
  else if (a === "conn:24") change({ conn: "24", ...(sim.plug === "cable" ? { plug: "none" as const } : {}) });
  else if (k === "conn") change({ conn: v as Sim["conn"], ...(v === "bt" && sim.plug === "cable" ? { plug: "none" as const } : {}) });
  // power on a mouse that ran empty wakes it
  else if (k === "plug") change({ plug: v as Sim["plug"], ...(sim.conn === "sleep" && sim.pct === 0 && v !== "none" ? { conn: "24" as const, pct: 1 } : {}) });
  else if (k === "pct") stopRun(), change({ pct: v === "null" ? null : Number(v) });
  else if (k === "run") {
    if (run) stopRun();
    else run = window.setInterval(tick, 250);
    drawPanel();
  } else if (["stage", "dpi", "rate", "profile", "swap"].includes(k)) press(k, v);
  else if (k === "onboard" || k === "onboard-save") {
    const p = new URLSearchParams(location.search);
    if (p.get("try") === k) p.delete("try");
    else p.set("try", k);
    reload(p);
  } else if (k === "t") change({ [v]: !sim[v as "unknown"] });
  else if (k === "upd") {
    upd = v;
    ctl.setUpdate(v as "none");
    drawPanel();
  } else if (k === "clicker") ctl.setClicker(!ctl.prefs().autoclick_running);
  else if (k === "more") more(v);
  else if (k === "pick") openPick(panel.querySelector<HTMLElement>('[data-act="pick"]')!, null);
  else if (k === "pop") sample(v);
  else if (k === "reset") {
    onlyMain();
    sessionStorage.removeItem(KEY);
    go(at);
  } else if (k === "copy") navigator.clipboard?.writeText(`${location.origin}/?mouse=${encodeURIComponent(cur.id)}&model=${encodeURIComponent(cur.model)}`).catch(() => {});
}

export function mount() {
  if (framed) {
    // take over from the panel of the mouse before: its search and scroll position stay
    const old = parent.document.querySelector(".dv-panel");
    const from = old?.querySelector<HTMLInputElement>("input[type=search]");
    search.value = from?.value ?? "";
    const y = [".dv-list", ".dv-ctl"].map((q) => old?.querySelector(q)?.scrollTop ?? 0);
    const typing = !!from && parent.document.activeElement === from;
    if (old) old.replaceWith(panel);
    else parent.document.body.append(panel);
    drawList();
    drawPanel();
    if (search.value) list.scrollTop = y[0];
    panel.querySelector(".dv-ctl")!.scrollTop = y[1];
    if (typing) search.focus();
  } else document.body.append(opener);
  // back to the tab that was open before the mouse was changed
  const tab = sessionStorage.getItem("wisp-dev-tab");
  sessionStorage.removeItem("wisp-dev-tab");
  if (tab && tab !== "mouse")
    setTimeout(() => {
      const b = document.querySelector<HTMLElement>(`button[data-tab="${tab}"]`);
      if (b?.offsetParent) b.click();
    }, 150);
}
