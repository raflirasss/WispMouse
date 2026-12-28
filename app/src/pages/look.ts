// Settings of the window itself: sounds, theme, light or dark, motion, language.
import { $ } from "../core/dom";
import { type Lang, setLang, tr } from "../i18n";
import { applyLook, audioPower, isLight, mix, type Mix, type Mode, paintRange, play, saveUi, type Sound, SOUND_PACKS, systemLight, THEMES, ui } from "../widgets/sound";

const mixes = () => [...document.querySelectorAll<HTMLInputElement>("[data-mix]")];

/** Pengaturan > Tampilan and Suara. */
export function initUiSettings() {
  $("ui-pack").innerHTML = SOUND_PACKS.map(([id, name]) => `<option value="${id}">${name}</option>`).join("");
  paintThemes();
  initSoundSettings();
  initLookSettings();
  sync();
  setLang(ui.lang);
}

/** The swatches show the look of the current mode. */
function paintThemes() {
  const themes = $("ui-themes");
  const light = isLight();
  themes.innerHTML = THEMES.map(
    ([id, name, [db, da, lb, la]]) =>
      `<button class="theme-sw${id === ui.theme ? " on" : ""}" data-theme-pick="${id}" title="${tr(name)}" style="--sw-bg:${light ? lb : db};--sw-ac:${light ? la : da}"><i></i><span>${name}</span></button>`,
  ).join("");
}

/** Shows the saved choices. */
function sync() {
  const sound = $<HTMLInputElement>("ui-sound");
  const vol = $<HTMLInputElement>("ui-volume");
  const pack = $<HTMLSelectElement>("ui-pack");
  const motion = $<HTMLInputElement>("ui-motion");
  const lang = $<HTMLSelectElement>("ui-lang");
  const themes = $("ui-themes");
  const modes = $("ui-mode");
  sound.checked = ui.sound;
  vol.value = String(Math.round(ui.volume * 100));
  vol.disabled = pack.disabled = $<HTMLButtonElement>("ui-pack-test").disabled = !ui.sound;
  for (const m of mixes()) {
    const v = Math.round(mix[m.dataset.mix as keyof Mix] * 100);
    m.value = String(v);
    m.disabled = !ui.sound;
    paintRange(m);
    m.nextElementSibling!.textContent = v ? `${v}%` : tr("Mati");
  }
  paintRange(vol);
  $("ui-volume-out").textContent = `${vol.value}%`;
  pack.value = ui.pack;
  motion.checked = ui.motion;
  lang.value = ui.lang;
  themes.querySelectorAll<HTMLElement>(".theme-sw").forEach((b) => b.classList.toggle("on", b.dataset.themePick === ui.theme));
  modes.querySelectorAll<HTMLElement>("[data-mode]").forEach((b) => b.classList.toggle("on", b.dataset.mode === ui.mode));
  $("ui-theme-name").textContent = THEMES.find((t) => t[0] === ui.theme)?.[1] ?? "";
  applyLook();
}

function initSoundSettings() {
  const sound = $<HTMLInputElement>("ui-sound");
  const vol = $<HTMLInputElement>("ui-volume");
  const pack = $<HTMLSelectElement>("ui-pack");
  // settings.ts hears "app-sound" and switches the popup sounds (Rust) along with it
  sound.addEventListener("change", () => ((ui.sound = sound.checked), saveUi(), sync(), audioPower(), window.dispatchEvent(new Event("app-sound"))));
  // each kind's slider: dragging it previews that kind at the new level
  const sample: Record<keyof Mix, () => void> = {
    click: () => play("click"),
    toggle: () => play("on"),
    slide: () => {},
    dialog: () => play("open", "dialog"),
    notif: () => play("ok"),
  };
  for (const m of mixes()) {
    const k = m.dataset.mix as keyof Mix;
    m.addEventListener("input", () => ((mix[k] = Number(m.value) / 100), sync()));
    m.addEventListener("change", () => (saveUi(), sample[k]()));
  }
  vol.addEventListener("input", () => ((ui.volume = Number(vol.value) / 100), sync()));
  vol.addEventListener("change", () => (saveUi(), play("click"))); // preview at the new level
  pack.addEventListener("change", () => {
    ui.pack = pack.value;
    saveUi();
    // a short demo of the pack: click, switch on, saved
    setTimeout(() => play("click"), 120);
    setTimeout(() => play("on"), 380);
    setTimeout(() => play("ok"), 700);
  });
  $("ui-pack-test").addEventListener("click", () => {
    (["click", "tab", "open", "pick", "on", "off", "ok"] as Sound[]).forEach((s, i) => setTimeout(() => play(s), 150 + i * 330));
  });
}

function initLookSettings() {
  const motion = $<HTMLInputElement>("ui-motion");
  const lang = $<HTMLSelectElement>("ui-lang");
  const themes = $("ui-themes");
  const modes = $("ui-mode");
  motion.addEventListener("change", () => ((ui.motion = motion.checked), saveUi(), sync()));
  modes.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-mode]");
    if (!b) return;
    ui.mode = b.dataset.mode as Mode;
    saveUi();
    sync();
    paintThemes();
  });
  // "Sistem": follow Windows switching between light and dark while the app is open
  systemLight.addEventListener("change", () => ui.mode === "system" && (applyLook(), paintThemes()));
  themes.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-theme-pick]");
    if (!b) return;
    ui.theme = b.dataset.themePick!;
    saveUi();
    sync();
  });
  lang.addEventListener("change", () => {
    ui.lang = lang.value as Lang;
    ui.langSet = true;
    saveUi();
    setLang(ui.lang);
    paintThemes();
    sync();
    document.dispatchEvent(new Event("lang")); // what is put together in code, or has numbers and dates, is drawn again
  });
}
