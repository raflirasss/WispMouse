// "Kursor" tab (stage 1): cursor sets made of .cur / .ani / .png per Windows role, applied to Windows by Rust
// (HKCU\Control Panel\Cursors + SPI_SETCURSORS, no admin). "Bawaan Windows" puts the standard Aero cursors back.
// Built-in sets ship with the app and are read-only (copy one to change it). Works without a mouse, so this tab
// is never covered by the blocker. Nothing runs while idle: Windows draws the cursor once it is applied.
import { $, clone, esc } from "../core/dom";
import type { CursorImg, CursorRole, CursorSet, CursorState } from "../core/types";
import { tr } from "../i18n";
import { ask } from "../widgets/dialog";


interface Deps {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  say: (text: string, kind?: "ok" | "err" | "info") => void;
  run: <T>(label: string, fn: () => Promise<T>) => Promise<T | undefined>;
}

/** Roles in grid order (4 × 3), with the CSS cursor Windows would show and a small outline drawing for empty tiles. */
const ROLES: { key: CursorRole; name: string; css: string; glyph: string }[] = [
  { key: "Arrow", name: "Normal", css: "default", glyph: '<path d="M7 4l12 7.5-5.5 1L11 19z"/>' },
  { key: "Hand", name: "Link", css: "pointer", glyph: '<path d="M10 4v8l-2-2-1.5 1.5L11 18h6l1.5-6V9l-2-.5v2-3l-2-.5v3-4l-2-.5v4V4z"/>' },
  { key: "IBeam", name: "Teks", css: "text", glyph: '<path d="M9 4h6M9 20h6M12 4v16"/>' },
  { key: "Wait", name: "Sibuk", css: "wait", glyph: '<circle cx="12" cy="12" r="7"/><path d="M12 8v4l3 2"/>' },
  { key: "AppStarting", name: "Kerja di latar", css: "progress", glyph: '<path d="M4 3l9 5.5-4 .8L7 13z"/><circle cx="16" cy="16" r="4.5"/>' },
  { key: "Crosshair", name: "Presisi", css: "crosshair", glyph: '<circle cx="12" cy="12" r="5"/><path d="M12 3v5M12 16v5M3 12h5M16 12h5"/>' },
  { key: "SizeAll", name: "Geser", css: "move", glyph: '<path d="M12 3v18M3 12h18M9 6l3-3 3 3M9 18l3 3 3-3M6 9l-3 3 3 3M18 9l3 3-3 3"/>' },
  { key: "No", name: "Tidak tersedia", css: "not-allowed", glyph: '<circle cx="12" cy="12" r="7"/><path d="M7 17L17 7"/>' },
  { key: "SizeWE", name: "Ubah lebar", css: "ew-resize", glyph: '<path d="M3 12h18M6 9l-3 3 3 3M18 9l3 3-3 3"/>' },
  { key: "SizeNS", name: "Ubah tinggi", css: "ns-resize", glyph: '<path d="M12 3v18M9 6l3-3 3 3M9 18l3 3 3-3"/>' },
  { key: "SizeNWSE", name: "Diagonal 1", css: "nwse-resize", glyph: '<path d="M5 5l14 14M5 10V5h5M19 14v5h-5"/>' },
  { key: "SizeNESW", name: "Diagonal 2", css: "nesw-resize", glyph: '<path d="M19 5L5 19M14 5h5v5M10 19H5v-5"/>' },
];
const SIZES = [32, 48, 64, 96, 128];
/** "" in the list = the Windows default (Aero) cursors */
const WINDOWS = "";
const MAX_FILE = 512 * 1024;

let d: Deps;
let state: CursorState = { sets: [], active: null, size: 32 };
let sel = WINDOWS;
let draft: CursorSet | null = null;
let role: CursorRole = "Arrow";
let loaded = false;
/** a Rust call is running: the page ignores clicks so a save cannot race a switch or a second click */
let busy = false;

