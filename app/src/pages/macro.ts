// "Macro" tab: edit / record the user macros. Two places: in the mouse (how many: caps.macro_slots; uploaded by Rust
// save_macros, bound to a button; the mouse can't be read back, so what was last saved lives in prefs.macros), or played
// by this PC for any mouse (prefs.pc_macros, Rust pcmacro.rs), started by a key or mouse button (pctrigger.ts).
import { $, clone, esc } from "../core/dom";
import { invokeAsking } from "../core/consent";
import type { Button, DevState, Macro, MacroEvent, PcMacro, Prefs } from "../core/types";
import { HID, KEY_NAME } from "../buttons/keys";
import { ONBOARD_SLOT, vkName } from "./autoclick";
import { PC, pickTrigger, triggerName, triggerNote } from "./pctrigger";
import { ask } from "../widgets/dialog";
import { saveUi, ui } from "../widgets/sound";
import { buttonName, remappable } from "../buttons/actions";

/** Slots and events per macro of this mouse (Spirit: 9 and 200). */
export const userSlots = (d: DevState | null) => d?.caps?.macro_slots || 9;
const maxEvents = () => (pc() ? PC.events : dev?.caps?.macro_max_events || 200);
const minEvents = () => dev?.caps?.macro_min_events || 1;
const maxDelay = () => (pc() ? PC.delay : dev?.caps?.macro_max_delay || 255);
const maxHeld = () => (pc() ? 0 : dev?.caps?.macro_max_held || 0);
/** Saving replaces every macro on the mouse; otherwise only the filled slots are written. */
const wholePool = () => dev?.caps?.macro_whole_pool ?? dev?.caps?.onboard_autoclick !== false;
const maxCount = () => (pc() ? 255 : dev?.caps?.macro_max_count || 255);
const DEFAULT_DELAY = 10;

const MOUSE_NAME: Record<number, string> = { 1: "Klik kiri", 2: "Klik kanan", 4: "Klik tengah", 8: "Back", 16: "Forward" };
// PointerEvent.button -> mouse code
const POINTER: Record<number, number> = { 0: 1, 1: 4, 2: 2, 3: 8, 4: 16 };
/** 8 and up: the G-Shift layer. */
const btn = (i: number) => (i > 7 ? `${buttonName(dev?.caps ?? null, i - 8)} (G-Shift)` : buttonName(dev?.caps ?? null, i));
/** Macros are kept in the app; "Simpan permanen" in the Mouse tab puts them in the mouse, with the buttons. */
const onSave = () => !pc() && !!dev?.caps?.buttons_on_save;
/** Saving puts them in the app, not in the mouse. */
const inApp = () => pc() || onSave();

export const eventName = (e: MacroEvent) => (e.kind === "mouse" ? MOUSE_NAME[e.code] : KEY_NAME[e.code]) ?? `#${e.code}`;

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  onPrefs: (p: Prefs) => void;
  onDev: (d: DevState) => void;
  /** caps.buttons_on_save: puts the macro on a button in the open edit (button + 8 = its G-Shift layer) */
  onBind?: (button: number, code: Button) => void;
  /** "Simpan otomatis" is on */
  auto: () => boolean;
}
let autoT = 0;

/** Macros of one place: those in the mouse, or those this PC plays itself (Rust pcmacro.rs). */
interface Place {
  /** as in prefs */
  stored: (Macro | null)[];
  saved: (Macro | null)[];
  draft: (Macro | null)[];
  sel: number;
}
const place = (): Place => ({ stored: [], saved: [], draft: [], sel: 0 });
const mouse = place();
const local = place();
/** the place on screen */
let at = mouse;
const pc = () => at === local;
let pcOn = false;
let picking = false; // waiting for the trigger
let dev: DevState | null = null;
let onboardOn = false;
let recording = false;
let lastAt = 0;
let pressed: MacroEvent[] = []; // pressed and not released yet, while recording
let pickingKey = false;

/** A slot some button can play: on a mouse where each button has its own slot, not those of the fixed buttons. */
const usable = (i: number) => pc() || !dev?.caps?.macro_slot_is_button || remappable(dev.caps, dev.limits).includes(i);
const firstSlot = () => Math.max(0, at.saved.findIndex((_, i) => usable(i)));
// a slot with only a name typed in (no events yet) still counts as empty
const dirtyAt = (i: number, p = at) => JSON.stringify(p.draft[i]?.events.length ? p.draft[i] : null) !== JSON.stringify(p.saved[i]);
const anyDirty = (p = at) => p.draft.some((_, i) => dirtyAt(i, p));
const online = () => pc() || !!dev && dev.connected && dev.responding && !dev.official_app;
const boundTo = (slot: number) => (pc() ? [] : [...(dev?.buttons ?? []), ...((dev?.buttons && dev.stored?.gshift) || [])].flatMap((b, i) => (b[0] === 0x70 && b[1] === slot ? [i] : [])));

