// "Macro" tab: edit / record the 9 user macros, upload them to the mouse (Rust save_macros) and bind one to a button.
// The mouse can't be read back, so what was last saved lives in prefs.macros.
import type { DevState, Macro, MacroEvent, Prefs } from "./types";
import { HID, KEY_NAME } from "./keys";
import { ONBOARD_SLOT } from "./autoclick";
import { ask } from "./dialog";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
export const USER_SLOTS = 9;
const MAX_EVENTS = 200;
const DEFAULT_DELAY = 10;

const MOUSE_NAME: Record<number, string> = { 1: "Klik kiri", 2: "Klik kanan", 4: "Klik tengah", 8: "Back", 16: "Forward" };
// PointerEvent.button -> mouse code
const POINTER: Record<number, number> = { 0: 1, 1: 4, 2: 2, 3: 8, 4: 16 };
const BTN = ["", "Kanan", "Tengah", "Samping belakang", "Samping depan"];

export const eventName = (e: MacroEvent) => (e.kind === "mouse" ? MOUSE_NAME[e.code] : KEY_NAME[e.code]) ?? `#${e.code}`;

interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
  onPrefs: (p: Prefs) => void;
  onDev: (d: DevState) => void;
  /** "Simpan otomatis" is on */
  auto: () => boolean;
}
let autoT = 0;

let saved: (Macro | null)[] = [];
let draft: (Macro | null)[] = [];
let sel = 0;
let dev: DevState | null = null;
let onboardOn = false;
let recording = false;
let lastAt = 0;
let pickingKey = false;

const clone = <T>(x: T): T => JSON.parse(JSON.stringify(x));
const norm = (list: (Macro | null)[]) => Array.from({ length: USER_SLOTS }, (_, i) => list[i] ?? null);
// a slot with only a name typed in (no events yet) still counts as empty
const dirtyAt = (i: number) => JSON.stringify(draft[i]?.events.length ? draft[i] : null) !== JSON.stringify(saved[i]);
const anyDirty = () => draft.some((_, i) => dirtyAt(i));
const online = () => !!dev && dev.connected && dev.responding && !dev.official_app;
const boundTo = (slot: number) => (dev?.buttons ?? []).flatMap((b, i) => (b[0] === 0x70 && b[1] === slot ? [i] : []));

/** The macro being edited; created on first change of an empty slot. */
function cur(): Macro {
  return (draft[sel] ??= { name: $<HTMLInputElement>("mc-name").value.trim() || `Macro ${sel + 1}`, events: [] });
}

function push(...evs: MacroEvent[]) {
  const m = cur();
  const room = MAX_EVENTS - m.events.length;
  m.events.push(...evs.slice(0, Math.max(0, room)));
  if (evs.length > room) stopRec(`Maksimal ${MAX_EVENTS} event per macro.`);
}

/** Recorded event: the gap since the previous one becomes that one's delay (max 255 ms per event). */
function record(e: MacroEvent) {
  const now = performance.now();
  const m = cur();
  const prev = m.events[m.events.length - 1];
  if (prev && lastAt) prev.delay = $<HTMLInputElement>("mc-rec-delay").checked ? Math.min(255, Math.round(now - lastAt)) : DEFAULT_DELAY;
  lastAt = now;
  push(e);
  render();
}

function stopRec(note?: string) {
  if (!recording) return;
  recording = false;
  const ev = draft[sel]?.events;
  if (ev?.length) ev[ev.length - 1].delay = DEFAULT_DELAY;
  render();
  deps.say(note ?? "Rekaman selesai. Cek event-nya, lalu Simpan semua ke mouse.", note ? "err" : "ok");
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

  $("mc-rec").addEventListener("click", () => {
    if (recording) return stopRec();
    recording = true;
    lastAt = 0;
    render();
  });
  // leaving the tab (tab buttons, or any other way main.ts switches) or the window ends the capture
  document.addEventListener("click", (e) => {
    const t = (e.target as HTMLElement).closest<HTMLElement>("#tabs button[data-tab]");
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
    if (!e.repeat && usage) record({ kind: "key", code: usage, down: true, delay: DEFAULT_DELAY });
  }, true);
  window.addEventListener("keyup", (e) => {
    if (!recording) return;
    if (!onMacroTab()) return cancelCapture();
    e.preventDefault();
    const usage = HID[e.code];
    if (usage) record({ kind: "key", code: usage, down: false, delay: DEFAULT_DELAY });
  }, true);
  const pad = $("mc-pad");
  pad.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    const c = POINTER[e.button];
    if (c) record({ kind: "mouse", code: c, down: true, delay: DEFAULT_DELAY });
  });
  pad.addEventListener("pointerup", (e) => {
    const c = POINTER[e.button];
    if (c) record({ kind: "mouse", code: c, down: false, delay: DEFAULT_DELAY });
  });
  pad.addEventListener("contextmenu", (e) => e.preventDefault());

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
    if (ev) ev.delay = Math.max(0, Math.min(255, Math.round(Number(t.value) || 0)));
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

  $("mc-revert").addEventListener("click", () => {
    draft = clone(saved);
    render();
  });
  $("mc-save").addEventListener("click", () => save(false));
  $<HTMLSelectElement>("mc-mode").addEventListener("change", renderBind);
  $("mc-bind").addEventListener("click", bind);
}

