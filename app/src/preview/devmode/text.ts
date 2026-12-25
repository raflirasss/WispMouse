// Small helpers of the dev panel.
export const byName = (a: string, b: string) => a.localeCompare(b, "id", { numeric: true, sensitivity: "base" });

/** Letters and digits only, for searching. */
export const fold = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

/** The colours the app gave its popups (set_osd_look). */
export const osdColors = () => ((window as unknown as { osdLook?: Record<string, string> }).osdLook ?? {}) as Record<string, string>;