/** The macro being edited; created on first change of an empty slot. */
function cur(): Macro {
  const name = $<HTMLInputElement>("mc-name").value.trim() || `Macro ${at.sel + 1}`;
  // the fields in the order Rust gives them: `dirtyAt` compares the JSON
  return (at.draft[at.sel] ??= pc() ? ({ name, events: [], hotkey: 0, mode: 0, count: 1 } as PcMacro) : { name, events: [] });
}

function push(...evs: MacroEvent[]) {
  const m = cur();
  const room = maxEvents() - m.events.length;
  m.events.push(...evs.slice(0, Math.max(0, room)));
  if (evs.length > room) stopRec(`Maksimal ${maxEvents()} event per macro.`);
}

/** Recorded event: the gap since the previous one becomes that one's delay (up to the mouse's limit per event). */
function record(e: MacroEvent) {
  const now = performance.now();
  const m = cur();
  const prev = m.events[m.events.length - 1];
  if (prev && lastAt) prev.delay = $<HTMLInputElement>("mc-rec-delay").checked ? Math.min(maxDelay(), Math.round(now - lastAt)) : DEFAULT_DELAY;
  lastAt = now;
  push(e);
  render();
}

/** A recorded press or release, kept within what the mouse can hold at once: the oldest key is let go first. */
function recordKey(e: MacroEvent) {
  const same = (h: MacroEvent) => h.kind === e.kind && h.code === e.code;
  if (!e.down) {
    if (!pressed.some(same)) return; // already let go below
    pressed = pressed.filter((h) => !same(h));
    return record(e);
  }
  const max = maxHeld() || 99;
  while (pressed.length >= max) record({ ...pressed.shift()!, down: false });
  pressed.push(e);
  record(e);
}
/** More keys held at once than the mouse can play (after moving events around). */
function tooManyHeld(m: Macro) {
  const max = maxHeld();
  let n = 0;
  return max > 0 && m.events.some((e) => (n += e.down ? 1 : -1) > max);
}

function stopRec(note?: string) {
  if (!recording) return;
  recording = false;
  const ev = at.draft[at.sel]?.events;
  if (ev?.length) ev[ev.length - 1].delay = DEFAULT_DELAY;
  render();
  deps.say(note ?? (inApp() ? "Rekaman selesai. Cek event-nya, lalu Simpan macro." : "Rekaman selesai. Cek event-nya, lalu Simpan semua ke mouse."), note ? "err" : "ok");
}

let deps: Deps;

/** Stop recording / key picking. Both eat every key in the window, so they must end when the Macro tab is left. */
function cancelCapture() {
  if (pickingKey) {
    pickingKey = false;
    $("mc-add-key").textContent = "+ Tombol keyboard";
  }
  stopRec();
}
const onMacroTab = () => document.body.dataset.tab === "macro";

export function initMacro(d: Deps) {
  deps = d;
  initSlots();
  initRecording();
  initEvents();
  $("mc-revert").addEventListener("click", () => {
    at.draft = clone(at.saved);
    render();
  });
  $("mc-save").addEventListener("click", () => (pc() ? savePc(false) : save(false)));
  initPc();
  $<HTMLSelectElement>("mc-mode").addEventListener("change", () => (pc() ? setPlay() : renderBind()));
  $<HTMLSelectElement>("mc-button").addEventListener("change", renderBind);
  $("mc-bind").addEventListener("click", bind);
}

/** Macros this PC plays itself: the choice between the two places, the switch and the trigger. */
function initPc() {
  const go = (where: "mouse" | "pc") => {
    if (recording || picking) return;
    // the automatic save is about the place on screen: do it now, before leaving
    if (deps.auto() && anyDirty()) {
      if (pc()) void savePc(true);
      else if (at.saved.some(Boolean) && online() && !held) void save(true);
    }
    ui.macroPc = where === "pc";
    saveUi();
    choosePlace();
    render();
  };
  $("mc-where").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("button");
    if (b) go(b.dataset.v as "mouse" | "pc");
  });
  $("mc-to-pc").addEventListener("click", () => go("pc"));
  $("mc-pc-on").addEventListener("change", switchPc);
  $<HTMLInputElement>("mc-times").addEventListener("change", () => pc() && setPlay());
  $("mc-key").addEventListener("click", () => {
    if (picking || recording) return;
    picking = true;
    $("mc-key").textContent = "Tekan tombolnya…";
    $("mc-key").classList.add("capturing");
    pickTrigger((vk) => {
      picking = false;
      $("mc-key").classList.remove("capturing");
      if (vk != null) (cur() as PcMacro).hotkey = vk;
      render();
    });
  });
}