/** Empty a slot (asks first). It's gone from the mouse on the next save; buttons using it get their normal action back. */
async function removeSlot(i: number) {
  const m = draft[i];
  if (!m || recording) return;
  const used = boundTo(i).length ? "\n\nTombol yang memakai macro ini kembali ke fungsi aslinya." : "";
  if (!(await ask(`Hapus macro "${m.name || `Macro ${i + 1}`}"?${used}`, { title: "Hapus macro", ok: "Hapus", danger: true }))) return;
  draft[i] = null;
  sel = i;
  render();
  if (!deps.auto() || !saved.some(Boolean)) deps.say("Macro dihapus. Tekan Simpan semua ke mouse supaya hilang juga dari mouse.", "info");
}

async function save(auto: boolean) {
  clearTimeout(autoT);
  stopRec();
  const macros = draft.map((m, i) => (m && m.events.length ? { ...m, name: m.name.trim() || `Macro ${i + 1}` } : null));
  const n = macros.filter(Boolean).length;
  const lost = saved.flatMap((m, i) => (m && !macros[i] && boundTo(i).length ? [i] : []));
  const msg = `Simpan ${n} macro ke mouse? Macro dari app resmi akan tertimpa (mouse tidak bisa dibaca, jadi tidak bisa di-backup).` +
    (lost.length ? `\n\nTombol yang memakai slot yang dikosongkan kembali ke fungsi aslinya.` : "");
  // writing macros overwrites the official app's ones: always ask first, auto save included
  if (!(await ask(msg, { title: "Simpan ke mouse", ok: "Simpan" }))) {
    if (auto) $("mc-dirty").textContent = "Belum disimpan. Tekan Simpan semua ke mouse kalau sudah siap.";
    return;
  }
  const sent = JSON.stringify(draft);
  const st = await deps.run("Menyimpan macro ke mouse…", () => deps.invoke<DevState>("save_macros", { macros }));
  if (st) {
    const editedMeanwhile = JSON.stringify(draft) !== sent;
    const keep = clone(draft);
    deps.onDev(st);
    deps.onPrefs(await deps.invoke<Prefs>("get_prefs"));
    if (editedMeanwhile) (draft = keep), render(); // auto save picks those up next
    deps.say(auto ? "Macro tersimpan otomatis ke mouse." : `${n} macro tersimpan di mouse.${saved[sel] && !boundTo(sel).length ? " Pasang ke tombol supaya bisa dipakai." : ""}`, "ok");
  }
}

async function bind() {
  if (!saved[sel] || dirtyAt(sel)) return deps.say("Simpan macro ke mouse dulu, baru pasang ke tombol.", "err");
  const button = Number($<HTMLSelectElement>("mc-button").value);
  const v = $<HTMLSelectElement>("mc-mode").value;
  const mode = v.startsWith("c") ? 0 : Number(v);
  const count = v === "cn" ? Math.max(2, Math.min(255, Math.round(Number($<HTMLInputElement>("mc-times").value) || 2))) : 1;
  const st = await deps.run("Memasang macro…", () => deps.invoke<DevState>("bind_macro", { button, slot: sel, mode, count }));
  if (st) {
    deps.onDev(st);
    deps.say(`"${saved[sel]!.name}" terpasang di tombol ${BTN[button]}. Kembalikan lewat tab Mouse atau Urungkan.`, "ok");
  }
}

/** New prefs / device state from outside (keeps unsaved edits unless the saved copy changed). */
export function renderMacro(p: Prefs, d: DevState | null) {
  dev = d;
  onboardOn = !!p.onboard;
  const next = norm(p.macros ?? []);
  if (JSON.stringify(next) !== JSON.stringify(saved)) {
    saved = next;
    draft = clone(saved);
  }
  render();
}

/** Open a slot in the editor (from the button menu). */
export function selectMacroSlot(i: number) {
  if (recording) return;
  sel = i;
  render();
  $<HTMLInputElement>("mc-name").focus();
}

/** The auto-save switch changed. */
export const refreshMacroAuto = () => deps && renderDirty();

export function setMacroDev(d: DevState | null) {
  const was = online();
  dev = d;
  renderList();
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
}

