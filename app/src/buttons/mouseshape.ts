// The mouse on the Tombol page, seen from above: our own simple drawing, worked out from each model's real length, width
// and kind of shape (shapes.ts), not traced from a product photo. A model without data gets a neutral symmetrical shape.

import { SHAPES, type Shape } from "./shapes";
import { wisp } from "../widgets/wisp";

type Pt = [number, number];
export type Part = "left" | "right" | "middle" | "front" | "back" | "dpi" | "paddle" | "up" | "down";
export type Tag = { part: Part; slot: number; n: number };

const W = 200, H = 212; // viewBox
const NEUTRAL: Shape = { len: 124, wid: 63, kind: "sym" };

/** The first name with data wins (the connected model, then the driver's only model). */
export function shapeFor(names: (string | null | undefined)[]): Shape {
  for (const n of names) {
    const hit = n && SHAPES.find(([re]) => re.test(n));
    if (hit) return hit[1];
  }
  return NEUTRAL;
}

const mirror = (right: Pt[]): Pt[] => [...right, ...right.slice(1, -1).reverse().map(([x, y]): Pt => [-x, y])];

/** Points around the shell, clockwise from the front, in mm (x from the middle, y from the front). `side` = where the side
 *  buttons sit when that is not the outer edge (a thumb rest sticks out further). */
function outline(s: Shape): { pts: Pt[]; side?: Pt[] } {
  const w = s.wid / 2, L = s.len;
  const at = (list: Pt[], c = 0, b = w): Pt[] => list.map(([x, y]) => [c + x * b, y * L]);
  const RIGHT: Pt[] = [[-0.1, 0], [0.38, 0.019], [0.73, 0.074], [0.9, 0.16], [0.925, 0.29], [0.905, 0.44], [0.95, 0.58], [1, 0.71], [0.93, 0.85], [0.64, 0.957], [0.08, 1]];
  switch (s.kind) {
    case "ergo":
    case "vertical":
    case "ball":
      return { pts: at([...RIGHT, [-0.5, 0.955], [-0.88, 0.84], [-0.98, 0.69], [-0.885, 0.55], [-0.835, 0.42], [-0.88, 0.29], [-0.93, 0.16], [-0.86, 0.07], [-0.56, 0.014]]) };
    case "wing":
    case "mmo": {
      const b = (s.grip ?? s.wid * 0.81) / 2, c = w - b; // the shell itself; the thumb rest fills the space left of it
      const rest = at([[-1, 0.53], [-0.985, 0.65], [-0.84, 0.77]]);
      return {
        pts: [...at(RIGHT, c, b), ...at([[-0.46, 0.962], [-0.86, 0.87]], c, b), ...rest.reverse(), [(c - 0.96 * b - w) / 2, 0.405 * L], ...at([[-0.92, 0.29], [-0.93, 0.16], [-0.86, 0.07], [-0.56, 0.014]], c, b)],
        side: at([[-0.94, 0.27], [-0.86, 0.4], [-0.82, 0.52], [-0.84, 0.64], [-0.9, 0.76]], c, b),
      };
    }
    case "pill":
      return { pts: at(mirror([[0, 0], [0.5, 0.012], [0.82, 0.07], [0.95, 0.19], [0.99, 0.36], [1, 0.52], [0.985, 0.7], [0.88, 0.88], [0.55, 0.977], [0, 1]])) };
    case "box":
      return { pts: at(mirror([[0, 0], [0.62, 0], [0.88, 0.014], [0.97, 0.06], [0.985, 0.15], [0.99, 0.5], [1, 0.86], [0.96, 0.95], [0.85, 0.988], [0.6, 1], [0, 1]])) };
    default: {
      const g = Math.min(1, Math.max(0.84, (s.grip ?? s.wid * 0.93) / s.wid)), h = { front: 0.61, center: 0.67, back: 0.73 }[s.hump ?? "center"];
      return { pts: at(mirror([[0, 0], [0.42, 0.011], [0.74, 0.052], [0.905, 0.125], [Math.min(0.95, g + 0.03), 0.23], [g, 0.41], [(g + 1) / 2, 0.41 + (h - 0.41) * 0.55], [1, h], [0.93, h + (1 - h) * 0.5], [0.63, 0.958], [0, 1]])) };
    }
  }
}

