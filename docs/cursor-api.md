# Custom cursor (Kursor tab): plan for the Rust side

The UI in `app/src/pages/cursor.ts` is done and runs on the mock (`app/src/preview/mock.ts`). The Rust side is `app/src-tauri/src/cursor.rs`.
These are the decisions from the UI review (2026-12-15), so the backend matches what the window expects.
Changes after the REA analysis of the installed "Custom Cursor" app (`docs/custom-cursor-analysis.md`) are marked **[changed 2026-12-15]**.

## Commands (all return `CursorState` except import)

| Command | Arguments | What it does |
|---|---|---|
| `cursor_state` | none | Lists sets (built-in first), `active`, and `size` |
| `cursor_import` | `name`, `data` (base64) | Checks and stores the source file and returns a `CursorImg` |
| `cursor_save` | `set` | Saves a user set (built-in ids are refused) |
| `cursor_delete` | `id` | If `id` is the active set, first resets to the Windows default, then deletes. Built-in ids are refused |
| `cursor_apply` | `id` | Writes every role to `HKCU\Control Panel\Cursors`, then calls `SystemParametersInfo(SPI_SETCURSORS)`, then loads each role at `CursorBaseSize` with `SetSystemCursor` |
| `cursor_reset` | none (an extra `id` from the UI is ignored) | Back to the Windows default (Aero) cursors. `active` becomes null |
| `cursor_size` | `size` | Writes `CursorBaseSize` (32..256). If a set is active, re-applies it. Otherwise reloads the current Windows cursors at the new size |

## Rules

- **Nothing runs while idle.**
  - Wispmouse does work only on apply, reset or size. After that Windows draws the cursor by itself, so the UI shows no RAM/CPU warning.
  - **[changed 2026-12-15]** No timer, rotation, background server or Run-key entry for cursors (Custom Cursor runs all of these).
- **Default = Windows Aero.**
  - "Bawaan Windows" restores the standard scheme, not a backup of the user's old scheme. This is the user's choice.
  - **[changed 2026-12-15]** The values are the system scheme from `HKLM\…\Control Panel\Cursors\Default`:
    - `%SystemRoot%\cursors\aero_*.cur/.ani` for most roles
    - `IBeam` and `Crosshair` are **empty strings** (the built-in system cursors, as Windows itself writes them)
    - `(Default)` = `Windows Aero`
    - `Scheme Source` = 2
    - `CursorBaseSize` is kept (size is its own setting)
  - On apply, a role that the set leaves empty gets the Aero default value. Every role is written each time, so switching sets never leaves an old file in the registry.
  - **[changed 2026-12-15]** "Every role" means the 12 UI roles plus `Help`, `NWPen`, `UpArrow`, `Person`, `Pin`. These five always get their Aero value, so no other scheme's file is left behind.
  - On apply, `Scheme Source` = 0 and `(Default)` = "" (no named scheme).
  - Wispmouse writes no marker value of its own into the key.
- **Apply = registry, then `SPI_SETCURSORS`, then a load pass. [changed 2026-12-15]**
  - The registry plus `SPI_SETCURSORS(0, NULL, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE)` is what lasts after sign-out.
  - The load pass makes the size take effect at once. For every role with a file, call `LoadImageW(path, IMAGE_CURSOR, size, size, LR_LOADFROMFILE)`, then `SetSystemCursor(h, OCR_*)`. Do not use `LR_SHARED`, and do not call `DestroyCursor` afterwards: the system owns the handle. Custom Cursor gets this wrong.
  - Applied files are written under new names each time (`applied-<n>-<Role>.cur`). Older ones are deleted after the new ones are live.
- **Do not trust the webview.**
  - Rust makes the stored file names (`src-<n>.<ext>`). **[changed 2026-12-15]** The UI makes the id of a new set (`set-<base36>`). Rust accepts only `set-[a-z0-9]{1,24}`, and never a built-in id.
  - On save, accept only bare file names that Rust created itself in its own cursor folder: no separators, no `..`, and the file must exist. Built-in images (`bi-<theme>-<Role>.cur`) are accepted when they name a real built-in, so "Buat salinan" works.
  - Read `w`, `h` and `kind` from the file, not from the JSON.
  - Clamp the hotspot to the image size.
  - Name: trimmed, control characters removed, at most 60 characters, not empty.
- **Hotspot and size are applied when the .cur is built.**
  - `cursor_import` stores only the source. Apply builds the final `.cur` from the source plus the hotspot.
  - **[changed 2026-12-15]** PNG and built-in images become a **multi-size .cur** with entries at 32, 48, 64, 96 and 128 px (32-bit BGRA DIB, alpha). The hotspot is scaled to each entry. Windows then picks the entry nearest to `CursorBaseSize`, the same way the Custom Cursor packs work (20 entries, 23–192 px).
    - A non-square PNG is padded on the right and bottom to a square.
    - Downscaling uses area averaging. Upscaling uses nearest neighbour, so pixel art stays sharp.
  - For an imported multi-size `.cur`, the image data is kept and only the hotspot fields are rewritten. The hotspot is scaled from the largest entry (the one `w`/`h` describe) to every other entry.
  - `.ani` is kept as it is, with its own hotspot. The UI hides the X/Y editor for `.ani`. `w`/`h` come from its first frame.
- **Previews.**
  - Keep data URLs out of the stored JSON. Send them in `cursor_state` only, and from `cursor_import`.
    - PNG: the PNG itself.
    - `.cur`: `data:image/x-icon`, as in the mock.
    - Built-in: a 32 px PNG.
  - The UI already treats `preview: null` as "no picture" (it shows `.ani`).
  - **[changed 2026-12-15]** `tauri.conf.json` CSP needs `img-src 'self' data:`. Without it the webview blocks every preview (the mock never hit this because the Vite preview has no CSP).
- **Clean up.**
  - After every save and delete, delete files in the cursor folder that no set uses any more. These come from cleared roles, discarded drafts and replaced images.
  - **[changed 2026-12-15]** Files imported during this run that are not saved yet are kept until the app closes, because the draft that uses them may still be open. Discarded drafts are cleaned on the next save or delete after a restart.
- **Built-in sets** ship as shapes rendered from the drawings in `mock.ts` (`SHAPES` × `THEMES`): Wisp hijau, Salju, Tinta, Neon pink, Langit, Stabilo. They are read-only. The user changes one through "Buat salinan".
  - **[changed 2026-12-15]** The shapes ship as 12 two-tone PNGs (`app/src-tauri/cursors/shape-<Role>.png`, fill = red, outline = blue, 128 px), made by `tools/cursor-shapes.py`. Rust recolours them per theme.
- **Uninstall.** The uninstaller calls the same reset, so Windows goes back to its default cursors. Not wired yet: the installer comes last.
  - **[changed 2026-12-15]** It must reset every role, unlike the Custom Cursor cleaner, which resets only Arrow and Hand.
- **Stale `active`.** If `active` points to a set that no longer exists, report null. The UI also falls back to "Bawaan Windows".

## Storage

`<app config dir>/cursors/`:
- `sets.json`: `{ active, size, sets: [{ id, name, roles: { Role: { file, kind, hotspot, w, h } } }], applied: [files] }`
- `src-*`: imported sources
- `applied-*`: the files the registry points to now