const savedSet = (id: string) => state.sets.find((s) => s.id === id) ?? null;
/** Name as shown: Wispmouse's own sets have one in each language, the user's sets keep what was typed. */
const shownName = (s: CursorSet) => (s.builtin ? tr(s.name) : s.name);
/** Same content, whatever order the roles come back in from Rust. */
const key = (s: CursorSet | null) => (s ? JSON.stringify([s.name, ROLES.map((r) => s.roles[r.key] ?? null)]) : "");
const dirty = () => !!draft && !draft.builtin && key(draft) !== key(savedSet(draft.id));
/** A new set the user has not touched yet can be dropped without asking. */
const untouchedNew = () => !!draft && !draft.builtin && !savedSet(draft.id) && filled(draft) === 0;
/** Run a Rust call with the page locked. */
async function call<T>(label: string, fn: () => Promise<T>): Promise<T | undefined> {
  busy = true;
  renderActions();
  try {
    return await d.run(label, fn);
  } finally {
    busy = false;
    renderActions();
  }
}
const filled = (s: CursorSet) => ROLES.filter((r) => s.roles[r.key]).length;
const glyph = (r: (typeof ROLES)[number]) => `<svg class="cs-glyph" viewBox="0 0 24 24" aria-hidden="true">${r.glyph}</svg>`;
/** CSS cursor that shows this image (hover a tile to try it); .ani has no picture yet, so the Windows one. */
const cssCursor = (img: CursorImg | undefined, fallback: string) =>
  img?.preview ? `cursor: url(&quot;${img.preview}&quot;) ${img.hotspot[0]} ${img.hotspot[1]}, ${fallback};` : `cursor: ${fallback};`;

export function initCursor(deps: Deps) {
  d = deps;
  const page = document.querySelector<HTMLElement>('[data-page="cursor"]')!;
  page.addEventListener("click", onClick);
  page.addEventListener("change", onChange);
  page.addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.id === "cs-name" && draft && !draft.builtin && !busy) (draft.name = t.value), renderList(), renderActions();
  });
  $("cs-zoom").addEventListener("click", onZoomClick);
}

/** Load the sets when the tab opens (a small JSON from Rust). */
export async function loadCursors() {
  const st = await d.invoke<CursorState>("cursor_state").catch((e) => (d.say(String(e), "err"), null));
  if (!st) return;
  state = st;
  if (!loaded) {
    loaded = true;
    select(st.active ?? WINDOWS);
  } else render();
}

function select(id: string) {
  const s = savedSet(id);
  if (!s) id = WINDOWS; // an id that is gone (deleted elsewhere) falls back to the Windows cursors
  sel = id;
  draft = s ? clone(s) : null;
  role = "Arrow";
  render();
}

/** Leaving a set with unsaved edits asks first. */
async function leave(): Promise<boolean> {
  if (!dirty() || untouchedNew()) return true;
  return ask("Perubahan pada set ini belum disimpan. Buang perubahannya?", { title: "Buang perubahan?", ok: "Buang", danger: true });
}

function render() {
  renderList();
  renderEditor();
  renderActions();
}

function renderList() {
  const strip = (s: CursorSet) =>
    (["Arrow", "Hand", "IBeam"] as CursorRole[])
      .map((k) => {
        const img = s.roles[k];
        return img?.preview ? `<img src="${img.preview}" alt="" />` : `<span class="cs-dot"></span>`;
      })
      .join("");
  const trash = (id: string) =>
    `<button class="cs-del" data-cs-del="${esc(id)}" title="Hapus set" aria-label="Hapus set"><svg class="ico" viewBox="0 0 16 16"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4M6.8 6.5v5M9.2 6.5v5" /></svg></button>`;
  const row = (id: string, name: string, sub: string, pics: string, user = false, own = false) =>
    `<li data-cs="${esc(id)}" class="${sel === id ? "on" : ""}">
      <span class="cs-pics">${pics}</span>
      <span class="cs-li"><span ${user ? "data-no-tr" : ""}>${esc(name)}</span><small>${sub}</small></span>
      ${state.active === (id || null) ? `<i class="cs-on" title="Aktif: sedang dipakai di Windows" aria-label="Aktif"></i>` : ""}
      ${own ? trash(id) : ""}
    </li>`;
  const mine = state.sets.filter((s) => !s.builtin);
  // a new set that is not saved yet shows in the list too
  if (draft && !draft.builtin && !savedSet(draft.id)) mine.push(draft);
  const userRow = (s: CursorSet) => {
    const shown = draft && draft.id === s.id ? draft : s;
    const sub = !savedSet(s.id) ? "belum disimpan" : dirty() && draft!.id === s.id ? "ada perubahan" : `${filled(shown)}/${ROLES.length} kursor`;
    return row(s.id, shown.name || "Tanpa nama", sub, strip(shown), !!shown.name, true);
  };
  $("cs-list").innerHTML =
    row(WINDOWS, "Bawaan Windows", "standar Windows", `<span class="cs-win">${glyph(ROLES[0])}</span>`) +
    `<li class="cs-group">Set Wispmouse</li>` +
    state.sets
      .filter((s) => s.builtin)
      .map((s) => row(s.id, s.name, `${filled(s)} kursor`, strip(s)))
      .join("") +
    `<li class="cs-group">Set kamu</li>` +
    (mine.map(userRow).join("") || `<li class="cs-none">Belum ada. Buat baru, atau salin set Wispmouse.</li>`);
  $("cs-size").innerHTML = SIZES.map((px) => `<button data-cs-size="${px}" class="${state.size === px ? "on" : ""}">${px}</button>`).join("");
}