/** Smooth closed curve through the points (Catmull-Rom), as a path and as samples for measuring. */
function smooth(p: Pt[]): { d: string; line: Pt[] } {
  const n = p.length, q = (i: number) => p[(i + n) % n], f = (v: number) => v.toFixed(1), line: Pt[] = [];
  let d = `M${f(p[0][0])} ${f(p[0][1])}`;
  for (let i = 0; i < n; i++) {
    const [a, b, c, e] = [q(i - 1), q(i), q(i + 1), q(i + 2)];
    const c1: Pt = [b[0] + (c[0] - a[0]) / 6, b[1] + (c[1] - a[1]) / 6], c2: Pt = [c[0] - (e[0] - b[0]) / 6, c[1] - (e[1] - b[1]) / 6];
    d += `C${f(c1[0])} ${f(c1[1])} ${f(c2[0])} ${f(c2[1])} ${f(c[0])} ${f(c[1])}`;
    for (let t = 0; t < 1; t += 0.1) {
      const u = 1 - t, m = (k: 0 | 1) => u ** 3 * b[k] + 3 * u * u * t * c1[k] + 3 * u * t * t * c2[k] + t ** 3 * c[k];
      line.push([m(0), m(1)]);
    }
  }
  return { d: d + "Z", line };
}

/** Where a line of points crosses height y, one x per crossing. */
const crossings = (line: Pt[], y: number, closed: boolean) =>
  line.flatMap((a, i) => {
    const b = line[i + 1] ?? (closed ? line[0] : a);
    return a[1] <= y !== b[1] <= y ? [a[0] + ((y - a[1]) / (b[1] - a[1])) * (b[0] - a[0])] : [];
  });

/** A button along the left edge between two heights: a strip with round corners that follows the curve. */
function strip(edge: (y: number) => number, y1: number, y2: number, inside: number, outside: number): string {
  const r = 2.6, steps = 8, ys = Array.from({ length: steps + 1 }, (_, i) => y1 + r + ((y2 - y1 - 2 * r) * i) / steps);
  const f = (x: number, y: number) => `${x.toFixed(1)} ${y.toFixed(1)}`, out = (y: number) => edge(y) - outside, inn = (y: number) => edge(y) + inside;
  return `M${f(inn(y1) - r, y1)}Q${f(inn(y1), y1)} ${ys.map((y) => f(inn(y), y)).join("L")}Q${f(inn(y2), y2)} ${f(inn(y2) - r, y2)}L${f(out(y2) + r, y2)}Q${f(out(y2), y2)} ${ys.reverse().map((y) => f(out(y), y)).join("L")}Q${f(out(y1), y1)} ${f(out(y1) + r, y1)}Z`;
}