/** The place the user chose; only the PC where the mouse has no macros of its own. */
function choosePlace() {
  const only = !!dev && !dev.caps?.macros;
  at = only || ui.macroPc ? local : mouse;
  $("mc-where").hidden = only;
  document.querySelector('.page[data-page="macro"]')!.classList.toggle("pc", pc());
  $("mc-where").querySelectorAll<HTMLElement>("button").forEach((b) => b.classList.toggle("on", (b.dataset.v === "pc") === pc()));
  $("mc-kept").textContent = pc() ? "disimpan di aplikasi" : "disimpan di mouse";
  $("mc-bind-lbl").textContent = pc() ? "Dimulai dengan" : "Pasang ke tombol";
}

/** How the macro plays, from the choices under it. */
function setPlay() {
  const m = cur() as PcMacro;
  const v = $<HTMLSelectElement>("mc-mode").value;
  m.mode = v.startsWith("c") ? 0 : Number(v);
  m.count = v === "cn" ? Math.max(2, Math.min(255, Math.round(Number($<HTMLInputElement>("mc-times").value) || 2))) : 1;
  render();
}

async function switchPc() {
  const on = $<HTMLInputElement>("mc-pc-on").checked;
  const yes = !on || (await ask(
    "Wispmouse menekan tombolnya lewat Windows, bukan mouse kamu. Sebagian game dengan anti-cheat mengabaikannya atau menganggapnya curang, dan akun bisa kena sanksi. Jangan dipakai di game online yang melarang macro.",
    { title: "Nyalakan macro lewat PC?", ok: "Nyalakan" },
  ));
  if (!yes) return void ($<HTMLInputElement>("mc-pc-on").checked = false);
  if (await sendPc(on, local.saved)) {
    const ready = local.saved.some((m) => m && (m as PcMacro).hotkey);
    deps.say(!on ? "Macro lewat PC mati." : ready ? "Macro lewat PC menyala. Buka aplikasi lain, lalu tekan pemicunya." : "Macro lewat PC menyala. Buat macro dan pilih pemicunya.", "ok");
  }
}

/** False = refused; the reason was shown. */
async function sendPc(enabled: boolean, list: (Macro | null)[]) {
  try {
    const p = await deps.invoke<Prefs>("set_pc_macros", { cfg: { enabled, list } });
    const newer = clone(local.draft);
    const edited = JSON.stringify(tidy(newer)) !== JSON.stringify(tidy(list));
    deps.onPrefs(p);
    if (edited) (local.draft = newer), render(); // changed while this was on its way, or not saved yet
    return true;
  } catch (e) {
    deps.say(String(e), "err");
    renderPc();
    return false;
  }
}

/** Macros as they are saved: empty ones are none, every one has a name. */
const tidy = (list: (Macro | null)[]) => list.map((m, i) => (m && m.events.length ? { ...m, name: m.name.trim() || `Macro ${i + 1}` } : null));

async function savePc(auto: boolean) {
  clearTimeout(autoT);
  stopRec();
  const list = tidy(local.draft);
  if (!(await sendPc(pcOn, list))) return;
  const m = list[local.sel] as PcMacro | null;
  const next = !m ? "" : !m.hotkey ? " Pilih pemicunya supaya bisa dipakai." : !pcOn ? " Nyalakan macro lewat PC supaya bisa dipakai." : ` Tekan ${vkName(m.hotkey)} di aplikasi lain untuk memutarnya.`;
  deps.say(`${auto ? "Tersimpan otomatis." : "Macro tersimpan."}${next}`, "ok");
}

function initSlots() {
  $("mc-list").addEventListener("click", (e) => {
    const li = (e.target as HTMLElement).closest<HTMLElement>("li[data-slot]");
    if (!li || recording) return;
    at.sel = Number(li.dataset.slot);
    render();
  });
  $<HTMLInputElement>("mc-name").addEventListener("input", (e) => {
    cur().name = (e.target as HTMLInputElement).value;
    renderList();
    renderDirty();
  });
}

