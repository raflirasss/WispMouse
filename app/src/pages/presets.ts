// Presets and the per-app rules.
import { actionLabel, buttonName, DEFAULT_BUTTONS, remappable, sameButton, unreadable } from "../buttons/actions";
import { invoke } from "../core/api";
import { $, esc } from "../core/dom";
import { writable } from "../core/draft";
import { caps, debText, dpiText, limits, otherMouse, rates } from "../core/limits";
import { app } from "../core/state";
import { fitIssue, shownParts, stageText, storedHz } from "../core/stored";
import type { AppRule, Prefs } from "../core/types";

export function renderPresets() {
  if (!app.prefs) return;
  const can = writable();
  $("presets").innerHTML =
    app.prefs.presets
      .map((p) => {
        const s = p.settings;
        const has = shownParts();
        const chips = [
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
        const used = app.prefs!.rules.filter((r) => r.preset === p.name).length;
        const issue = fitIssue(p);
        const other = otherMouse(p.driver) ? `<small class="other"> · dari mouse lain</small>` : "";
        return `<li class="preset"><div class="pinfo"><span class="pname">${esc(p.name)}${used ? `<small> · dipakai ${used} aplikasi</small>` : ""}${other}</span><span class="chips">${chips}</span></div>
          <span class="tour-wrap" ${issue ? `data-tip="Tidak bisa dipasang: ${esc(issue)}"` : ""}><button data-preset-apply="${esc(p.name)}" ${can && !issue ? "" : "disabled"}>Pasang</button></span>
          <button data-preset-del="${esc(p.name)}" class="ghost" title="Hapus">✕</button></li>`;
      })
      .join("") || `<li class="empty">Belum ada preset.</li>`;
  $<HTMLButtonElement>("preset-save").disabled = !app.dev?.settings || app.busy;

  const opts = (sel: string) =>
    app.prefs!.presets.map((p) => `<option ${p.name === sel ? "selected" : ""}>${esc(p.name)}</option>`).join("");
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

export async function setRules(rules: AppRule[]) {
  app.prefs = { ...app.prefs!, ...(await invoke<Prefs>("set_rules", { rules })) };
  renderPresets();
}

export async function loadApps() {
  const apps = await invoke<string[]>("open_apps");
  $("rule-app").innerHTML =
    `<option value="">Pilih aplikasi yang sedang terbuka…</option>` + apps.map((a) => `<option>${esc(a)}</option>`).join("");
}
