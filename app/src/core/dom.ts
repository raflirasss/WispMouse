// Small helpers for the page.

export const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
export const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

export const pad2 = (n: number) => String(n).padStart(2, "0");

/** A deep copy of plain data. */
export const clone = <T>(x: T): T => JSON.parse(JSON.stringify(x));
