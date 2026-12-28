// A preset as a short text to paste in a chat: "WISP1-" + the preset as JSON, packed (zlib) and in base64. zlib has a
// checksum, so a code that was cut off or changed is noticed. What comes out is only a proposal: every field is checked
// here before it is shown, again in Rust (add_preset), and once more when it is put on a mouse.
import type { Button, Light, Preset } from "../core/types";

const MARK = "WISP1-";
/** Far more than any preset needs. */
const LONGEST = 64 * 1024;
/** A button the mouse keeps as it is (as `UNKNOWN_BUTTON` in Rust). */
const KEEP: Button = [0xc0, 0xff, 0xff, 0xff];

/** Rust also stores this one, see prefs.rs. */
type Shared = Preset & { own_buttons?: boolean };

const isMacro = (b: Button) => b[0] === 0x70;

async function through(data: BlobPart, by: CompressionStream | DecompressionStream) {
  const out: Uint8Array[] = [];
  let size = 0;
  const from = new Blob([data]).stream().pipeThrough(by as ReadableWritablePair<Uint8Array, Uint8Array>).getReader();
  for (;;) {
    const { done, value } = await from.read();
    if (done) break;
    if ((size += value.length) > LONGEST) throw new Error("too long");
    out.push(value);
  }
  return new Blob(out as BlobPart[]);
}

/** The code of a preset. Macro buttons stay out: they only point at the macros saved on this PC. */
export async function toCode(p: Preset): Promise<{ code: string; macros: boolean }> {
  const share: Shared = { ...p, buttons: p.buttons.map((b) => (isMacro(b) ? KEEP : b)) };
  const packed = new Uint8Array(await (await through(JSON.stringify(share), new CompressionStream("deflate"))).arrayBuffer());
  return { code: MARK + btoa(String.fromCharCode(...packed)).replace(/=+$/, ""), macros: p.buttons.some(isMacro) };
}

const BROKEN = "Kode preset ini tidak lengkap atau rusak.";

async function unpack(b64: string) {
  const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  return clean(JSON.parse(await (await through(bytes, new DecompressionStream("deflate"))).text()));
}

/** The preset in a pasted text, which may have more around the code. Throws a sentence for the user. */
export async function fromCode(text: string): Promise<Preset> {
  const [, version, rest] = text.match(/WISP(\d+)-([\sA-Za-z0-9+/]+)/) ?? [];
  if (!version) throw "Itu bukan kode preset. Kodenya diawali WISP1-.";
  if (version !== "1") throw "Kode ini dari Wispmouse yang lebih baru. Update Wispmouse dulu, lalu tempel lagi.";
  // up to the first space, else with the line breaks a chat put into it
  for (const code of [rest.trim().split(/\s/)[0], rest.replace(/\s/g, "")]) {
    try {
      return await unpack(code);
    } catch {
      /* the next way to read it */
    }
  }
  throw BROKEN;
}

/** Only the known fields, each of its own type: the rest of the app puts them on the screen without looking. */
function clean(v: any): Shared {
  const need = (ok: boolean) => {
    if (!ok) throw BROKEN;
  };
  const int = (n: unknown, max: number, min = 0): number => (need(Number.isInteger(n) && (n as number) >= min && (n as number) <= max), n as number);
  const maybe = (n: unknown, max: number) => (n == null ? null : int(n, max));
  const s = v?.settings;
  need(typeof v?.name === "string" && typeof (v.driver ?? "") === "string" && /^[\w-]{0,40}$/.test(v.driver ?? "") && Array.isArray(s?.dpi) && Array.isArray(v.buttons) && v.buttons.length === 8);
  const name = v.name.replace(/\p{Cc}/gu, " ").trim();
  need(name.length > 0 && [...name].length <= 32);
  const dpi = s.dpi.map((d: unknown) => int(d, 0xffff));
  const count = int(s.dpi_count, 8);
  need(dpi.length <= 8 && count >= 1 && dpi.length >= count);
  const extras = Object.entries(s.extras ?? {});
  need(extras.length <= 64 && extras.every(([k]) => /^\w{1,40}$/.test(k)));
  const l = v.light;
  const light: Light | null = l == null ? null : {
    colors: (need(Array.isArray(l.colors) && l.colors.length <= 8), l.colors.map((c: unknown) => (need(c === null || (typeof c === "string" && /^#[0-9a-f]{6}$/i.test(c))), c as string | null))),
    effect: maybe(l.effect, 255),
    brightness: maybe(l.brightness, 255),
    speed: maybe(l.speed, 255),
  };
  return {
    name,
    driver: v.driver ?? "",
    settings: {
      rate_idx: int(s.rate_idx, 255), dpi_count: count, active_stage: int(s.active_stage, count), dpi,
      scroll_reversed: s.scroll_reversed === true, debounce_ms: int(s.debounce_ms, 255),
      extras: Object.fromEntries(extras.map(([k, n]) => [k, int(n, 0xffff, -0x8000)])),
    },
    buttons: v.buttons.map((b: unknown) => (need(Array.isArray(b) && b.length === 4), (b as unknown[]).map((x) => int(x, 255)) as Button)).map((b: Button) => (isMacro(b) ? KEEP : b)),
    ...(light ? { light } : {}),
    rate_hz: maybe(v.rate_hz, 0xffff),
    own_rate: v.own_rate === true,
    own_buttons: v.own_buttons === true,
  };
}
