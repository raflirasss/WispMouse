// Auto update: Rust checks GitHub Releases (update.rs) and reports every step through `update-status`.
// Settings > Update shows that status, the update preferences and the changelog; the "Update" pill in the title
// bar shows while a newer version is there. Nothing is installed without the user's click (or, with
// "Update otomatis" on, when Wispmouse starts again).
import { $ } from "../core/dom";
import { invoke, listen } from "../core/api";
import { ask } from "../widgets/dialog";
import { numLocale, tr } from "../i18n";
import { saveUi, ui } from "../widgets/sound";
import type { Prefs, UpdateInfo } from "../core/types";
import log from "../changelog.json";

type Item = { id: string; en: string };
type Entry = { version: string; date?: string; added?: Item[]; changed?: Item[]; removed?: Item[]; fixed?: Item[]; text?: string };
const GROUPS: [keyof Entry, string, string][] = [
  ["added", "Ditambah", "+"],
  ["changed", "Diubah", "~"],
  ["removed", "Dihapus", "−"],
  ["fixed", "Diperbaiki", "✓"],
];

let info: UpdateInfo | null = null;
let say: (text: string, kind?: "ok" | "err" | "info") => void = () => {};

/** The version that runs. */
export const appVersion = () => info?.current ?? "";

/** A newer version than the one running (found, downloading or ready). */
const newer = (i: UpdateInfo | null) => !!i?.latest && i.latest !== i.current;

function ago(ms: number) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  const f = new Intl.RelativeTimeFormat(numLocale(), { numeric: "auto" });
  if (s < 60) return f.format(0, "second");
  if (s < 3600) return f.format(-Math.round(s / 60), "minute");
  if (s < 86400) return f.format(-Math.round(s / 3600), "hour");
  return f.format(-Math.round(s / 86400), "day");
}

function render() {
  const i = info;
  $("upd").hidden = !newer(i);
  if (!i) return;
  $("upd-cur").textContent = `v${i.current}`;
  const check = $<HTMLButtonElement>("upd-check");
  check.disabled = i.checking;
  check.textContent = tr(i.checking ? "Mengecek…" : "Cek update");
  const checked = i.last_check ? `${tr("dicek")} ${ago(i.last_check)}` : tr("belum pernah dicek");
  let head: string;
  let sub = checked;
  if (i.checking) head = tr("Mengecek…");
  else if (i.error) (head = tr("Gagal mengecek")), (sub = `${tr(i.error === "offline" ? "Tidak ada koneksi internet" : i.error)} · ${checked}`);
  else if (newer(i)) head = `${tr("Versi baru")} ${i.latest}`;
  else head = tr("Sudah versi terbaru");
  $("upd-head").textContent = head;
  $("upd-sub").textContent = sub;

  const row = $("upd-get-row");
  row.hidden = !newer(i);
  const bar = $("upd-bar");
  const get = $<HTMLButtonElement>("upd-get");
  bar.hidden = i.progress == null;
  if (i.progress != null) {
    bar.style.setProperty("--p", `${Math.round(i.progress * 100)}%`);
    $("upd-get-head").textContent = `${tr("Mengunduh")} ${i.latest}… ${Math.round(i.progress * 100)}%`;
    get.hidden = true;
  } else {
    $("upd-get-head").textContent = tr(i.ready ? "Siap dipasang" : "Belum diunduh");
    get.hidden = false;
    get.disabled = false;
    get.textContent = tr(i.ready ? "Restart & update" : "Unduh & pasang");
  }
  $("upd-get-sub").textContent = i.ready && prefs?.auto_update ? tr("atau tunggu: dipasang sendiri saat Wispmouse dibuka lagi") : tr("Wispmouse restart sebentar, setting mouse tidak berubah");
}

let prefs: Prefs | null = null;
/** Settings > Update preferences (hidden while the Rust side has none: older builds). */
function renderPrefs(p: Prefs) {
  prefs = p;
  const has = p.auto_update !== undefined;
  for (const id of ["upd-auto-row", "upd-pop-row", "upd-every-row"]) $(id).hidden = !has;
  if (!has) return;
  $<HTMLInputElement>("upd-auto").checked = !!p.auto_update;
  $<HTMLInputElement>("upd-pop").checked = !!p.update_popup;
  $<HTMLSelectElement>("upd-every").value = String(p.update_every_h ?? 1);
  render();
}

async function savePrefs() {
  const p = await invoke<Prefs>("set_update_prefs", {
    cfg: {
      auto_update: $<HTMLInputElement>("upd-auto").checked,
      update_popup: $<HTMLInputElement>("upd-pop").checked,
      update_every_h: Number($<HTMLSelectElement>("upd-every").value),
    },
  });
  renderPrefs(p);
}

