// "Macro" tab: edit / record the user macros (how many: caps.macro_slots), upload them to the mouse (Rust save_macros) and bind one to a button.
// The mouse can't be read back, so what was last saved lives in prefs.macros.
import { $, clone, esc } from "../core/dom";
import { invokeAsking } from "../core/consent";
import type { Button, DevState, Macro, MacroEvent, Prefs } from "../core/types";
import { HID, KEY_NAME } from "../buttons/keys";
import { ONBOARD_SLOT } from "./autoclick";
import { ask } from "../widgets/dialog";
import { buttonName, remappable } from "../buttons/actions";

/** Slots and events per macro of this mouse (Spirit: 9 and 200). */
export const userSlots = (d: DevState | null) => d?.caps?.macro_slots || 9;
const maxEvents = () => dev?.caps?.macro_max_events || 200;
const minEvents = () => dev?.caps?.macro_min_events || 1;
const maxDelay = () => dev?.caps?.macro_max_delay || 255;
/** Saving replaces every macro on the mouse; otherwise only the filled slots are written. */
const wholePool = () => dev?.caps?.macro_whole_pool ?? dev?.caps?.onboard_autoclick !== false;
const maxCount = () => dev?.caps?.macro_max_count || 255;
const DEFAULT_DELAY = 10;

const MOUSE_NAME: Record<number, string> = { 1: "Klik kiri", 2: "Klik kanan", 4: "Klik tengah", 8: "Back", 16: "Forward" };
// PointerEvent.button -> mouse code
const POINTER: Record<number, number> = { 0: 1, 1: 4, 2: 2, 3: 8, 4: 16 };
/** 8 and up: the G-Shift layer. */
const btn = (i: number) => (i > 7 ? `${buttonName(dev?.caps ?? null, i - 8)} (G-Shift)` : buttonName(dev?.caps ?? null, i));
/** Macros are kept in the app; "Simpan permanen" in the Mouse tab puts them in the mouse, with the buttons. */
const onSave = () => !!dev?.caps?.buttons_on_save;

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

let stored: (Macro | null)[] = []; // as in prefs
let saved: (Macro | null)[] = [];
let draft: (Macro | null)[] = [];
let sel = 0;
let dev: DevState | null = null;
let onboardOn = false;
let recording = false;
let lastAt = 0;
let pressed: MacroEvent[] = []; // pressed and not released yet, while recording
let pickingKey = false;

/** A slot some button can play: on a mouse where each button has its own slot, not those of the fixed buttons. */
const usable = (i: number) => !dev?.caps?.macro_slot_is_button || remappable(dev.caps, dev.limits).includes(i);
const firstSlot = () => Math.max(0, saved.findIndex((_, i) => usable(i)));
const norm = (list: (Macro | null)[]) => Array.from({ length: userSlots(dev) }, (_, i) => list[i] ?? null);
// a slot with only a name typed in (no events yet) still counts as empty
const dirtyAt = (i: number) => JSON.stringify(draft[i]?.events.length ? draft[i] : null) !== JSON.stringify(saved[i]);
const anyDirty = () => draft.some((_, i) => dirtyAt(i));
const online = () => !!dev && dev.connected && dev.responding && !dev.official_app;
const boundTo = (slot: number) => [...(dev?.buttons ?? []), ...((dev?.buttons && dev.stored?.gshift) || [])].flatMap((b, i) => (b[0] === 0x70 && b[1] === slot ? [i] : []));

/** The macro being edited; created on first change of an empty slot. */
function cur(): Macro {
  return (draft[sel] ??= { name: $<HTMLInputElement>("mc-name").value.trim() || `Macro ${sel + 1}`, events: [] });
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
  const max = dev?.caps?.macro_max_held || 99;
  while (pressed.length >= max) record({ ...pressed.shift()!, down: false });
  pressed.push(e);
  record(e);
}
/** More keys held at once than the mouse can play (after moving events around). */
function tooManyHeld(m: Macro) {
  const max = dev?.caps?.macro_max_held || 0;
  let n = 0;
  return max > 0 && m.events.some((e) => (n += e.down ? 1 : -1) > max);
}

function stopRec(note?: string) {
  if (!recording) return;
  recording = false;
  const ev = draft[sel]?.events;
  if (ev?.length) ev[ev.length - 1].delay = DEFAULT_DELAY;
  render();
  deps.say(note ?? (onSave() ? "Rekaman selesai. Cek event-nya, lalu Simpan macro." : "Rekaman selesai. Cek event-nya, lalu Simpan semua ke mouse."), note ? "err" : "ok");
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
    draft = clone(saved);
    render();
  });
  $("mc-save").addEventListener("click", () => save(false));
  $<HTMLSelectElement>("mc-mode").addEventListener("change", renderBind);
  $<HTMLSelectElement>("mc-button").addEventListener("change", renderBind);
  $("mc-bind").addEventListener("click", bind);
}

