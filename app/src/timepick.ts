// Themed time picker for <input type="time"> (e.g. Settings > Charge reminder). The browser's own picker is an
// unstyled grey Windows list; this one is a small panel with an hour and a minute column in the app's colours.
// The input stays the source of truth: typing in it still works, and a pick sets .value and fires "change".

const pad = (n: number) => String(n).padStart(2, "0");

const panel = document.createElement("div");
panel.className = "tpick";
panel.hidden = true;
document.body.append(panel);
let openFor: HTMLInputElement | null = null;

function column(kind: "h" | "m", count: number, current: number) {
  const items = Array.from({ length: count }, (_, i) => `<button type="button" data-${kind}="${i}" class="${i === current ? "on" : ""}">${pad(i)}</button>`);
  return `<div class="tpick-col" data-col="${kind}">${items.join("")}</div>`;
}

function open(input: HTMLInputElement, trigger: HTMLElement) {
  const [h, m] = (input.value || "21:00").split(":").map(Number);
  panel.innerHTML = column("h", 24, h) + `<span class="tpick-sep">:</span>` + column("m", 60, m);
  panel.hidden = false;
  openFor = input;
  trigger.classList.add("open");
  // under the field, right-aligned with it; up when there's no room below
  const r = input.closest(".tpick-wrap")!.getBoundingClientRect();
  const p = { width: panel.offsetWidth, height: panel.offsetHeight }; // not getBoundingClientRect: it opens at 96%, still growing
  const below = r.bottom + 4 + p.height <= innerHeight - 8;
  panel.style.top = `${below ? r.bottom + 4 : Math.max(8, r.top - 4 - p.height)}px`;
  panel.style.left = `${Math.max(8, Math.min(r.right - p.width, innerWidth - p.width - 8))}px`;
  // the chosen hour and minute in the middle of their columns
  panel.querySelectorAll<HTMLElement>(".tpick-col").forEach((col) => {
    const on = col.querySelector<HTMLElement>(".on");
    if (on) col.scrollTop = on.offsetTop - col.clientHeight / 2 + on.offsetHeight / 2;
  });
}

function close() {
  if (!openFor) return;
  openFor.closest(".tpick-wrap")?.querySelector(".tpick-btn")?.classList.remove("open");
  panel.hidden = true;
  openFor = null;
}

function set(h: number, m: number) {
  if (!openFor) return;
  openFor.value = `${pad(h)}:${pad(m)}`;
  openFor.dispatchEvent(new Event("input", { bubbles: true }));
  openFor.dispatchEvent(new Event("change", { bubbles: true }));
}

panel.addEventListener("click", (e) => {
  const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
  if (!b || !openFor) return;
  const [h, m] = (openFor.value || "21:00").split(":").map(Number);
  b.parentElement!.querySelectorAll(".on").forEach((x) => x.classList.remove("on"));
  b.classList.add("on");
  if (b.dataset.h !== undefined) set(Number(b.dataset.h), m); // hour picked: stay open for the minute
  else {
    set(h, Number(b.dataset.m));
    close(); // minute picked: done
  }
});

document.addEventListener(
  "pointerdown",
  (e) => {
    if (!openFor) return;
    const t = e.target as Node;
    if (panel.contains(t) || openFor.closest(".tpick-wrap")?.contains(t)) return;
    close();
  },
  true,
);
document.addEventListener("keydown", (e) => e.key === "Escape" && openFor && (close(), e.preventDefault()));
window.addEventListener("blur", close);
window.addEventListener("resize", close);
document.addEventListener("scroll", (e) => !panel.contains(e.target as Node) && close(), true);

export function initTimePickers() {
  document.querySelectorAll<HTMLInputElement>('input[type="time"]').forEach((input) => {
    const wrap = document.createElement("span");
    wrap.className = "tpick-wrap";
    input.before(wrap);
    wrap.append(input);
    const b = document.createElement("button");
    b.type = "button";
    b.className = "tpick-btn";
    b.setAttribute("aria-label", "Pilih jam");
    b.innerHTML = `<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6.25"/><path d="M8 4.5V8l2.5 1.5" stroke-linecap="round"/></svg>`;
    wrap.append(b);
    b.addEventListener("click", () => (openFor === input ? close() : open(input, b)));
    // keep the browser's grey list from ever opening (Alt+Down / F4 / click on its own icon)
    input.addEventListener("keydown", (e) => {
      if ((e.altKey && e.key === "ArrowDown") || e.key === "F4") {
        e.preventDefault();
        open(input, b);
      }
    });
  });
}