/** The whole drawing. `slots` = which button slot each part is, `tags` = the numbered ones (same numbers as the list). */
export function mouseSvg(s: Shape, slots: Partial<Record<Part, number>>, tags: Tag[], cap: string): string {
  const k = 1.5 * (125 / s.len) ** 0.35; // real sizes, with the difference toned down so a small mouse still fills the space
  const X = (x: number) => W / 2 + x * k, top = (H - s.len * k) / 2, Y = (y: number) => top + y * k, len = s.len * k;
  const o = outline(s), px = (p: Pt[]): Pt[] => p.map(([x, y]) => [X(x), Y(y)]);
  const { d, line } = smooth(px(o.pts));
  const yy = (t: number) => top + len * t;
  const left = (y: number) => Math.min(...crossings(line, y, true)), right = (y: number) => Math.max(...crossings(line, y, true));
  const sideLine = o.side && smooth(px(o.side)).line.slice(0, (o.side.length - 1) * 10 + 1);
  const side = (y: number) => (sideLine ? crossings(sideLine, y, false)[0] ?? left(y) : left(y));

  const cx = (left(yy(0.12)) + right(yy(0.12))) / 2;
  const split = yy(s.kind === "pill" ? 0.4 : 0.43), low = split + 5;
  // wheel in its slot, the DPI button behind it
  const wy = yy(0.075), wh = 19 * k, slotTop = wy - 2.5, slotH = wh + 5;
  const on = (p: Part) => (slots[p] != null ? ` data-slot="${slots[p]}"` : "") + ` data-part="${p}"`;
  const cls = (p: Part) => (tags.some((t) => t.part === p) ? "part" : "part locked-part");

  const spots: Partial<Record<Part, Pt>> = {
    left: [(left(yy(0.17)) + cx) / 2, yy(0.17)],
    right: [(right(yy(0.29)) + cx) / 2 + 2, yy(0.29)],
    middle: [cx, wy + wh / 2],
    up: [cx, wy + 4],
    down: [cx, wy + wh - 4],
  };
  let parts = "";

  // main buttons: everything in front of the split, cut to the shell
  parts += `<g clip-path="url(#ms-clip)"><path class="${cls("left")}"${on("left")} d="M${cx - 0.8} 0H-9V${split - 4}Q${cx - 22} ${split + 1} ${cx - 0.8} ${low}Z"/><path class="${cls("right")}"${on("right")} d="M${cx + 0.8} 0H${W + 9}V${split - 4}Q${cx + 22} ${split + 1} ${cx + 0.8} ${low}Z"/></g>`;
  if (s.holes) parts += `<rect class="ms-holes" x="0" y="${low + 9}" width="${W}" height="${yy(0.9) - low - 9}" clip-path="url(#ms-clip)"/>`;
  if (s.kind === "vertical") parts += `<path class="ms-line" d="M${cx + 4} ${low}Q${cx - 14} ${yy(0.68)} ${cx + 6} ${yy(0.95)}"/>`;
  if (sideLine) parts += `<path class="ms-line" d="M${sideLine.filter(([, y]) => y > yy(0.5)).map(([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`).join("L")}"/>`;
  if (s.kind === "ball") {
    const by = yy(0.4), bx = left(by) + 19 * k * 0.62;
    parts += `<circle class="ms-slot" cx="${bx}" cy="${by}" r="${17.5 * k * 0.62}"/><circle class="ms-ball" cx="${bx}" cy="${by}" r="${15 * k * 0.62}"/>`;
  }

  // side buttons, only the ones this mouse has
  if (s.kind === "mmo") {
    for (let i = 0; i < 12; i++) {
      const y = yy(0.31) + Math.floor(i / 3) * 12.4, x = side(y + 5) - 21 + (i % 3) * 8.6;
      const p = (["front", "back"] as const)[i];
      if (p && slots[p] != null) spots[p] = [x + 3.7, y + 5];
      parts += `<rect class="${p && slots[p] != null ? cls(p) : "ms-key"}"${p && slots[p] != null ? on(p) : ""} x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="7.4" height="10.4" rx="2"/>`;
    }
  } else {
    const [a, b] = s.kind === "pill" ? [0.33, 0.52] : s.kind === "ball" ? [0.16, 0.31] : sideLine ? [0.31, 0.52] : [0.35, 0.55], m = (yy(a) + yy(b)) / 2;
    const add = (p: Part, y1: number, y2: number, inn = 4.4, out = 2) => {
      if (slots[p] == null) return;
      parts += `<path class="${cls(p)}"${on(p)} d="${strip(side, y1, y2, inn, out)}"/>`;
      spots[p] = [side((y1 + y2) / 2) + 1, (y1 + y2) / 2];
    };
    add("front", yy(a), m - 1);
    add("back", m + 1, yy(b));
    add("paddle", yy(a) - 15, yy(a) - 3, 2.4, 5);
  }

  const ribs = Array.from({ length: 6 }, (_, i) => wy + (wh * (i + 1)) / 7).map((y) => `M${cx - 3.2} ${y.toFixed(1)}h6.4`).join("");
  parts += `<rect class="ms-slot" x="${cx - 7.6}" y="${slotTop}" width="15.2" height="${slotH}" rx="7.6"/><rect class="${cls("middle")} ms-wheel"${on("middle")} x="${cx - 5}" y="${wy}" width="10" height="${wh}" rx="4.6"/><path class="ms-ribs" d="${ribs}"/>`;
  if (slots.dpi != null && s.dpi !== "none") {
    // under the mouse: a dashed outline on the palm, since it can't be seen from above
    const under = s.dpi === "bottom", front = s.dpi === "front";
    const [w, h, y] = front ? [11, 4, Math.max(slotTop - 7, yy(0.018))] : under ? [15, 7, yy(0.86)] : [8, 11, slotTop + slotH + 3.5];
    parts += `<rect class="${cls("dpi")}${under ? " ms-under" : ""}"${on("dpi")}${under ? ' data-tip="Biasanya ada di bawah mouse"' : ""} x="${cx - w / 2}" y="${y}" width="${w}" height="${h}" rx="${Math.min(w, h) / 2.4}"/>`;
    spots.dpi = [cx, y + h / 2];
  }

  // the trail leaves through the back of the mouse
  const end = top + len, back = crossings(line, yy(0.98), true), bx = back.length ? (Math.min(...back) + Math.max(...back)) / 2 : W / 2;

  const RIGHT: Part[] = ["middle", "right", "up", "down"];
  const nums = numbers(tags.filter((t) => !RIGHT.includes(t.part)), 14, spots) + numbers(tags.filter((t) => RIGHT.includes(t.part)), W - 14, spots);

  return `<defs><linearGradient id="ms-fade"><stop offset="0.04" stop-color="#000"/><stop offset="0.5" stop-color="#fff"/></linearGradient><mask id="ms-end" maskUnits="userSpaceOnUse" x="${bx - 280}" y="${end - 10}" width="300" height="90"><rect x="${bx - 280}" y="${end - 10}" width="300" height="90" fill="url(#ms-fade)"/></mask><clipPath id="ms-clip"><path d="${d}"/></clipPath><linearGradient id="ms-shade" x1="0" y1="0" x2="0" y2="1"><stop offset="0" class="ms-s1"/><stop offset="1" class="ms-s2"/></linearGradient><pattern id="ms-hex" width="9" height="15.6" patternUnits="userSpaceOnUse"><path d="M4.5 1L7.6 2.8V6.4L4.5 8.2L1.4 6.4V2.8ZM0 8.8L3.1 10.6V14.2L0 16M9 8.8L5.9 10.6V14.2L9 16"/></pattern></defs>
<g class="ms-wisp" mask="url(#ms-end)">${wisp([[[bx, end - 3], [bx, end + 24], [bx - 14, end + 40], [bx - 58, end + 41]], [[bx - 58, end + 41], [bx - 96, end + 42], [bx - 150, end + 24], [bx - 270, end + 40]]], 0.8)}</g>
<path class="body" d="${d}"/>${parts}<path class="ms-rim" d="${d}"/><text class="cap" x="${(cx + (left(yy(0.7)) + right(yy(0.7))) / 2) / 2 + 1}" y="${yy(0.73)}" data-no-tr>${cap}</text><g class="tags">${nums}</g>`;
}