function renderEditor() {
  const win = sel === WINDOWS;
  $("cs-windows").hidden = !win;
  $("cs-editor").hidden = win;
  $<HTMLButtonElement>("cs-reset").disabled = state.active === null;
  if (win || !draft) return;

  const ro = !!draft.builtin;
  const name = $<HTMLInputElement>("cs-name");
  name.readOnly = ro;
  if (document.activeElement !== name) name.value = shownName(draft);
  $("cs-ro").hidden = !ro;

  $("cs-roles").innerHTML = ROLES.map((r) => {
    const img = draft!.roles[r.key];
    const pic = img?.preview ? `<img src="${img.preview}" alt="" />` : img ? `<span class="cs-ani">.ani</span>` : glyph(r);
    return `<button class="cs-role ${role === r.key ? "on" : ""} ${img ? "set" : ""}" data-cs-role="${r.key}" style="${cssCursor(img, r.css)}">
      <span class="cs-pic">${pic}</span><span class="cs-rname" title="${r.name}">${r.name}</span><small>${img ? img.kind : "bawaan"}</small>
    </button>`;
  }).join("");

  renderDetail();
}

/** The selected role: file, click point (hotspot) on a zoomed picture. Built-in sets only show it. */
function renderDetail() {
  const r = ROLES.find((x) => x.key === role)!;
  const img = draft?.roles[role];
  const ro = !!draft?.builtin;
  $("cs-role-name").textContent = r.name;
  $("cs-btns").hidden = ro;
  $<HTMLButtonElement>("cs-clear").disabled = !img;
  $("cs-file-note").textContent = img ? `${img.kind.toUpperCase()} · ${img.w} × ${img.h} px` : "Belum ada file: Windows memakai kursornya sendiri untuk peran ini.";
  const zoom = $("cs-zoom");
  zoom.classList.toggle("ro", ro);
  zoom.title = ro ? "" : "Klik untuk memindah titik klik";
  // .ani keeps the click point stored in its own frames
  $("cs-hot").hidden = !img || img.kind === "ani";
  $<HTMLInputElement>("cs-hx").disabled = ro;
  $<HTMLInputElement>("cs-hy").disabled = ro;
  $("cs-hot-hint").hidden = ro;
  if (!img) {
    zoom.innerHTML = `<span class="cs-empty">${glyph(r)}</span>`;
    return;
  }
  // the picture scaled up to the box, pixels kept sharp; the dot marks the click point
  // (a whole number for small pictures, below 1 for big ones so all of it fits and can be clicked)
  const fit = 160 / Math.max(img.w, img.h);
  const scale = fit >= 1 ? Math.floor(fit) : fit;
  zoom.innerHTML = img.preview
    ? `<span class="cs-pic-box" style="width:${img.w * scale}px;height:${img.h * scale}px"><img src="${img.preview}" alt="" /><i class="cs-mark" style="left:${(img.hotspot[0] + 0.5) * scale}px;top:${(img.hotspot[1] + 0.5) * scale}px"></i></span>`
    : `<span class="cs-empty">Kursor animasi: titik kliknya ikut file .ani</span>`;
  zoom.dataset.scale = String(scale);
  $<HTMLInputElement>("cs-hx").value = String(img.hotspot[0]);
  $<HTMLInputElement>("cs-hy").value = String(img.hotspot[1]);
  $<HTMLInputElement>("cs-hx").max = String(img.w - 1);
  $<HTMLInputElement>("cs-hy").max = String(img.h - 1);
}