/** Recording from the keyboard and from the pad for the mouse buttons. */
function initRecording() {
  $("mc-rec").addEventListener("click", () => {
    if (recording) return stopRec();
    recording = true;
    pressed = [];
    lastAt = 0;
    render();
  });
  // leaving the tab (tab buttons, or any other way the app switches) or the window ends the capture
  document.addEventListener("click", (e) => {
    const t = (e.target as HTMLElement).closest<HTMLElement>(".nav button, [data-go]");
    if (t && t.dataset.tab !== "macro") cancelCapture();
  }, true);
  window.addEventListener("blur", cancelCapture);
  window.addEventListener("keydown", (e) => {
    if (!recording && !pickingKey) return;
    if (!onMacroTab()) return cancelCapture();
    const usage = HID[e.code];
    e.preventDefault();
    e.stopPropagation();
    if (pickingKey) {
      pickingKey = false;
      $("mc-add-key").textContent = "+ Tombol keyboard";
      if (e.code !== "Escape" && usage) push({ kind: "key", code: usage, down: true, delay: DEFAULT_DELAY }, { kind: "key", code: usage, down: false, delay: DEFAULT_DELAY });
      render();
      return;
    }
    if (!e.repeat && usage) recordKey({ kind: "key", code: usage, down: true, delay: DEFAULT_DELAY });
  }, true);
  window.addEventListener("keyup", (e) => {
    if (!recording) return;
    if (!onMacroTab()) return cancelCapture();
    e.preventDefault();
    const usage = HID[e.code];
    if (usage) recordKey({ kind: "key", code: usage, down: false, delay: DEFAULT_DELAY });
  }, true);
  const pad = $("mc-pad");
  pad.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    const c = POINTER[e.button];
    if (c) recordKey({ kind: "mouse", code: c, down: true, delay: DEFAULT_DELAY });
  });
  pad.addEventListener("pointerup", (e) => {
    const c = POINTER[e.button];
    if (c) recordKey({ kind: "mouse", code: c, down: false, delay: DEFAULT_DELAY });
  });
  pad.addEventListener("contextmenu", (e) => e.preventDefault());
}

/** Adding, changing and removing the events of a macro. */
function initEvents() {
  $("mc-add-key").addEventListener("click", () => {
    pickingKey = true;
    $("mc-add-key").textContent = "Tekan tombolnya…";
  });
  $<HTMLSelectElement>("mc-add-mouse").addEventListener("change", (e) => {
    const s = e.target as HTMLSelectElement;
    const code = Number(s.value);
    s.value = "";
    if (!code) return;
    push({ kind: "mouse", code, down: true, delay: DEFAULT_DELAY }, { kind: "mouse", code, down: false, delay: DEFAULT_DELAY });
    render();
  });
  $("mc-clear").addEventListener("click", () => removeSlot(at.sel));
  // trash icon on a slot row (shows on hover)
  $("mc-list").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-del-slot]");
    if (!b) return;
    e.stopPropagation();
    removeSlot(Number(b.dataset.delSlot));
  }, true);

  // event list: delay edits, move up, delete
  $("mc-events").addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    const ev = at.draft[at.sel]?.events[Number(t.dataset.delay)];
    if (ev) ev.delay = Math.max(0, Math.min(maxDelay(), Math.round(Number(t.value) || 0)));
    renderCount();
    renderList();
    renderDirty();
  });
  $("mc-events").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
    const ev = at.draft[at.sel]?.events;
    if (!b || !ev) return;
    const i = Number(b.dataset.i);
    if (b.dataset.act === "del") ev.splice(i, 1);
    if (b.dataset.act === "up" && i > 0) [ev[i - 1], ev[i]] = [ev[i], ev[i - 1]];
    if (!ev.length) at.draft[at.sel] = null;
    render();
  });
}

/** Empty a slot (asks first). It's gone from the mouse on the next save; buttons using it get their normal action back. */
async function removeSlot(i: number) {
  const m = at.draft[i];
  if (!m || recording) return;
  const used = onSave() ? (boundTo(i).length ? "\n\nIsinya tetap ada di mouse sampai tombolnya diganti di Fungsi tombol." : "") : boundTo(i).length ? "\n\nTombol yang memakai macro ini kembali ke fungsi aslinya." : "";
  if (!(await ask(`Hapus macro "${m.name || `Macro ${i + 1}`}"?${used}`, { title: "Hapus macro", ok: "Hapus", danger: true }))) return;
  at.draft[i] = null;
  at.sel = i;
  render();
  if (!deps.auto() || !(pc() || at.saved.some(Boolean))) deps.say(inApp() ? "Macro dihapus. Tekan Simpan macro." : wholePool() ? "Macro dihapus. Tekan Simpan semua ke mouse supaya hilang juga dari mouse." : "Macro dihapus. Tekan Simpan semua ke mouse supaya tombolnya dilepas.", "info");
}