/** One column of numbers beside the mouse, each with a thin line to its button. */
function numbers(list: Tag[], x: number, spots: Partial<Record<Part, Pt>>): string {
  const at = list.filter((t) => spots[t.part]).sort((a, b) => spots[a.part]![1] - spots[b.part]![1]);
  const ys = at.map((t) => spots[t.part]![1]);
  // too close together: push both apart evenly, a few rounds settle a whole group
  for (let r = 0; r < 40; r++)
    for (let i = 1; i < ys.length; i++) {
      const over = ys[i - 1] + 19 - ys[i];
      if (over > 0) (ys[i - 1] -= over / 2), (ys[i] += over / 2);
    }
  return at.map((t, i) => {
    const [sx, sy] = spots[t.part]!, y = Math.abs(ys[i] - sy) < 0.6 ? sy : ys[i], dir = x < W / 2 ? 1 : -1, bend = x + dir * 15;
    return `<g data-slot="${t.slot}"><path class="lead" d="M${x + dir * 9} ${y.toFixed(1)}L${bend} ${y.toFixed(1)}L${(Math.abs(y - sy) < 0.6 ? sx : bend + dir * 7).toFixed(1)} ${sy.toFixed(1)}L${sx.toFixed(1)} ${sy.toFixed(1)}"/><circle class="dot" cx="${sx.toFixed(1)}" cy="${sy.toFixed(1)}" r="1.9"/><circle class="num" cx="${x}" cy="${y.toFixed(1)}" r="8.5"/><text x="${x}" y="${(y + 3.3).toFixed(1)}">${t.n}</text></g>`;
  }).join("");
}