function initSlots() {
  $("mc-list").addEventListener("click", (e) => {
    const li = (e.target as HTMLElement).closest<HTMLElement>("li[data-slot]");
    if (!li || recording) return;
    sel = Number(li.dataset.slot);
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
  $("mc-clear").addEventListener("click", () => removeSlot(sel));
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
    const ev = draft[sel]?.events[Number(t.dataset.delay)];
    if (ev) ev.delay = Math.max(0, Math.min(maxDelay(), Math.round(Number(t.value) || 0)));
    renderList();
    renderDirty();
  });
  $("mc-events").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
    const ev = draft[sel]?.events;
    if (!b || !ev) return;
    const i = Number(b.dataset.i);
    if (b.dataset.act === "del") ev.splice(i, 1);
    if (b.dataset.act === "up" && i > 0) [ev[i - 1], ev[i]] = [ev[i], ev[i - 1]];
    if (!ev.length) draft[sel] = null;
    render();
  });
}

/** Empty a slot (asks first). It's gone from the mouse on the next save; buttons using it get their normal action back. */
async function removeSlot(i: number) {
  const m = draft[i];
  if (!m || recording) return;
  const used = onSave() ? (boundTo(i).length ? "\n\nIsinya tetap ada di mouse sampai tombolnya diganti di Fungsi tombol." : "") : boundTo(i).length ? "\n\nTombol yang memakai macro ini kembali ke fungsi aslinya." : "";
  if (!(await ask(`Hapus macro "${m.name || `Macro ${i + 1}`}"?${used}`, { title: "Hapus macro", ok: "Hapus", danger: true }))) return;
  draft[i] = null;
  sel = i;
  render();
  if (!deps.auto() || !saved.some(Boolean)) deps.say(onSave() ? "Macro dihapus. Tekan Simpan macro." : wholePool() ? "Macro dihapus. Tekan Simpan semua ke mouse supaya hilang juga dari mouse." : "Macro dihapus. Tekan Simpan semua ke mouse supaya tombolnya dilepas.", "info");
}

async function save(auto: boolean) {
  clearTimeout(autoT);
  stopRec();
  const macros = draft.map((m, i) => (m && m.events.length ? { ...m, name: m.name.trim() || `Macro ${i + 1}` } : null));
  const n = macros.filter(Boolean).length;
  const long = macros.find((m) => m && m.events.length > maxEvents());
  if (long) return deps.say(`Macro "${long.name}" terlalu panjang: maksimal ${maxEvents()} event.`, "err");
  const short = macros.find((m) => m && m.events.length < minEvents());
  if (short) return deps.say(`Macro "${short.name}" terlalu pendek: minimal ${minEvents()} event.`, "err");
  const stuck = macros.find((m) => m && tooManyHeld(m));
  if (stuck) return deps.say(`Macro "${stuck.name}": mouse ini menekan maksimal ${dev?.caps?.macro_max_held} tombol sekaligus. Lepas tombol sebelumnya dulu.`, "err");
  const lost = saved.flatMap((m, i) => (m && !macros[i] && boundTo(i).length ? [i] : []));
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
  const sent = JSON.stringify(draft);
  const st = await deps.run(onSave() ? "Menyimpan macro…" : "Menyimpan macro ke mouse…", () => deps.invoke<DevState>("save_macros", { macros, confirmed: true }));
  if (st) {
    const editedMeanwhile = JSON.stringify(draft) !== sent;
    const keep = clone(draft);
    deps.onDev(st);
    deps.onPrefs(await deps.invoke<Prefs>("get_prefs"));
    if (editedMeanwhile) (draft = keep), render(); // auto save picks those up next
    if (onSave()) {
      const on = saved[sel] && boundTo(sel).length;
      return deps.say(on ? "Macro tersimpan di aplikasi. Tekan Simpan permanen di Fungsi tombol supaya isinya masuk ke mouse." : "Macro tersimpan di aplikasi. Pasang ke tombol, lalu Simpan permanen di Fungsi tombol.", "ok");
    }
    deps.say(auto ? "Macro tersimpan otomatis ke mouse." : `${n} macro tersimpan di mouse.${saved[sel] && !boundTo(sel).length ? " Pasang ke tombol supaya bisa dipakai." : ""}`, "ok");
  }
}