async function save(auto: boolean) {
  clearTimeout(autoT);
  stopRec();
  const macros = tidy(mouse.draft);
  const n = macros.filter(Boolean).length;
  const long = macros.find((m) => m && m.events.length > maxEvents());
  if (long) return deps.say(`Macro "${long.name}" terlalu panjang: maksimal ${maxEvents()} event.`, "err");
  const short = macros.find((m) => m && m.events.length < minEvents());
  if (short) return deps.say(`Macro "${short.name}" terlalu pendek: minimal ${minEvents()} event.`, "err");
  const stuck = macros.find((m) => m && tooManyHeld(m));
  if (stuck) return deps.say(`Macro "${stuck.name}": mouse ini menekan maksimal ${dev?.caps?.macro_max_held} tombol sekaligus. Lepas tombol sebelumnya dulu.`, "err");
  const lost = at.saved.flatMap((m, i) => (m && !macros[i] && boundTo(i).length ? [i] : []));
  const msg = (dev?.caps?.macro_readable
    ? `Simpan ${n} macro ke mouse? Macro lama di slot yang sama akan diganti.`
    : !wholePool()
    ? `Simpan ${n} macro ke mouse? Macro lama di slot yang sama akan tertimpa. Slot kosong tidak diubah.`
    : `Simpan ${n} macro ke mouse? Macro dari app resmi akan tertimpa (mouse tidak bisa dibaca, jadi tidak bisa di-backup).`) +
    (lost.length ? `\n\nTombol yang memakai slot yang dikosongkan kembali ke fungsi aslinya.` : "");
  // writing macros overwrites the official app's ones: always ask first, auto save included
  if (!onSave() && !(await ask(msg, { title: "Simpan ke mouse", ok: "Simpan" }))) {
    if (auto) $("mc-dirty").textContent = "Belum disimpan. Tekan Simpan semua ke mouse kalau sudah siap.";
    return;
  }
  const sent = JSON.stringify(mouse.draft);
  const st = await deps.run(onSave() ? "Menyimpan macro…" : "Menyimpan macro ke mouse…", () => deps.invoke<DevState>("save_macros", { macros, confirmed: true }));
  if (st) {
    const editedMeanwhile = JSON.stringify(mouse.draft) !== sent;
    const keep = clone(mouse.draft);
    deps.onDev(st);
    deps.onPrefs(await deps.invoke<Prefs>("get_prefs"));
    if (editedMeanwhile) (mouse.draft = keep), render(); // auto save picks those up next
    if (onSave()) {
      const on = mouse.saved[mouse.sel] && boundTo(mouse.sel).length;
      return deps.say(on ? "Macro tersimpan di aplikasi. Tekan Simpan permanen di Fungsi tombol supaya isinya masuk ke mouse." : "Macro tersimpan di aplikasi. Pasang ke tombol, lalu Simpan permanen di Fungsi tombol.", "ok");
    }
    deps.say(auto ? "Macro tersimpan otomatis ke mouse." : `${n} macro tersimpan di mouse.${at.saved[at.sel] && !boundTo(at.sel).length ? " Pasang ke tombol supaya bisa dipakai." : ""}`, "ok");
  }
}

async function bind() {
  if (!at.saved[at.sel] || dirtyAt(at.sel)) return deps.say(onSave() ? "Simpan macro dulu, baru pasang ke tombol." : "Simpan macro ke mouse dulu, baru pasang ke tombol.", "err");
  const button = Number($<HTMLSelectElement>("mc-button").value);
  const v = $<HTMLSelectElement>("mc-mode").value;
  const mode = v.startsWith("c") ? 0 : Number(v);
  const count = v === "cn" ? Math.max(2, Math.min(maxCount(), Math.round(Number($<HTMLInputElement>("mc-times").value) || 2))) : 1;
  if (onSave()) {
    deps.onBind?.(button, [0x70, at.sel, count, mode]);
    return deps.say(`"${at.saved[at.sel]!.name}" dipasang di tombol ${btn(button)}. Tekan Simpan permanen di Fungsi tombol supaya masuk ke mouse.`, "ok");
  }
  const st = await deps.run("Memasang macro…", () => invokeAsking<DevState>("bind_macro", { button, slot: at.sel, mode, count }));
  if (st) {
    deps.onDev(st);
    const mute = dev?.keys_blocked && at.saved[at.sel]!.events.some((e) => e.kind === "key");
    if (mute) return deps.say(`"${at.saved[at.sel]!.name}" terpasang, tapi tidak bisa mengetik di PC ini.`, "err");
    deps.say(`"${at.saved[at.sel]!.name}" terpasang di tombol ${btn(button)}. Kembalikan lewat Fungsi tombol atau Urungkan.`, "ok");
  }
}

