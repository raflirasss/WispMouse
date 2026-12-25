// Sliders and number boxes that react while they are being moved.
import { $ } from "../core/dom";
import { view } from "../core/draft";
import { caps, debSnap, dpiMin, maxDpi, snapDpi, stepDpi } from "../core/limits";
import { render } from "../core/render";
import { app } from "../core/state";
import { paintRange, slideTick } from "../widgets/sound";
import { renderFooter } from "./footer";
import { renderHeader } from "./header";
import { scaleOf, withUnit } from "./settings";

// ---- DPI sliders: log scale (so 400–1600 get as much room as 6400–26000), 100 DPI steps
// the slider starts at 10 DPI on a mouse that goes down to 1: half of it would be for 1 to 224 DPI (typing still takes 1)
const sliderMin = () => Math.max(10, dpiMin());

export const dpiToPos = (d: number) => Math.max(0, Math.round((Math.log(d / sliderMin()) / Math.log(maxDpi() / sliderMin())) * 1000));

const posToDpi = (p: number) => {
  return snapDpi(sliderMin() * Math.exp((p / 1000) * Math.log(maxDpi() / sliderMin())));
};

export function initSliders() {
  // extras sliders: live number while dragging (the edit lands on change)
  $("extras").addEventListener("input", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.dataset.extraOpt) {
      const step = scaleOf(caps()?.extras.find((x) => x.key === t.dataset.extraOpt))?.[Number(t.value)];
      paintRange(t);
      if (step) document.querySelector(`[data-extra-out="${CSS.escape(t.dataset.extraOpt)}"]`)!.textContent = step[1];
      return;
    }
    const key = t.dataset.extraRng;
    const k = caps()?.extras.find((x) => x.key === key)?.kind;
    if (!key || k?.type !== "slider") return;
    paintRange(t);
    document.querySelector(`[data-extra-out="${CSS.escape(key)}"]`)!.textContent = withUnit(t.value, k.unit);
  });
  // DPI box: arrow keys walk the valid values (steps can differ per range), the browser's own step would snap back
  $("stages").addEventListener("keydown", (e) => {
    const t = e.target as HTMLInputElement;
    if (!t.dataset.dpi || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    t.value = String(stepDpi(Number(t.value), e.key === "ArrowUp" ? 1 : -1));
    t.dispatchEvent(new Event("change", { bubbles: true }));
  });
  $("debounce").addEventListener("input", (e) => {
    $("deb-out").textContent = `${debSnap(Number((e.target as HTMLInputElement).value))} ms`;
  });
  $("stages").addEventListener("pointerdown", (e) => {
    const r = (e.target as HTMLElement).closest<HTMLInputElement>(".dpi-range");
    if (r) app.dpiDrag = Number(r.dataset.dpiRange);
  });
  window.addEventListener("pointerup", () => {
    if (app.dpiDrag == null) return;
    app.dpiDrag = null;
    render(); // rebuild rows now that the drag is over (and let auto apply run)
  });
  $("stages").addEventListener("input", (e) => {
    const r = e.target as HTMLInputElement;
    if (!r.classList.contains("dpi-range")) return;
    const i = Number(r.dataset.dpiRange);
    const d = posToDpi(Number(r.value));
    // live update without rebuilding the list: the number box, the fill, the header
    const v = view();
    if (!v || (app.draft ?? v).settings.dpi[i] === d) return paintRange(r);
    if (!app.draft) (app.draft = structuredClone(v)), (app.draftProfile = app.dev?.profile ?? null);
    app.draft.settings.dpi[i] = d;
    const box = r.parentElement!.querySelector<HTMLInputElement>("[data-dpi]")!;
    box.value = String(d);
    box.classList.remove("bad");
    paintRange(r);
    slideTick(r);
    renderHeader();
    renderFooter();
  });
}