async function bind() {
  if (!saved[sel] || dirtyAt(sel)) return deps.say(onSave() ? "Simpan macro dulu, baru pasang ke tombol." : "Simpan macro ke mouse dulu, baru pasang ke tombol.", "err");
  const button = Number($<HTMLSelectElement>("mc-button").value);
  const v = $<HTMLSelectElement>("mc-mode").value;
  const mode = v.startsWith("c") ? 0 : Number(v);
  const count = v === "cn" ? Math.max(2, Math.min(maxCount(), Math.round(Number($<HTMLInputElement>("mc-times").value) || 2))) : 1;
  if (onSave()) {
    deps.onBind?.(button, [0x70, sel, count, mode]);
    return deps.say(`"${saved[sel]!.name}" dipasang di tombol ${btn(button)}. Tekan Simpan permanen di Fungsi tombol supaya masuk ke mouse.`, "ok");
  }
  const st = await deps.run("Memasang macro…", () => invokeAsking<DevState>("bind_macro", { button, slot: sel, mode, count }));
  if (st) {
    deps.onDev(st);
    deps.say(`"${saved[sel]!.name}" terpasang di tombol ${btn(button)}. Kembalikan lewat Fungsi tombol atau Urungkan.`, "ok");
  }
}

/** New prefs / device state from outside (keeps unsaved edits unless the saved copy changed). */
export function renderMacro(p: Prefs, d: DevState | null) {
  dev = d;
  onboardOn = !!p.onboard;
  stored = p.macros ?? [];
  load();
  render();
}
/** Take over the stored macros, fitted to this mouse's slots (unsaved edits stay unless the saved copy changed). */
function load() {
  const next = norm(stored);
  if (JSON.stringify(next) === JSON.stringify(saved)) return;
  saved = next;
  draft = clone(saved);
  if (sel >= saved.length) sel = firstSlot();
}

/** Open a slot in the editor (from the button menu). */
export function selectMacroSlot(i: number) {
  if (recording) return;
  sel = i;
  render();
  $<HTMLInputElement>("mc-name").focus();
}

/** Macro edits not saved to the mouse yet (asked about before a profile switch). */
export const macroDirty = () => anyDirty();
let held = false;
/** A profile switch is being confirmed: no auto save meanwhile. `drop` = it went through, forget the unsaved edits. */
export function holdMacro(on: boolean, drop = false) {
  if (on) cancelCapture();
  held = on;
  if (drop) draft = clone(saved);
  render();
}

/** The auto-save switch changed. */
export const refreshMacroAuto = () => deps && renderDirty();