/** New prefs / device state from outside (keeps unsaved edits unless the saved copy changed). */
export function renderMacro(p: Prefs, d: DevState | null) {
  dev = d;
  onboardOn = !!p.onboard;
  mouse.stored = p.macros ?? [];
  local.stored = p.pc_macros?.list ?? [];
  pcOn = !!p.pc_macros?.enabled;
  choosePlace();
  load();
  render();
}
/** Take over the stored macros, fitted to the slots there are (unsaved edits stay unless the saved copy changed). */
function load() {
  for (const p of [mouse, local]) {
    const next = Array.from({ length: p === local ? PC.slots : userSlots(dev) }, (_, i) => p.stored[i] ?? null);
    if (JSON.stringify(next) === JSON.stringify(p.saved)) continue;
    p.saved = next;
    p.draft = clone(next);
    if (p.sel >= next.length) p.sel = p === at ? firstSlot() : 0;
  }
}

/** Open a slot in the editor (from the button menu). */
export function selectMacroSlot(i: number) {
  if (recording) return;
  ui.macroPc = false;
  choosePlace();
  at.sel = i;
  render();
  $<HTMLInputElement>("mc-name").focus();
}

/** Macro edits not saved to the mouse yet (asked about before a profile switch). */
export const macroDirty = () => anyDirty(mouse);
let held = false;
/** A profile switch is being confirmed: no auto save meanwhile. `drop` = it went through, forget the unsaved edits. */
export function holdMacro(on: boolean, drop = false) {
  if (on) cancelCapture();
  held = on;
  if (drop) mouse.draft = clone(mouse.saved);
  render();
}

/** The auto-save switch changed. */
export const refreshMacroAuto = () => deps && renderDirty();

export function setMacroDev(d: DevState | null) {
  const was = online();
  const before = at;
  dev = d;
  if (!recording) choosePlace();
  if (at !== before || mouse.saved.length !== userSlots(dev) || (!usable(at.sel) && !at.draft[at.sel])) {
    load();
    if (!usable(at.sel) && !at.draft[at.sel]) at.sel = firstSlot();
    render();
  }
  renderList();
  if (deps) renderBind(), renderNote();
  if (deps && was !== online()) {
    renderDirty();
    renderBind();
  }
}

function render() {
  renderList();
  renderEditor();
  renderDirty();
  renderBind();
  renderNote();
}

function renderList() {
  $("mc-list").innerHTML = at.draft
    .map((m, i) => {
      if (!m && !usable(i)) return "";
      const on = pc() ? (m ? ((m as PcMacro).hotkey ? vkName((m as PcMacro).hotkey) : "belum ada pemicu") : "") : boundTo(i).map(btn).join(", ");
      const sub = m ? `${m.events.length} event${on ? ` · <b>${on}</b>` : ""}` : !pc() && dev?.caps?.macro_slot_is_button ? `<span>kosong</span> · <span>${esc(btn(i))}</span>` : "kosong";
      return `<li data-slot="${i}" class="${i === at.sel ? "on" : ""} ${m ? "" : "empty"}">
        <i class="tag">${i + 1}</i><span class="mc-li"><span><span data-no-tr>${esc(m?.name || `Slot ${i + 1}`)}</span>${dirtyAt(i) ? ' <em title="belum disimpan">•</em>' : ""}</span><small>${sub}</small></span>
        ${m ? `<button class="mc-del" data-del-slot="${i}" title="Hapus macro"><svg class="ico" viewBox="0 0 16 16"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4" /></svg></button>` : ""}</li>`;
    })
    .join("");
  $("mc-ac-slot").hidden = pc() || (!!dev?.caps && !dev.caps.onboard_autoclick);
  const ac = $("mc-ac-slot").hidden ? [] : boundTo(ONBOARD_SLOT);
  $("mc-ac-slot").textContent = `Slot 10 dipakai autoclicker onboard${onboardOn ? (ac.length ? ` (tombol ${btn(ac[0])})` : "") : " (sedang kosong)"}.`;
}

