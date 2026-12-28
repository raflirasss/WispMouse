// Presets and the per-app rules.
import { actionLabel, buttonName, DEFAULT_BUTTONS, remappable, sameButton, unreadable } from "../buttons/actions";
import { invoke } from "../core/api";
import { $, esc } from "../core/dom";
import { writable } from "../core/draft";
import { caps, debText, dpiText, limits, otherMouse, rates } from "../core/limits";
import { app } from "../core/state";
import { fitIssue, shownParts, stageText, storedHz } from "../core/stored";
import { say } from "../core/status";
import type { AppRule, Preset, Prefs } from "../core/types";
import { brandOf } from "../data/brands";
import { tr } from "../i18n";
import { ask } from "../widgets/dialog";
import { fromCode, toCode } from "./presetcode";

/** What a preset holds, as far as it means something on the connected mouse. */
function chipsOf(p: Preset) {
  const s = p.settings;
  const has = shownParts();
  return [
    `<i class="strong">${dpiText(s.dpi[s.active_stage - 1])} DPI</i>`,
    has.rates ? `<i${storedHz(p) && !rates().includes(storedHz(p)!) ? ' title="Tidak ada di mouse ini, jadi polling-nya tidak diubah"' : ""}>${storedHz(p) ?? "?"} Hz</i>` : "",
    has.stages ? `<i>stage ${stageText(s)}</i>` : "",
    has.debounce ? `<i>debounce ${debText(s.debounce_ms)} ms</i>` : "",
    has.scroll && s.scroll_reversed ? `<i>scroll terbalik</i>` : "",
    // buttons that differ from the factory layout
    ...remappable(caps(), limits()).filter((i) => caps()?.buttons !== false && !caps()?.buttons_on_save && !otherMouse(p.driver) && !!p.buttons[i] && !unreadable(p.buttons[i]) && !sameButton(p.buttons[i], DEFAULT_BUTTONS[i])).map(
      (i) => `<i class="good">${buttonName(caps(), i)} → ${actionLabel(p.buttons[i])}</i>`,
    ),
    p.light && caps()?.lighting && !otherMouse(p.driver) ? `<i class="good">Lampu</i>` : "",
  ].join("");
}

export function renderPresets() {
  if (!app.prefs) return;
  const can = writable();
  $("presets").innerHTML =
    app.prefs.presets
      .map((p) => {
        const used = app.prefs!.rules.filter((r) => r.preset === p.name).length;
        const issue = fitIssue(p);
        const other = otherMouse(p.driver) ? `<small class="other"> · dari mouse lain</small>` : "";
        return `<li class="preset"><div class="pinfo"><span class="pname"><span data-no-tr>${esc(p.name)}</span>${used ? `<small> · dipakai ${used} aplikasi</small>` : ""}${other}</span><span class="chips">${chipsOf(p)}</span></div>
          <button data-preset-share="${esc(p.name)}" class="ghost" title="Salin sebagai kode untuk dikirim ke teman">Bagikan</button>
          <span class="tour-wrap" ${issue ? `data-tip="Tidak bisa dipasang: ${esc(issue)}"` : ""}><button data-preset-apply="${esc(p.name)}" ${can && !issue ? "" : "disabled"}>Pasang</button></span>
          <button data-preset-del="${esc(p.name)}" class="ghost" title="Hapus">✕</button></li>`;
      })
      .join("") || `<li class="empty">Belum ada preset.</li>`;
  $<HTMLButtonElement>("preset-save").disabled = !app.dev?.settings || app.busy;

  const opts = (sel: string) =>
    app.prefs!.presets.map((p) => `<option data-no-tr ${p.name === sel ? "selected" : ""}>${esc(p.name)}</option>`).join("");
  $("rules").innerHTML =
    app.prefs.rules
      .map(
        (r, i) => `<li><span class="pname mono">${esc(r.exe)}</span><span class="psum">→</span>
          <select data-rule-preset="${i}">${app.prefs!.presets.some((p) => p.name === r.preset) ? "" : `<option selected disabled>pilih preset</option>`}${opts(r.preset)}</select>
          <button data-rule-del="${i}" class="ghost" title="Hapus">✕</button></li>`,
      )
      .join("") || `<li class="empty">Belum ada aplikasi. ${app.prefs.presets.length ? "" : "Buat preset dulu di atas."}</li>`;
  $<HTMLButtonElement>("rule-add").disabled = !app.prefs.presets.length;
}

/** The preset as a code on the clipboard. */
export async function sharePreset(name: string) {
  const p = app.prefs!.presets.find((x) => x.name === name)!;
  const { code, macros } = await toCode(p);
  try {
    await navigator.clipboard.writeText(code);
    say(macros ? `Kode preset "${name}" disalin, tanpa tombol macro. Tempel di chat.` : `Kode preset "${name}" disalin. Tempel di chat.`, "ok");
  } catch {
    await ask("Tidak bisa disalin otomatis. Tekan Ctrl+C untuk menyalinnya.", { title: "Kode preset", ok: "Selesai", notice: true, text: code });
  }
}

/** "Gaming", else "Gaming (2)", ...: a pasted preset never replaces one. */
function freeName(name: string) {
  const taken = (n: string) => app.prefs!.presets.some((p) => p.name === n);
  for (let i = 1; ; i++) {
    const end = i > 1 ? ` (${i})` : "";
    const n = [...name].slice(0, 32 - end.length).join("").trimEnd() + end;
    if (!taken(n)) return n;
  }
}

/** A code from a friend: shows what is in it first, then adds it to the list. The mouse is not touched. */
export async function pastePreset() {
  const input = $<HTMLInputElement>("preset-code");
  if (!input.value.trim()) return say("Tempel dulu kode presetnya.", "err");
  try {
    const p = await fromCode(input.value);
    p.name = freeName(p.name);
    const other = otherMouse(p.driver);
    const issue = app.dev?.settings ? fitIssue(p) : null;
    const box = document.createElement("div");
    box.className = "code-new";
    box.innerHTML = `<b data-no-tr>${esc(p.name)}</b><small>${other ? `${esc(tr("dari mouse lain"))} (${esc(tr(brandOf(p.driver || "spirit")))})` : esc(tr("dari model mouse yang sama"))}</small><span class="chips">${chipsOf(p)}</span>`;
    const note = issue ? `${tr("Tidak bisa dipasang di mouse ini:")} ${tr(issue)}.`
      : tr(other ? "Di mouse ini hanya DPI, polling rate, debounce dan arah scroll yang dipakai. Tombol, lampu dan setelan khususnya tidak ikut." : "Preset ini masuk ke daftar dulu. Mouse kamu baru berubah setelah kamu klik Pasang.");
    if (!(await ask(note, { title: "Tambahkan preset ini?", ok: "Tambahkan", body: box }))) return;
    app.prefs = await invoke<Prefs>("add_preset", { preset: p });
    input.value = "";
    renderPresets();
    say(`Preset "${p.name}" ditambahkan. Klik Pasang untuk memakainya.`, "ok");
  } catch (e) {
    say(typeof e === "string" ? e : "Kode preset ini tidak lengkap atau rusak.", "err");
  }
}

export async function setRules(rules: AppRule[]) {
  app.prefs = { ...app.prefs!, ...(await invoke<Prefs>("set_rules", { rules })) };
  renderPresets();
}

export async function loadApps() {
  const apps = await invoke<string[]>("open_apps");
  $("rule-app").innerHTML =
    `<option value="">Pilih aplikasi yang sedang terbuka…</option>` + apps.map((a) => `<option>${esc(a)}</option>`).join("");
}