export function setMacroDev(d: DevState | null) {
  const was = online();
  dev = d;
  if (saved.length !== userSlots(dev) || (!usable(sel) && !draft[sel])) {
    load();
    if (!usable(sel) && !draft[sel]) sel = firstSlot();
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
  $("mc-list").innerHTML = draft
    .map((m, i) => {
      if (!m && !usable(i)) return "";
      const on = boundTo(i).map(btn).join(", ");
      const sub = m ? `${m.events.length} event${on ? ` · <b>${on}</b>` : ""}` : dev?.caps?.macro_slot_is_button ? `<span>kosong</span> · <span>${esc(btn(i))}</span>` : "kosong";
      return `<li data-slot="${i}" class="${i === sel ? "on" : ""} ${m ? "" : "empty"}">
        <i class="tag">${i + 1}</i><span class="mc-li"><span>${esc(m?.name || `Slot ${i + 1}`)}${dirtyAt(i) ? ' <em title="belum disimpan">•</em>' : ""}</span><small>${sub}</small></span>
        ${m ? `<button class="mc-del" data-del-slot="${i}" title="Hapus macro"><svg class="ico" viewBox="0 0 16 16"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4" /></svg></button>` : ""}</li>`;
    })
    .join("");
  $("mc-ac-slot").hidden = !!dev?.caps && !dev.caps.onboard_autoclick;
  const ac = $("mc-ac-slot").hidden ? [] : boundTo(ONBOARD_SLOT);
  $("mc-ac-slot").textContent = `Slot 10 dipakai autoclicker onboard${onboardOn ? (ac.length ? ` (tombol ${btn(ac[0])})` : "") : " (sedang kosong)"}.`;
}

/** Macros that go into the mouse only once they are on a button, and share a small memory there. */
function renderNote() {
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
  const on = saved.flatMap((m, i) => boundTo(i).map(() => b[1] + (m?.events.length ?? 0) * b[2]));
  $("mc-note").innerHTML = `<span>Di mouse ini macro baru masuk ke mouse setelah dipasang ke tombol. Semua macro di tombol berbagi memori kecil.</span> <b>${Math.min(100, Math.round((on.reduce((a, c) => a + c, 0) / b[0]) * 100))}% terpakai</b>`;
}

function renderEditor() {
  const m = draft[sel];
  const name = $<HTMLInputElement>("mc-name");
  if (document.activeElement !== name) name.value = m?.name ?? "";
  name.placeholder = `Macro ${sel + 1}`;
  const ev = m?.events ?? [];
  $<HTMLButtonElement>("mc-clear").disabled = !m || recording;
  $("mc-count").textContent = `${ev.length}/${maxEvents()} event · ${totalMs(ev)} ms`;
  const rec = $("mc-rec");
  rec.classList.toggle("on", recording);
  rec.lastChild!.textContent = recording ? "Stop" : "Rekam";
  const keysOnly = !!dev?.caps?.macro_keys_only;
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
  $("mc-dirty").textContent = d ? (onSave() ? "Ada perubahan yang belum disimpan." : "Ada perubahan yang belum disimpan ke mouse.") : !saved.some(Boolean) ? "" : onSave() ? "Semua macro sudah tersimpan di aplikasi." : "Semua macro sudah tersimpan di mouse.";
  $("mc-save").textContent = onSave() ? "Simpan macro" : "Simpan semua ke mouse";
  $<HTMLButtonElement>("mc-save").disabled = !d || recording || !online();
  $("mc-save").title = online() ? "" : "Mouse tidak terhubung";
  $<HTMLButtonElement>("mc-revert").disabled = !d || recording;
  // auto save once the first manual save (with its warning) is done; uploading takes a moment, so wait a bit longer
  const autoOn = deps.auto() && saved.some(Boolean);
  document.querySelector(".page[data-page=macro]")!.classList.toggle("autosaving", autoOn);
  clearTimeout(autoT);
  if (d && !online()) {
    $("mc-dirty").textContent = "Mouse tidak terhubung. Perubahan disimpan ke mouse setelah tersambung lagi.";
  } else if (autoOn && d && !recording && !held) {
    $("mc-dirty").textContent = "Menyimpan otomatis sebentar lagi…";
    autoT = window.setTimeout(() => save(true), 1200);
  } else if (deps.auto() && !saved.some(Boolean) && d) {
    $("mc-dirty").textContent = "Simpan pertama kali manual dulu, setelah itu otomatis.";
  }
}

function renderBind() {
  // the buttons this mouse lets us change; rebuilt only when they differ, so a choice stays
  const pick = $<HTMLSelectElement>("mc-button");
  const main = remappable(dev?.caps ?? null, dev?.limits);
  const all = onSave() ? [...main, ...main.map((i) => i + 8)] : main;
  const slots = dev?.caps?.macro_slot_is_button && all.includes(sel) ? [sel] : all;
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
  const twin = dev?.caps?.macro_one_mode ? dev.buttons?.find((b, i) => b[0] === 0x70 && b[1] === sel && i !== Number(pick.value)) : undefined;
  mode.title = twin ? "Cara main ikut tombol lain yang memakai macro ini" : "";
  for (const o of mode.options) o.hidden = o.disabled = !modes.includes(o.value.startsWith("c") ? 0 : Number(o.value)) || (o.value === "cn" && maxCount() < 2) || (o.value === "2" && !!dev?.caps?.wheel_no_hold && Number(pick.value) >= 6) || (!!twin && (o.value.startsWith("c") ? 0 : Number(o.value)) !== twin[3]);
  if (mode.selectedOptions[0]?.disabled) mode.value = [...mode.options].find((o) => !o.disabled)?.value ?? "c1";
  $<HTMLInputElement>("mc-times").max = String(maxCount());
  $<HTMLInputElement>("mc-times").hidden = $<HTMLSelectElement>("mc-mode").value !== "cn";
  const ok = !!saved[sel] && !dirtyAt(sel) && !recording && online();
  // a mouse that keeps only a few macros on buttons: another one needs a free place
  const max = dev?.caps?.macro_max_buttons || 0;
  const taken = (dev?.buttons ?? []).filter((b, i) => b[0] === 0x70 && i !== Number(pick.value)).length;
  const full = max > 0 && taken >= max;
  $<HTMLButtonElement>("mc-bind").disabled = !ok || full || !usable(sel);
  $("mc-bind").title = !usable(sel) ? "Tidak ada tombol untuk slot ini. Pakai slot lain." : full ? `Maksimal ${max} tombol macro di mouse ini. Lepas satu dulu di Fungsi tombol.` : ok ? "" : online() ? (onSave() ? "Simpan macro ini dulu" : "Simpan macro ini ke mouse dulu") : "Mouse tidak terhubung";
}

const totalMs = (ev: MacroEvent[]) => ev.reduce((s, e) => s + e.delay, 0);