/** Macros that go into the mouse only once they are on a button, and share a small memory there. */
function renderNote() {
  $("mc-blocked").hidden = pc() || !dev?.keys_blocked;
  if (pc()) return void ($("mc-note").hidden = true);
  const b = dev?.caps?.macro_budget;
  const own = !!dev?.caps?.macro_slot_is_button;
  if (onSave()) {
    $("mc-note").hidden = false;
    $("mc-note").textContent = "Macro disimpan di aplikasi. Macro masuk ke mouse lewat Simpan permanen di Fungsi tombol, bersama tombolnya.";
    return;
  }
  $("mc-note").hidden = !b && !own && !dev?.caps?.macro_needs_button;
  if (!b) {
    $("mc-note").textContent = own ? "Di mouse ini tiap tombol punya slot macro sendiri." : "Di mouse ini macro baru masuk ke mouse setelah dipasang ke tombol.";
    return;
  }
  const on = at.saved.flatMap((m, i) => boundTo(i).map(() => b[1] + (m?.events.length ?? 0) * b[2]));
  $("mc-note").innerHTML = `<span>Di mouse ini macro baru masuk ke mouse setelah dipasang ke tombol. Semua macro di tombol berbagi memori kecil.</span> <b>${Math.min(100, Math.round((on.reduce((a, c) => a + c, 0) / b[0]) * 100))}% terpakai</b>`;
}

function renderCount() {
  const ev = at.draft[at.sel]?.events ?? [];
  $("mc-count").textContent = `${ev.length}/${maxEvents()} event · ${totalMs(ev)} ms`;
}

function renderEditor() {
  const m = at.draft[at.sel];
  const name = $<HTMLInputElement>("mc-name");
  if (document.activeElement !== name) name.value = m?.name ?? "";
  name.placeholder = `Macro ${at.sel + 1}`;
  const ev = m?.events ?? [];
  $<HTMLButtonElement>("mc-clear").disabled = !m || recording;
  renderCount();
  const rec = $("mc-rec");
  rec.classList.toggle("on", recording);
  rec.lastChild!.textContent = recording ? "Berhenti" : "Rekam";
  const keysOnly = !pc() && !!dev?.caps?.macro_keys_only;
  $("mc-pad").hidden = !recording || keysOnly;
  $("mc-add-mouse").parentElement!.classList.toggle("keys-only", keysOnly);
  $("mc-events").innerHTML = ev.length
    ? ev
        .map(
          (e, i) => `<li><span class="ev-kind ${e.kind}">${e.kind === "key" ? "Key" : "Mouse"}</span>
            <span class="ev-name">${esc(eventName(e))}</span><span class="ev-dir ${e.down ? "down" : "up"}">${e.down ? "↓ tekan" : "↑ lepas"}</span>
            <span class="ev-delay">jeda <input type="number" min="0" max="${maxDelay()}" value="${e.delay}" data-delay="${i}" class="num-in" /> ms</span>
            <button class="ghost" data-act="up" data-i="${i}" title="Naikkan" ${i ? "" : "disabled"}>↑</button>
            <button class="ghost" data-act="del" data-i="${i}" title="Hapus">✕</button></li>`,
        )
        .join("")
    : `<li class="empty">Belum ada event. Tekan <b>Rekam</b>, atau tambah tombol keyboard / klik mouse satu per satu.</li>`;
  if (recording) $("mc-events").scrollTop = $("mc-events").scrollHeight;
}

function renderDirty() {
  const d = anyDirty();
  $("mc-dirty").textContent = d ? (inApp() ? "Ada perubahan yang belum disimpan." : "Ada perubahan yang belum disimpan ke mouse.") : !at.saved.some(Boolean) ? "" : inApp() ? "Semua macro sudah tersimpan di aplikasi." : "Semua macro sudah tersimpan di mouse.";
  $("mc-save").textContent = inApp() ? "Simpan macro" : "Simpan semua ke mouse";
  $<HTMLButtonElement>("mc-save").disabled = !d || recording || !online();
  $("mc-save").title = online() ? "" : "Mouse tidak terhubung";
  $<HTMLButtonElement>("mc-revert").disabled = !d || recording;
  // auto save once the first manual save (with its warning) is done; uploading takes a moment, so wait a bit longer
  const first = !pc() && !at.saved.some(Boolean);
  const autoOn = deps.auto() && !first;
  document.querySelector(".page[data-page=macro]")!.classList.toggle("autosaving", autoOn);
  clearTimeout(autoT);
  if (d && !online()) {
    $("mc-dirty").textContent = "Mouse tidak terhubung. Perubahan disimpan ke mouse setelah tersambung lagi.";
  } else if (autoOn && d && !recording && (pc() || !held)) {
    $("mc-dirty").textContent = "Menyimpan otomatis sebentar lagi…";
    autoT = window.setTimeout(() => (pc() ? savePc(true) : save(true)), 1200);
  } else if (deps.auto() && first && d) {
    $("mc-dirty").textContent = "Simpan pertama kali manual dulu, setelah itu otomatis.";
  }
}

