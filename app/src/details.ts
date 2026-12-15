// Smooth open / close for <details class="smooth"> (e.g. "Pros & cons of each mode"): the body grows and fades in,
// its cards rise in one after another, and closing runs the same in reverse. With Animations off it just toggles.

const OPEN_MS = 320;
const CLOSE_MS = 220;
const EASE = "cubic-bezier(0.2, 0.8, 0.2, 1)";

function animate(d: HTMLDetailsElement) {
  const body = d.querySelector<HTMLElement>(":scope > :not(summary)");
  if (d.dataset.busy) return;
  // the arrow follows the click right away (closing keeps [open] until the body has folded away)
  d.classList.toggle("is-open", !d.open);
  if (!body || document.body.classList.contains("no-motion")) return void (d.open = !d.open);
  d.dataset.busy = "1";
  const done = () => delete d.dataset.busy;

  if (!d.open) {
    d.open = true;
    const h = body.offsetHeight;
    body.animate(
      [
        { height: "0px", opacity: 0, overflow: "hidden" },
        { height: `${h}px`, opacity: 1, overflow: "hidden" },
      ],
      { duration: OPEN_MS, easing: EASE },
    ).onfinish = done;
    // the cards inside rise in, one after the other
    [...body.children].forEach((c, i) =>
      (c as HTMLElement).animate([{ opacity: 0, transform: "translateY(6px)" }, { opacity: 1, transform: "none" }], {
        duration: OPEN_MS,
        delay: 60 + i * 60,
        easing: EASE,
        fill: "backwards",
      }),
    );
  } else {
    const h = body.offsetHeight;
    const a = body.animate(
      [
        { height: `${h}px`, opacity: 1, overflow: "hidden" },
        { height: "0px", opacity: 0, overflow: "hidden" },
      ],
      { duration: CLOSE_MS, easing: "ease-in" },
    );
    a.onfinish = () => {
      d.open = false;
      done();
    };
  }
}

export function initSmoothDetails() {
  document.addEventListener("click", (e) => {
    const s = (e.target as HTMLElement).closest("details.smooth > summary");
    if (!s) return;
    e.preventDefault(); // the browser would snap it open / shut
    animate(s.parentElement as HTMLDetailsElement);
  });
}