/** What the new version changes, for the question before installing it. */
function changes(e: Entry) {
  const box = document.createElement("div");
  box.className = "upd-new";
  box.innerHTML = `<div class="upd-from"><span>v${esc(info!.current)}</span><i>→</i><b>v${esc(e.version)}</b><small>${esc(day(e.date))}</small></div>
    <div class="upd-what" tabindex="0">${entryHtml(e)}</div>`;
  return box;
}

async function install() {
  const e = pending();
  // with auto update on, "later" only lasts until the next start: say so, and how to stay on this version
  const stay = prefs?.auto_update
    ? "Belum mau? Versi ini dipasang sendiri saat Wispmouse dibuka lagi. Mau tetap di versi sekarang, matikan Update otomatis di Pengaturan > Update."
    : "Belum mau? Kamu tetap di versi sekarang sampai kamu memasangnya sendiri.";
  const yes = await ask(`${tr("Wispmouse ditutup sebentar, memasang versi baru, lalu terbuka lagi. Setting mouse kamu tidak berubah.")}\n\n${tr(stay)}`, {
    title: "Pasang versi baru sekarang?",
    ok: info?.ready === false ? "Unduh & pasang" : "Restart & update",
    cancel: "Nanti saja",
    body: e ? changes(e) : undefined,
  });
  if (!yes) return;
  $<HTMLButtonElement>("upd").disabled = $<HTMLButtonElement>("upd-get").disabled = true;
  say("Memasang versi baru…");
  try {
    await invoke("update_install");
  } catch {
    $<HTMLButtonElement>("upd").disabled = $<HTMLButtonElement>("upd-get").disabled = false;
    say("Update gagal dipasang. Coba lagi nanti.", "err");
  }
}

// ---------------------------------------------------------------- changelog

/** latest.json notes: the changelog entry as JSON (from release.yml), else plain text. */
function pending(): Entry | null {
  if (!newer(info)) return null;
  try {
    const e = JSON.parse(info!.notes ?? "");
    if (e && typeof e === "object") return { ...e, version: info!.latest! };
  } catch {
    /* plain text */
  }
  return { version: info!.latest!, date: info!.date ?? undefined, text: info!.notes ?? "" };
}

const say_ = (it: Item) => (ui.lang === "en" ? it.en : it.id);
function esc(s: string) {
  return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}
function day(d?: string | null) {
  if (!d) return "";
  const t = new Date(d);
  return isNaN(+t) ? "" : t.toLocaleDateString(numLocale(), { day: "numeric", month: "long", year: "numeric" });
}

/** The changes of one version, grouped. */
function entryHtml(e: Entry) {
  const groups = GROUPS.map(([key, name, mark]) => {
    const items = (e[key] as Item[] | undefined) ?? [];
    if (!items.length) return "";
    return `<section class="log-g ${key}"><h4><i>${mark}</i>${esc(tr(name))} <small>${items.length}</small></h4><ul>${items.map((it) => `<li>${esc(say_(it))}</li>`).join("")}</ul></section>`;
  }).join("");
  return groups || (e.text ? `<pre class="log-text">${esc(e.text)}</pre>` : `<p class="log-none">${esc(tr("Tidak ada catatan untuk versi ini"))}</p>`);
}

/** Older than the one running, by its numbers ("1.0.9" < "1.0.10"). */
const older = (v: string) => !!info?.current && v.localeCompare(info.current, "en", { numeric: true }) < 0;

/** Back to an older version: its download page in the browser. The user runs the installer. */
async function goBack(v: string) {
  const first = ["1.0.0", "1.0.1", "1.0.2"].includes(v); // another file name, and no switch for automatic updates yet
  const file = first ? `Wispmouse_${v}_x64-setup.exe` : "wispmouse_setup.exe";
  const updates = first ? "Versi ini masih mengunduh update sendiri, tapi baru memasangnya setelah kamu klik." : "Update otomatis dimatikan, supaya versi baru tidak terpasang lagi sendiri.";
  const yes = await ask(
    `Halaman unduhan versi itu dibuka di browser. Unduh ${file} dari Assets, lalu jalankan.\n\nPreset, macro dan pengaturan app tetap ada. Yang hilang hanya fitur yang lebih baru dari versi itu.\n\n${updates}`,
    { title: `Kembali ke versi ${v}?`, ok: "Buka halaman unduhan" },
  );
  if (!yes) return;
  try {
    renderPrefs(await invoke<Prefs>("open_old_version", { version: v }));
    say("Halaman unduhan dibuka di browser. Update otomatis sekarang mati.", "ok");
  } catch (e) {
    say(String(e), "err");
  }
}