/** The switch, the trigger and how it plays, for the macros of this PC. */
function renderPc() {
  $<HTMLInputElement>("mc-pc-on").checked = pcOn;
  const m = at.draft[at.sel] as PcMacro | null;
  const vk = m?.hotkey ?? 0;
  if (!picking) $("mc-key").textContent = triggerName(vk);
  const note = triggerNote(vk, dev);
  $("mc-key-note").textContent = note.text;
  $("mc-key-note").classList.toggle("warn", note.warn);
  const mode = $<HTMLSelectElement>("mc-mode");
  mode.title = "";
  for (const o of mode.options) o.hidden = o.disabled = o.value === "4";
  mode.value = !m?.mode ? ((m?.count ?? 1) > 1 ? "cn" : "c1") : String(m.mode);
  const times = $<HTMLInputElement>("mc-times");
  times.hidden = mode.value !== "cn";
  times.max = "255";
  if (document.activeElement !== times && !times.hidden) times.value = String(m!.count);
}

function renderBind() {
  if (pc()) return renderPc();
  // the buttons this mouse lets us change; rebuilt only when they differ, so a choice stays
  const pick = $<HTMLSelectElement>("mc-button");
  const main = remappable(dev?.caps ?? null, dev?.limits);
  const all = onSave() ? [...main, ...main.map((i) => i + 8)] : main;
  const slots = dev?.caps?.macro_slot_is_button && all.includes(at.sel) ? [at.sel] : all;
  const html = slots.map((i) => `<option value="${i}">${esc(btn(i))}</option>`).join("");
  if (pick.dataset.for !== html) {
    const v = pick.dataset.for ? Number(pick.value) : 4;
    pick.innerHTML = html;
    pick.dataset.for = html;
    pick.value = String(slots.includes(v) ? v : slots[0]);
  }
  const mode = $<HTMLSelectElement>("mc-mode");
  const modes = dev?.caps?.macro_modes?.length ? dev.caps.macro_modes : [0, 2, 3];
  // the play mode belongs to the macro here: another button on it has chosen already
  const twin = dev?.caps?.macro_one_mode ? dev.buttons?.find((b, i) => b[0] === 0x70 && b[1] === at.sel && i !== Number(pick.value)) : undefined;
  mode.title = twin ? "Cara main ikut tombol lain yang memakai macro ini" : "";
  for (const o of mode.options) o.hidden = o.disabled = !modes.includes(o.value.startsWith("c") ? 0 : Number(o.value)) || (o.value === "cn" && maxCount() < 2) || (o.value === "2" && !!dev?.caps?.wheel_no_hold && Number(pick.value) >= 6) || (!!twin && (o.value.startsWith("c") ? 0 : Number(o.value)) !== twin[3]);
  if (mode.selectedOptions[0]?.disabled) mode.value = [...mode.options].find((o) => !o.disabled)?.value ?? "c1";
  $<HTMLInputElement>("mc-times").max = String(maxCount());
  $<HTMLInputElement>("mc-times").hidden = $<HTMLSelectElement>("mc-mode").value !== "cn";
  const ok = !!at.saved[at.sel] && !dirtyAt(at.sel) && !recording && online();
  // a mouse that keeps only a few macros on buttons: another one needs a free place
  const max = dev?.caps?.macro_max_buttons || 0;
  const taken = (dev?.buttons ?? []).filter((b, i) => b[0] === 0x70 && i !== Number(pick.value)).length;
  const full = max > 0 && taken >= max;
  $<HTMLButtonElement>("mc-bind").disabled = !ok || full || !usable(at.sel);
  $("mc-bind").title = !usable(at.sel) ? "Tidak ada tombol untuk slot ini. Pakai slot lain." : full ? `Maksimal ${max} tombol macro di mouse ini. Lepas satu dulu di Fungsi tombol.` : ok ? "" : online() ? (onSave() ? "Simpan macro ini dulu" : "Simpan macro ini ke mouse dulu") : "Mouse tidak terhubung";
}

const totalMs = (ev: MacroEvent[]) => ev.reduce((s, e) => s + e.delay, 0);
