// What the mouse tests share: how a result looks, and the few pieces every test page is made of.
import { numLocale } from "../../i18n";

export type Kind = "ok" | "warn" | "";
/** What a test found: `short` on its card and in the summary, `text` = the whole sentence. `going`: the user may still be
 *  at it, so its card does not warn while the test is on screen. */
export type Found = { kind: Kind; short: string; text: string; going?: boolean };
/** Hears each result; null = the test starts again. */
export type Tell = (f: Found | null) => void;

export const num = (n: number, digits = 0) => n.toLocaleString(numLocale(), { minimumFractionDigits: digits, maximumFractionDigits: digits });

const put = (el: Element, text: string) => el.textContent !== text && (el.textContent = text);

/** The result boxes of a test, made once and then filled in: some change ten times a second. Texts are compared in
 *  Indonesian, because on the page they are already translated. */
export function tiles(el: HTMLElement, names: string[]) {
  el.innerHTML = names.map((t) => `<div class="tile"><span>${t}</span><b></b><small></small></div>`).join("");
  const boxes = [...el.children];
  const shown: string[] = [];
  return (k: number, value: string, sub = "") => {
    if (shown[k] === value + sub) return;
    shown[k] = value + sub;
    put(boxes[k].querySelector("b")!, value);
    put(boxes[k].querySelector("small")!, sub);
  };
}

export const verdict = (el: HTMLElement) => (text: string, kind: Kind = "") => {
  el.textContent = text;
  el.dataset.kind = kind;
};

/** The box of a test: what it says, whether the test runs, and how much of it is done (0 to 1). */
export function setPad(pad: HTMLElement, big: string, small: string, on = false, part = 0) {
  if (pad.dataset.now !== big + small) (pad.innerHTML = `<b>${big}</b><small>${small}</small>`), (pad.dataset.now = big + small);
  pad.classList.toggle("on", on);
  pad.style.setProperty("--p", `${on ? Math.min(1, part) * 100 : 0}%`);
}

/** A few choices in the heading of a test. */
export function choices(el: HTMLElement, list: number[], unit: string, first: number, picked: (n: number) => void) {
  el.innerHTML = list.map((n) => `<button data-n="${n}" class="${n === first ? "on" : ""}">${n} ${unit}</button>`).join("");
  el.addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-n]");
    if (!b) return;
    el.querySelectorAll("button").forEach((x) => x.classList.toggle("on", x === b));
    picked(Number(b.dataset.n));
  });
}

/** Names of the buttons by `MouseEvent.button`. */
export const BUTTONS = ["kiri", "tengah", "kanan", "samping belakang", "samping depan"];
