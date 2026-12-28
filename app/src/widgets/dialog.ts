// Confirm dialog in the app's own style (replaces the browser's confirm()): centred card over a blurred window,
// follows the theme, Enter = OK, Esc / click outside = Cancel. Texts go through tr() so they follow the language.

import { tr } from "../i18n";
import { play } from "./sound";

export interface AskOpt {
  title: string;
  ok?: string;
  /** red OK button (deleting, overwriting) */
  danger?: boolean;
  /** only something to read: no Cancel button */
  notice?: boolean;
  /** a long text to select and copy, selected when it opens */
  text?: string;
  /** extra content between the title and the message */
  body?: HTMLElement;
  /** the Cancel button's text */
  cancel?: string;
}

/** the dialog on screen (its close function), if any */
let open: ((v: boolean) => void) | null = null;

export function ask(message: string, opt: AskOpt): Promise<boolean> {
  open?.(false); // only one at a time
  return new Promise((resolve) => {
    const back = document.createElement("div");
    back.className = "modal-back";
    back.innerHTML = `<div class="modal" role="alertdialog" aria-modal="true">
      <div class="modal-icon ${opt.danger ? "danger" : ""}">${opt.danger ? "!" : "?"}</div>
      <h3></h3><p></p>
      <div class="modal-actions"><button class="modal-cancel"></button><button class="modal-ok ${opt.danger ? "danger" : "primary"}"></button></div>
    </div>`;
    back.querySelector("h3")!.textContent = tr(opt.title);
    back.querySelector("p")!.textContent = tr(message);
    back.querySelector(".modal-cancel")!.textContent = tr(opt.cancel ?? "Batal");
    back.querySelector(".modal-ok")!.textContent = tr(opt.ok ?? "Lanjut");
    back.querySelector<HTMLElement>(".modal-cancel")!.hidden = !!opt.notice;
    if (opt.body) back.querySelector("h3")!.after(opt.body);
    if (opt.text != null) {
      const box = document.createElement("textarea");
      box.readOnly = true;
      box.value = opt.text;
      back.querySelector("p")!.after(box);
    }
    const prev = document.activeElement as HTMLElement | null;

    const done = (v: boolean) => {
      if (open !== finish) return;
      open = null;
      document.removeEventListener("keydown", keys, true);
      back.classList.add("out");
      setTimeout(() => back.remove(), 160);
      prev?.focus?.();
      resolve(v);
    };
    const finish = done;
    const keys = (e: KeyboardEvent) => {
      if (e.key === "Escape") e.preventDefault(), e.stopPropagation(), done(false);
      // Enter on the focused Cancel button cancels; anywhere else it means OK
      else if (e.key === "Enter")
        e.preventDefault(), e.stopPropagation(), done(document.activeElement !== back.querySelector(".modal-cancel"));
    };
    back.addEventListener("mousedown", (e) => e.target === back && done(false));
    back.querySelector(".modal-cancel")!.addEventListener("click", () => done(false));
    back.querySelector(".modal-ok")!.addEventListener("click", () => done(true));
    document.addEventListener("keydown", keys, true);
    open = finish;

    document.body.append(back);
    play("open", "dialog");
    const box = back.querySelector("textarea");
    if (box) box.select(), box.scrollTo(0, 0);
    else back.querySelector<HTMLButtonElement>(".modal-ok")!.focus();
  });
}
