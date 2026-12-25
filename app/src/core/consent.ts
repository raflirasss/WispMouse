// Some writes need the user's yes: macros the mouse can't show us, or a profile that may be overwritten. Rust refuses
// them with "... Setujui dulu ..."; this asks with Rust's own reason and sends the same command again as confirmed.
import { invoke } from "./api";
import { ask } from "../widgets/dialog";

export async function invokeAsking<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    const why = String(e);
    const at = why.indexOf("Setujui dulu");
    if (at < 0) throw e;
    if (!(await ask(why.slice(0, at).trim(), { title: "Lanjutkan?", ok: "Lanjutkan", danger: true }))) throw "Dibatalkan, tidak ada yang ditulis.";
    return invoke<T>(cmd, { ...args, confirmed: true });
  }
}
