// Smooth mouse-wheel scrolling for every scroll area: each wheel notch moves a target, and the area glides there
// (ease-out, ~200 ms) instead of jumping. Touchpads already scroll smoothly, so their small deltas are left native.
// Off when animations are off (Settings) or Windows asks for reduced motion.

const targets = new WeakMap<HTMLElement, number>();
const running = new WeakSet<HTMLElement>();
const reduce = matchMedia("(prefers-reduced-motion: reduce)");

function scroller(start: Element | null, dy: number): HTMLElement | null {
  for (let el = start as HTMLElement | null; el && el !== document.documentElement; el = el.parentElement) {
    const oy = getComputedStyle(el).overflowY;
    if ((oy === "auto" || oy === "scroll") && el.scrollHeight > el.clientHeight + 1) {
      // can this one still move that way? otherwise let the wheel pass to the parent
      if (dy < 0 ? el.scrollTop > 0 : el.scrollTop + el.clientHeight < el.scrollHeight - 1) return el;
    }
  }
  return null;
}

function glide(el: HTMLElement) {
  if (running.has(el)) return;
  running.add(el);
  const stop = () => {
    running.delete(el);
    targets.delete(el);
  };
  const step = () => {
    // hidden or removed mid-glide: nothing to scroll any more
    if (!el.isConnected || el.clientHeight === 0) return stop();
    // re-clamp every frame: the range can shrink mid-glide (tab switch, list re-render), and a goal it can
    // no longer reach would keep the loop running forever and pin the page
    const goal = Math.max(0, Math.min(targets.get(el)!, el.scrollHeight - el.clientHeight));
    const before = el.scrollTop;
    const diff = goal - before;
    if (Math.abs(diff) < 0.5) {
      el.scrollTop = goal;
      return stop();
    }
    el.scrollTop += diff * 0.2;
    // no progress (step rounded away, or the edge): finish in one jump instead of looping
    if (el.scrollTop === before) {
      el.scrollTop = goal;
      return stop();
    }
    requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

export function initSmoothScroll() {
  document.addEventListener(
    "wheel",
    (e) => {
      if (e.ctrlKey || e.defaultPrevented || reduce.matches || document.body.classList.contains("no-motion")) return;
      const px = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaMode === 2 ? e.deltaY * 400 : e.deltaY;
      if (Math.abs(px) < 40) return; // touchpad: already smooth
      const el = scroller(e.target as Element, px);
      if (!el) return;
      e.preventDefault();
      const max = el.scrollHeight - el.clientHeight;
      const from = running.has(el) ? targets.get(el)! : el.scrollTop;
      targets.set(el, Math.max(0, Math.min(max, from + px)));
      glide(el);
    },
    { passive: false },
  );
}