function renderList() {
  $("mc-list").innerHTML = draft
    .map((m, i) => {
      const on = boundTo(i).map((b) => BTN[b]).join(", ");
      const sub = m ? `${m.events.length} event${on ? ` · <b>${on}</b>` : ""}` : "kosong";
      return `<li data-slot="${i}" class="${i === sel ? "on" : ""} ${m ? "" : "empty"}">
        <i class="tag">${i + 1}</i><span class="mc-li"><span>${esc(m?.name || `Slot ${i + 1}`)}${dirtyAt(i) ? ' <em title="belum disimpan">•</em>' : ""}</span><small>${sub}</small></span>
        ${m ? `<button class="mc-del" data-del-slot="${i}" title="Hapus macro"><svg class="ico" viewBox="0 0 16 16"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4" /></svg></button>` : ""}</li>`;
    })
    .join("");
  const ac = boundTo(ONBOARD_SLOT);
  $("mc-ac-slot").textContent = `Slot 10 dipakai autoclicker onboard${onboardOn ? (ac.length ? ` (tombol ${BTN[ac[0]]})` : "") : " (sedang kosong)"}.`;
}

function renderEditor() {
  const m = draft[sel];
  const name = $<HTMLInputElement>("mc-name");
  if (document.activeElement !== name) name.value = m?.name ?? "";
  name.placeholder = `Macro ${sel + 1}`;
  const ev = m?.events ?? [];
  $<HTMLButtonElement>("mc-clear").disabled = !m || recording;
  $("mc-count").textContent = `${ev.length}/${MAX_EVENTS} event · ${totalMs(ev)} ms`;
  const rec = $("mc-rec");
  rec.classList.toggle("on", recording);
  rec.lastChild!.textContent = recording ? "Stop" : "Rekam";
  $("mc-pad").hidden = !recording;
  $("mc-events").innerHTML = ev.length
    ? ev
        .map(
          (e, i) => `<li><span class="ev-kind ${e.kind}">${e.kind === "key" ? "Key" : "Mouse"}</span>
            <span class="ev-name">${esc(eventName(e))}</span><span class="ev-dir ${e.down ? "down" : "up"}">${e.down ? "↓ tekan" : "↑ lepas"}</span>
            <span class="ev-delay">jeda <input type="number" min="0" max="255" value="${e.delay}" data-delay="${i}" class="num-in" /> ms</span>
            <button class="ghost" data-act="up" data-i="${i}" title="Naikkan" ${i ? "" : "disabled"}>↑</button>
            <button class="ghost" data-act="del" data-i="${i}" title="Hapus">✕</button></li>`,
        )
        .join("")
    : `<li class="empty">Belum ada event. Tekan <b>Rekam</b>, atau tambah tombol keyboard / klik mouse satu per satu.</li>`;
  if (recording) $("mc-events").scrollTop = $("mc-events").scrollHeight;
}

function renderDirty() {
  const d = anyDirty();
  $("mc-dirty").textContent = d ? "Ada perubahan yang belum disimpan ke mouse." : saved.some(Boolean) ? "Semua macro sudah tersimpan di mouse." : "";
  $<HTMLButtonElement>("mc-save").disabled = !d || recording || !online();
  $("mc-save").title = online() ? "" : "Mouse tidak terhubung";
  $<HTMLButtonElement>("mc-revert").disabled = !d || recording;
  // auto save once the first manual save (with its warning) is done; uploading takes a moment, so wait a bit longer
  const autoOn = deps.auto() && saved.some(Boolean);
  document.querySelector(".page[data-page=macro]")!.classList.toggle("autosaving", autoOn);
  clearTimeout(autoT);
  if (d && !online()) {
    $("mc-dirty").textContent = "Mouse tidak terhubung. Perubahan disimpan ke mouse setelah tersambung lagi.";
  } else if (autoOn && d && !recording) {
    $("mc-dirty").textContent = "Menyimpan otomatis sebentar lagi…";
    autoT = window.setTimeout(() => save(true), 1200);
  } else if (deps.auto() && !saved.some(Boolean) && d) {
    $("mc-dirty").textContent = "Simpan pertama kali manual dulu, setelah itu otomatis.";
  }
}

function renderBind() {
  $<HTMLInputElement>("mc-times").hidden = $<HTMLSelectElement>("mc-mode").value !== "cn";
  const ok = !!saved[sel] && !dirtyAt(sel) && !recording && online();
  $<HTMLButtonElement>("mc-bind").disabled = !ok;
  $("mc-bind").title = ok ? "" : online() ? "Simpan macro ini ke mouse dulu" : "Mouse tidak terhubung";
}

const totalMs = (ev: MacroEvent[]) => ev.reduce((s, e) => s + e.delay, 0);
const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