function openLog(pick?: string) {
  const p = pending();
  const all: Entry[] = [...(p ? [p] : []), ...(log as Entry[])];
  const cur = info?.current;
  const back = document.createElement("div");
  back.className = "modal-back";
  back.innerHTML = `<div class="modal log" role="dialog" aria-modal="true">
    <div class="log-head"><h3>${esc(tr("Catatan perubahan"))}</h3><button class="log-x" title="${esc(tr("Tutup"))}">✕</button></div>
    <div class="log-body"><nav class="log-nav"></nav><div class="log-main"></div></div>
  </div>`;
  const nav = back.querySelector<HTMLElement>(".log-nav")!;
  const main = back.querySelector<HTMLElement>(".log-main")!;
  const tag = (e: Entry) => (e === p ? `<i class="log-tag new">${esc(tr("baru"))}</i>` : e.version === cur ? `<i class="log-tag">${esc(tr("terpasang"))}</i>` : "");
  nav.innerHTML = all.map((e, k) => `<button data-k="${k}"><b>v${esc(e.version)}</b>${tag(e)}<small>${esc(day(e.date))}</small></button>`).join("");
  const show = (k: number) => {
    const e = all[k];
    nav.querySelectorAll("button").forEach((b, j) => b.classList.toggle("on", j === k));
    main.innerHTML = `${k === fresh ? `<p class="log-fresh">${esc(tr("Wispmouse baru saja di-update. Ini yang berubah:"))}</p>` : ""}<h3>v${esc(e.version)} ${tag(e)}${older(e.version) ? `<button class="log-old" data-v="${esc(e.version)}">${esc(tr("Pasang versi ini"))}</button>` : ""}</h3><p class="log-date">${esc(day(e.date))}</p>${entryHtml(e)}`;
    main.scrollTop = 0;
  };
  const fresh = pick ? all.findIndex((e) => e.version === pick) : -1;
  show(fresh >= 0 ? fresh : Math.max(0, p ? 0 : all.findIndex((e) => e.version === cur)));
  nav.addEventListener("click", (ev) => {
    const b = (ev.target as HTMLElement).closest<HTMLElement>("[data-k]");
    if (b) show(Number(b.dataset.k));
  });
  const close = () => {
    document.removeEventListener("keydown", keys, true);
    back.classList.add("out");
    setTimeout(() => back.remove(), 160);
  };
  const keys = (e: KeyboardEvent) => {
    if (e.key === "Escape") e.preventDefault(), e.stopPropagation(), close();
  };
  back.addEventListener("mousedown", (e) => e.target === back && close());
  back.querySelector(".log-x")!.addEventListener("click", close);
  main.addEventListener("click", (ev) => {
    const b = (ev.target as HTMLElement).closest<HTMLElement>("[data-v]");
    if (b) close(), goBack(b.dataset.v!); // one dialog at a time: both listen for Esc
  });
  document.addEventListener("keydown", keys, true);
  document.body.append(back);
}

/** Once after an update: the changelog of the version now running. A fresh install only remembers the version. */
function whatsNew(current: string) {
  const before = ui.seenVersion;
  if (before === current) return;
  ui.seenVersion = current;
  saveUi();
  if (before && (log as Entry[]).some((e) => e.version === current)) setTimeout(() => openLog(current), 800);
}

// ---------------------------------------------------------------- setup

export function initUpdate(sayFn: typeof say, p: Promise<Prefs>) {
  say = sayFn;
  const take = (i: UpdateInfo) => ((info = i), render());
  document.addEventListener("lang", render);
  invoke<UpdateInfo>("update_info").then((i) => (take(i), whatsNew(i.current)), () => {
    // older Rust without update_info: only the pill, from update_ready
    invoke<string | null>("update_ready").then((v) => ($("upd").hidden = !v), () => {});
  });
  listen<UpdateInfo>("update-status", (e) => take(e.payload));
  listen<string>("update-ready", () => invoke<UpdateInfo>("update_info").then(take, () => ($("upd").hidden = false)));
  p.then(renderPrefs, () => {});
  setInterval(render, 60_000); // "dicek 5 menit lalu" stays true

  $("upd").addEventListener("click", install);
  $("upd-get").addEventListener("click", install);
  $("upd-check").addEventListener("click", async () => {
    if (info) take({ ...info, checking: true, error: null });
    try {
      const i = await invoke<UpdateInfo>("check_update");
      take(i);
      if (!i.error && !newer(i)) say("Sudah versi terbaru.", "ok");
    } catch (e) {
      if (info) take({ ...info, checking: false, error: String(e) });
    }
  });
  for (const id of ["upd-auto", "upd-pop", "upd-every"]) $(id).addEventListener("change", savePrefs);
  $("upd-log").addEventListener("click", () => openLog());
}
