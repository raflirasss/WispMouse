// The trail of fine strands behind the mouse, the same drawing as on the Wispmouse website. Drawn once, it never moves.
// Only the "wispmouse" theme shows it (theme-wispmouse.css).

type Pt = [number, number];
/** A cubic curve as four points. */
export type Cubic = [Pt, Pt, Pt, Pt];
type Bundle = { count: number; core: number; spread: number; wander: number };

/** Points at equal steps along joined curves. */
function chain(curves: Cubic[], seg: number): Pt[] {
  const out: Pt[] = [curves[0][0]];
  for (const c of curves)
    for (let i = 0; i <= 80; i++) {
      const t = i / 80, u = 1 - t;
      const at = (k: 0 | 1) => u ** 3 * c[0][k] + 3 * u * u * t * c[1][k] + 3 * u * t * t * c[2][k] + t ** 3 * c[3][k];
      const p: Pt = [at(0), at(1)], last = out[out.length - 1];
      if (Math.hypot(p[0] - last[0], p[1] - last[1]) >= seg) out.push(p);
    }
  return out;
}

/** Strands that leave the mouse tight like a cord and fan out toward the tail, as one path. */
function strands(pts: Pt[], b: Bundle): string {
  const n = pts.length, f1 = (v: number) => v.toFixed(1);
  const normal = pts.map((_, i): Pt => {
    const a = pts[Math.max(0, i - 1)], c = pts[Math.min(n - 1, i + 1)], len = Math.hypot(c[0] - a[0], c[1] - a[1]) || 1;
    return [-(c[1] - a[1]) / len, (c[0] - a[0]) / len];
  });
  let d = "";
  for (let k = 0; k < b.count; k++) {
    let px = 0, py = 0;
    for (let i = 0; i < n; i++) {
      const f = i / n, off = (k - (b.count - 1) / 2) * (b.core + b.spread * f ** 1.25) + Math.sin(i * 0.42 + k * 0.7) * f * b.wander;
      const x = pts[i][0] + normal[i][0] * off, y = pts[i][1] + normal[i][1] * off;
      d += i ? `Q${f1(px)} ${f1(py)} ${f1((px + x) / 2)} ${f1((py + y) / 2)}` : `M${f1(x)} ${f1(y)}`;
      px = x;
      py = y;
    }
  }
  return d;
}

/** `size` = how wide the trail is, 1 = behind a mouse 200 units long. */
export function wisp(curves: Cubic[], size = 1, seg = 8): string {
  const pts = chain(curves, seg);
  const b = (count: number, core: number, spread: number, wander: number): Bundle => ({ count, core: core * size, spread: spread * size, wander: wander * size });
  return `<path class="wisp-body" d="${strands(pts, b(5, 0.8, 4, 5))}"/><path class="wisp-lines" d="${strands(pts, b(11, 0.7, 2, 6))}"/>`;
}

/** The website's big drawing, for the cover that shows while no mouse is connected (viewBox 840 x 400). */
export function wispCover(): string {
  const trail: Cubic[] = [[[684, 160], [708, 206], [806, 196], [788, 268]], [[788, 268], [764, 366], [420, 330], [-60, 362]]];
  const shell = "M100 12.7C106.6 12.7 114.1 13.2 119.9 14.8C125.7 16.4 131.2 18.9 135.1 22.4C138.9 26 141.2 30.5 142.9 36.1C144.5 41.6 144.8 46.8 145 55.6C145.2 64.5 143.9 79.2 144.1 89.2C144.2 99.3 145.2 107.8 145.7 115.9C146.3 124 147.7 128.9 147.4 137.7C147.1 146.5 147 159.5 144.1 168.5C141.1 177.4 137.2 186.3 129.9 191.4C122.5 196.6 110 199.3 100 199.3C90 199.3 77.5 196.6 70.1 191.4C62.8 186.3 58.9 177.4 55.9 168.5C53 159.5 52.9 146.5 52.6 137.7C52.3 128.9 53.7 124 54.3 115.9C54.8 107.8 55.8 99.3 55.9 89.2C56.1 79.2 54.8 64.5 55 55.6C55.2 46.8 55.5 41.6 57.1 36.1C58.8 30.5 61.1 26 64.9 22.4C68.8 18.9 74.3 16.4 80.1 14.8C85.9 13.2 93.4 12.7 100 12.7Z";
  return `${wisp(trail, 1.5, 14)}<g transform="translate(684 160) rotate(-28) scale(0.66) translate(-100 -197)"><path class="wisp-shell" d="${shell}"/><path class="wisp-seams" d="M100 13V24M100 58V97.5M99.2 97.5Q78 93.9 56 89M100.8 97.5Q122 93.9 144 89"/><rect class="wisp-shell" x="95" y="25" width="10" height="31" rx="5"/></g>`;
}