function renderActions() {
  const win = sel === WINDOWS;
  $("cs-actions").hidden = win;
  if (win || !draft) return;
  const ro = !!draft.builtin;
  const isNew = !ro && !savedSet(draft.id);
  $("cs-dirty").textContent = isNew ? "Set baru, belum disimpan" : dirty() ? "Ada perubahan yang belum disimpan" : "";
  $("cs-copy").hidden = !ro;
  for (const id of ["cs-revert", "cs-save"]) $(id).hidden = ro;
  $<HTMLButtonElement>("cs-revert").disabled = busy || !dirty() || isNew;
  $<HTMLButtonElement>("cs-save").disabled = busy || (!dirty() && !isNew);
  $<HTMLButtonElement>("cs-copy").disabled = busy;
  const inUse = state.active === draft.id && !dirty();
  const apply = $<HTMLButtonElement>("cs-apply");
  apply.disabled = busy || filled(draft) === 0 || inUse;
  apply.textContent = inUse ? "Sedang dipakai" : dirty() || isNew ? "Simpan & terapkan" : "Terapkan ke Windows";
}

async function onClick(e: Event) {
  const t = (e.target as HTMLElement).closest<HTMLElement>("[data-cs], [data-cs-role], [data-cs-size], button");
  if (!t || busy) return;
  if (t.dataset.csDel) return void del(t.dataset.csDel);
  if (t.dataset.cs != null) {
    if (t.dataset.cs === sel || !(await leave())) return;
    return select(t.dataset.cs);
  }
  if (t.dataset.csRole) return (role = t.dataset.csRole as CursorRole), renderEditor();
  if (t.dataset.csSize) return void setSize(Number(t.dataset.csSize));
  switch (t.id) {
    case "cs-new":
      if (!(await leave())) return;
      return newSet({}, `Set ${state.sets.filter((s) => !s.builtin).length + 1}`);
    case "cs-copy":
      if (draft) newSet(clone(draft.roles), `${shownName(draft)} ${tr("(salinan)")}`);
      return;
    case "cs-pick":
      return $<HTMLInputElement>("cs-file").click();
    case "cs-clear":
      if (draft && !draft.builtin) delete draft.roles[role];
      return render();
    case "cs-revert":
      return select(sel);
    case "cs-save":
      return void save();
    case "cs-apply":
      return void apply();
    case "cs-reset":
      return void reset();
  }
}

/** A new (unsaved) set of the user's own, empty or copied from a built-in one. */
function newSet(roles: CursorSet["roles"], name: string) {
  draft = { id: `set-${Date.now().toString(36)}`, name, roles };
  sel = draft.id;
  role = "Arrow";
  render();
  $<HTMLInputElement>("cs-name").select();
}

function onChange(e: Event) {
  const t = e.target as HTMLInputElement;
  if (busy) return;
  if (t.id === "cs-file" && t.files?.[0]) {
    importFile(t.files[0]);
    t.value = "";
  } else if ((t.id === "cs-hx" || t.id === "cs-hy") && draft && !draft.builtin && draft.roles[role]) {
    const img = draft.roles[role]!;
    const v = Math.round(Number(t.value));
    const max = t.id === "cs-hx" ? img.w - 1 : img.h - 1;
    img.hotspot[t.id === "cs-hx" ? 0 : 1] = Number.isFinite(v) ? Math.min(max, Math.max(0, v)) : 0;
    render();
  }
}

/** Click on the zoomed picture = the new click point. */
function onZoomClick(e: MouseEvent) {
  const img = draft?.roles[role];
  const pic = $("cs-zoom").querySelector("img");
  if (!img || !pic || draft?.builtin || busy) return;
  const box = pic.getBoundingClientRect();
  const scale = box.width / img.w;
  const x = Math.floor((e.clientX - box.left) / scale);
  const y = Math.floor((e.clientY - box.top) / scale);
  if (x < 0 || y < 0 || x >= img.w || y >= img.h) return;
  img.hotspot = [x, y];
  render();
}

async function importFile(f: File) {
  if (!draft || draft.builtin) return;
  if (f.size > MAX_FILE) return d.say("File terlalu besar (maksimal 512 KB).", "err");
  const data = await new Promise<string>((res, rej) => {
    const rd = new FileReader();
    rd.onload = () => res(String(rd.result).split(",")[1] ?? "");
    rd.onerror = () => rej(rd.error);
    rd.readAsDataURL(f);
  }).catch(() => null);
  if (data == null) return d.say("File tidak bisa dibaca.", "err");
  // the picture goes to the set and role it was picked for, even if the user clicks elsewhere meanwhile
  const forSet = draft;
  const forRole = role;
  const img = await d.invoke<CursorImg>("cursor_import", { name: f.name, data }).catch((err) => (d.say(String(err), "err"), null));
  if (!img || draft !== forSet) return;
  forSet.roles[forRole] = img;
  render();
  d.say(img.kind === "png" ? "Gambar dimuat. Klik gambarnya untuk mengatur titik klik." : "Kursor dimuat.", "info");
}

/** Size is one setting for every cursor (Windows draws all of them at that size), saved at once. */
async function setSize(px: number) {
  if (px === state.size) return;
  const st = await call("Mengubah ukuran kursor…", () => d.invoke<CursorState>("cursor_size", { size: px }));
  if (!st) return;
  state = st;
  render();
  d.say(`Ukuran kursor ${px} px.`, "ok");
}

async function save(): Promise<boolean> {
  if (!draft || draft.builtin) return false;
  if (!draft.name.trim()) return d.say("Beri nama set dulu.", "err"), false;
  const sent = clone(draft);
  const wasActive = state.active === sent.id;
  const st = await call("Menyimpan set kursor…", () => d.invoke<CursorState>("cursor_save", { set: sent }));
  if (!st) return false;
  state = st;
  if (draft && draft.id === sent.id) draft = clone(savedSet(sent.id) ?? sent);
  let note = "Set disimpan.";
  // the set on Windows was edited: put the new version on (an emptied set means the Windows cursors again)
  if (wasActive) {
    const empty = filled(sent) === 0;
    const st2 = await call("Menerapkan ke Windows…", () => d.invoke<CursorState>(empty ? "cursor_reset" : "cursor_apply", { id: sent.id }));
    if (st2) state = st2;
    note = !st2 ? "Set disimpan, tapi gagal diterapkan ke Windows." : empty ? "Set disimpan. Set ini kosong, jadi kursor bawaan Windows dipakai." : "Set disimpan dan diterapkan ulang.";
  }
  render();
  d.say(note, note.includes("gagal") ? "err" : "ok");
  return true;
}

async function apply() {
  if (!draft) return;
  if (!draft.builtin && (dirty() || !savedSet(draft.id)) && !(await save())) return;
  if (state.active === draft.id) return; // save() already re-applied it
  const set = draft;
  const st = await call("Menerapkan ke Windows…", () => d.invoke<CursorState>("cursor_apply", { id: set.id }));
  if (!st) return;
  state = st;
  render();
  d.say(`"${shownName(set)}" dipakai di Windows.`, "ok");
}

/** Trash icon on a set in the list; it does not have to be the open one. */
async function del(id: string) {
  const s = savedSet(id);
  if (s?.builtin) return;
  if (!s) {
    // a new set: nothing stored yet, but ask before dropping pictures already picked
    if (!untouchedNew() && !(await ask("Set baru ini belum disimpan. Buang set ini?", { title: "Buang set?", ok: "Buang", danger: true }))) return;
    return select(state.active ?? WINDOWS);
  }
  const active = state.active === id;
  const open = sel === id;
  const name = (open && draft?.name) || s.name; // as the list shows it
  const msg = active
    ? `Set "${name}" sedang dipakai. Kalau dihapus, Windows kembali ke kursor bawaan.`
    : `Set "${name}" dan file kursornya dihapus.`;
  if (!(await ask(msg, { title: "Hapus set kursor?", ok: "Hapus", danger: true }))) return;
  const st = await call("Menghapus set…", () => d.invoke<CursorState>("cursor_delete", { id }));
  if (!st) return;
  state = st;
  if (open) select(state.active ?? WINDOWS);
  else render(); // the open set stays, with its unsaved changes
  d.say(active ? "Set dihapus. Kursor bawaan Windows dipakai lagi." : "Set dihapus.", "ok");
}

async function reset() {
  const st = await call("Mengembalikan kursor bawaan Windows…", () => d.invoke<CursorState>("cursor_reset"));
  if (!st) return;
  state = st;
  render();
  d.say("Kursor bawaan Windows dipakai lagi.", "ok");
}
