# Wispmouse

**A lightweight mouse app, written in Rust.** Wispmouse lives in the Windows tray, watches your mouse battery so it
never dies on you mid-game, and replaces the heavy official apps that come with gaming mice: DPI, polling rate,
buttons, macros, lighting, custom cursors and more, for many brands, in one place.

<p align="center">
  <img src="docs/screenshots/main.png" alt="Wispmouse main window: stage DPI, polling rate, debounce and buttons" width="760">
</p>

### ⚡ Built to be light

Official mouse apps are often big Electron or .NET programs that sit in the background with hundreds of MB of RAM.
Wispmouse is written in **[Rust](https://www.rust-lang.org/)**, the fast, memory-safe language that more and more
software is moving to for exactly this reason, on top of **[Tauri](https://tauri.app/)** instead of a bundled browser.

| | Wispmouse |
|---|---|
| RAM in the tray | **~5 MB** |
| CPU in the tray | **~0.1 %** |
| Installer | **under 5 MB** |
| Background processes | **1** |

The settings window only exists while it is open; close it and the memory goes back to ~5 MB.
[How it stays this small](#ram-and-cpu).

### 🔋 Never get caught by a dead mouse

- **Battery level on the tray icon**, at a glance: yellow when it gets low, red when it's critical, blue while charging.
- **Low-battery alerts**: a popup at the levels you choose (20 % and 10 % by default), before the mouse dies.
- **Charge reminder** once a day at a time you pick, a **fully charged** popup, and an estimate of the hours left.
- **Battery saver**: lowers the polling rate by itself when the battery runs low, and restores it while charging.

### 🖱️ Custom cursors

Make your own Windows cursor set from `.cur`, `.ani` or `.png` files (or the built-in pictures), pick the size, and
apply it in one click. "Windows default" brings the normal cursors back at any time.

### And also

- **Free and open source, for good.** AGPL-3.0: no account, no ads, no telemetry, and no closed paid copies.
- **One app for many brands** instead of one heavy app per brand. See [Supported mice](#supported-mice).
- **Updates itself.** Install once; new versions arrive by themselves, like Discord.

🌐 **Website:** [wispmouse.rafliras.site](https://wispmouse.rafliras.site) · [guide](https://wispmouse.rafliras.site/guide/) · [supported mice](https://wispmouse.rafliras.site/mice/) · [FAQ](https://wispmouse.rafliras.site/faq/)
⬇️ **Download:** [wispmouse_setup.exe](https://github.com/raflirasss/WispMouse/releases/latest/download/wispmouse_setup.exe) · [all releases](https://github.com/raflirasss/WispMouse/releases)

> Wispmouse is unofficial and not affiliated with any mouse brand. See [Safety](#safety) and [Disclaimer](#disclaimer).

---

## How to use it (no technical knowledge needed)

1. **Download** [`wispmouse_setup.exe`](https://github.com/raflirasss/WispMouse/releases/latest/download/wispmouse_setup.exe) (always the latest version).
2. **Run it.** Windows may show *"Windows protected your PC"* because the installer is not signed with a paid
   certificate yet. Click **More info → Run anyway**. No administrator rights are needed.
3. **Close your mouse's official app** (Razer Synapse, G HUB, SteelSeries GG, Fantech, Press Play Hub, …).
   Two apps talking to the same mouse at once get in each other's way. Wispmouse waits politely while the official
   app is open.
4. **Find the Wispmouse icon in the tray**, at the bottom right next to the clock. If you don't see it, click the
   small `^` arrow and drag the icon out so it always shows. The icon shows your battery level.
5. **Left-click the icon** to open the settings window. Change what you like (DPI, polling rate, buttons, …), then
   press **Apply**. Wispmouse writes it to the mouse and reads it back to check it really changed.
6. **Right-click the icon** for quick switches: DPI stage, polling rate, presets, start with Windows, quit.

That's it. Wispmouse starts with Windows from now on, and when a new version is out, an **Update** button appears
in the window (and *Restart & update* in the tray menu). One click and it's done.

**Something not right?** Use **Undo** in the window to go back to your previous settings, or
[open an issue](https://github.com/raflirasss/WispMouse/issues) and tell us your mouse model and what happened.

## Supported mice

Wispmouse knows **more than 600 models from over 70 brands**. Search yours in the
**[full list on the website](https://wispmouse.rafliras.site/mice/)**, which also says what works on each mouse.

It talks to each mouse through a small *driver* written for it. Every driver is built from evidence (captures of the
real mouse, the official software, or the open-source [OpenMouse](https://github.com/OpenMouse-Project) drivers),
never from guesses.

**Beyond the basics:** settings plus button remapping, macros or lighting, depending on the mouse.

| Brand | Models |
|---|---|
| **Press Play** | Spirit V2 Wireless (3315), Spirit 3311, Spirit Pro 3395 Tanjiro, Spirit Pro 3950 (incl. Smokey Black), IRIS, IRIS v2, ICARUS V2, NOVA Ergo v2, ATLAS Lite, ATLAS 3315 |
| **ATK / VXE** | More than 130 models: ATK A9 (incl. A9 Air +), F1, X1, U2, Z1, Y9, Dragonfly F1, Duckbill, Ghost, PHANTOM and ZERO series, VXE R1, V3 and MAD R series |
| **Fantech** | Helios II, Helios II Pro, Helios II Pro S, Aria II, Aria II Pro, Aria E, Blake S, Blake Wireless, Kanata S, Crypto Wireless |
| **Razer** | Viper V4 Pro, Viper V4 HyperSpeed, Viper V3 Pro, Viper V3 HyperSpeed, Viper Mini, DeathAdder V4 Pro, DeathAdder V4 HyperSpeed, Basilisk V4 Pro |
| **Logitech** | PRO X Superlight, G PRO Wireless and G703, with their onboard memory |
| **SteelSeries** | Rival 700, Rival 710, Prime, Prime+, Prime Neo Noir, Prime Rainbow Six, Aerox 3 Wireless Gen 2 |
| **VortexSeries / Inno** | Ignix F1 V2, F3 V2, F5 V2, F7 V2, F7 PRO V2, R1 V2, Ignix Xtreme, Inno X1, Inno X3 Pro |
| **Rexus** | Daxa Air II, Air III, Air IV, Air IV Gen 2, Air Mini (wireless) |
| **Noir** | M1 Nex, M1 Lite, E1, S1 |
| **Glorious** | Model O / O-, Model D / D-, Model I, Model O Eternal |
| **AJAZZ** | AJ199 Max, AJ139 V2 series, AJ139P series, AJ179P V3 MC, AJAZZ Mouse (PAW3311, PAW3315) |
| **Dell** | MS900 (incl. Secure Link receiver) |
| **Microsoft** | Pro IntelliMouse |

**Basic settings:** DPI, polling rate and similar, depending on the mouse.

- **Logitech** (66 more): G PRO, PRO X Superlight 2, G102 / G203, G304 / G305, G502, G703 Hero, G903,
  MX Master, MX Anywhere, Lift and others.
- **Razer** (77 more): older Viper, DeathAdder, Basilisk, Naga, Cobra, Orochi, Mamba and others.
- **More brands:** 8BitDo, A4Tech Bloody, AJAZZ (other models), Angry Miao, AQIRYS, ASUS, Attack Shark, AULA, Cooler Master, Corsair,
  Cosmic Byte, CRDRAKO, Dareu, Darmoshark, Endgame Gear, Finalmouse, G-Wolves, GravaStar, HECATE, Hitscan, Huawei,
  HyperX, Incott, Keychron, Lamzu, LEOBOG, Lingbao, MCHOSE, moddo, Motospeed, Ninjutso, Orbital, Pulsar, Pwnage, Rapoo,
  RAWM, Redgear, Redragon, ROCCAT, Royal Kludge, Scyrox, Teevolution, Thermaltake, UtechSmart, Vancer, VAXEE, VGN,
  WALLHACK, WLMouse, Xiaomi, XINMENG, Zaopin, Zaunkoenig and others.

On about 60 models Wispmouse can only recognise the mouse for now, or show its battery level or current settings.
The full list marks them.

**Status:** tested on the real mouse and running well: Press Play Spirit V2 Wireless (Spirit 3315) and Spirit Pro 3395
Tanjiro, Noir M1 Nex, Logitech PRO X Superlight, ATK A9 Air +, Rexus Daxa Air IV Wireless, Inno X1 and Dell MS900. The
app marks them **SUPPORTED**. Most other drivers have not been tried on a real mouse yet. They only send proven commands, read changes back,
and roll back when they don't match. If you own one of these mice, your test report helps a lot.

Your mouse isn't listed? See [Add your own mouse](#add-your-own-mouse-everyone-is-welcome).

## Features

What a mouse can do depends on the mouse; the window only shows what yours supports.

- **Tray icon** with the battery level or the active DPI stage; yellow at 40 %, red at 20 %, blue while charging.
- **DPI** stages and the active stage, **polling rate**, **debounce**, **lift-off distance**, scroll direction,
  sensor options (angle snapping, ripple control, motion sync, …).
- **Button remapping**: mouse buttons, keyboard keys and shortcuts, media keys, DPI switching, macros.
- **Macros** recorded and stored on the mouse, or played by the PC for any mouse, and an **autoclicker** (software, or onboard on supported mice).
- **Lighting** effects, colours and brightness.
- **Onboard profiles**, and **save permanently** on mice that keep settings only until switched off.
- **Presets and per-app profiles**: settings that switch by themselves when a game or app is in front.
- **Several mice at once**: with two or more connected, click the mouse name at the top left to choose which one to set up.
- **Battery**: estimate of hours left, charge reminders, battery saver, charging and full-battery popups.
- **History and Undo**: your last settings changes, ready to restore.
- **Stats and tests**: clicks and distance per day, a double-click tester for worn switches.
- **Custom cursors.**
- **English and Indonesian.**

## RAM and CPU

Measured with Task Manager on Windows 11, mouse connected over its dongle.

| State | RAM | CPU |
|---|---|---|
| **In the tray (window closed)**, everyday use | **5.3 MB** | **0.1 %** |
| **Settings window open** | 146 MB | ~5 % |

The settings window is built only when you open it and removed completely when you close it. Everything that keeps
running (tray icon, mouse communication, popups, stats) is plain Rust: no browser in the background, no hooks, and
no busy polling.

## Add your own mouse (everyone is welcome)

Wispmouse wants to be **the universal, free mouse app for everyone**. No single person owns every mouse in the
world, so it grows one mouse at a time, from people like you who own one. If your mouse isn't supported yet, or
its driver is still beta, you can help, with or without coding skills:

- **Test a beta driver** on your mouse and report what works and what doesn't in an
  [issue](https://github.com/raflirasss/WispMouse/issues).
- **Request your mouse**: open an issue with the brand and model, the official app it uses, and its hardware ID
  (Device Manager → your mouse → Properties → Details → *Hardware Ids*, the `VID_xxxx&PID_xxxx` part).
- **Write a driver**: read [docs/driver-baru.md](docs/driver-baru.md) (how a driver is built) and the protocol notes
  in [docs/](docs/) for examples, then open a pull request.
- **Improve the app**: translations, UI, documentation, and bug fixes are all welcome.

Some of the developer notes in `docs/` are still in Indonesian; translations are welcome too.

Ground rules for drivers, so nobody's mouse gets hurt:

1. **Evidence first.** Every command comes from a capture of the real mouse or the official software. No guessing.
2. **Whitelist.** A driver can only send the frames it was built for; everything else is refused.
3. **Read back.** After every write, read the mouse again and roll back when it doesn't match.
4. **Never** firmware updates, DFU/bootloader, pairing, factory reset, or serial/ID writes.
5. **Beta until tested.** A new driver stays `verified: false` until someone tests it on the real mouse.

## Safety

- Wispmouse only sends commands proven from the official software or the real mouse, checked against a whitelist
  right before every write.
- Before the first write to a mouse, its current settings are backed up.
- Every change is read back; when the mouse doesn't hold what was sent, Wispmouse restores what it had.
- Firmware updates, DFU, pairing, factory reset and VID/PID/serial writes are **never** sent.
- Mice that share a hardware ID with another brand are only opened when their product name proves which mouse it is.
- Updates are signed; the app only installs an update signed with the project's key.

## Build from source

You need Rust (rustup, stable-msvc toolchain), Visual Studio Build Tools (C++), Node.js and WebView2.

```powershell
cd app
npm install
npx tauri build --no-bundle
```

The result is `app\src-tauri\target\release\wispmouse.exe`, a single file. For UI development with hot reload:
`npx tauri dev`, or `npm run dev` for a browser preview with sample mice (no mouse needed).

Tests (protocol frames are checked byte for byte against real captures):

```powershell
cd app\src-tauri
cargo test
```

### Releases (maintainers)

Pushing a version tag builds the signed installer on GitHub Actions and publishes it with the update manifest:

```powershell
git tag v1.0.1; git push --tags
```

Installed copies find the new version within a few hours and offer **Restart & update**. Ordinary commits ship nothing.

## Project layout

```
app/src-tauri/src/driver/    one driver per mouse family (protocol, whitelist, tests)
app/src-tauri/src/device/    HID worker (with device.rs): reconnects, command queue, battery checks
app/src-tauri/src/watch/     popups, battery saver, reminders, rules per app
app/src-tauri/src/commands/  what the window can ask for
app/src-tauri/src/startup.rs what happens once, when the app starts
app/src-tauri/src/tray.rs    tray icon (numbers drawn in code), tooltip, menu
app/src-tauri/src/update.rs  auto update
app/src/                     settings window (TypeScript, no framework), starts in main.ts
app/src/core/                state, limits of the mouse, types, calls to Rust
app/src/mouse/ buttons/      the Mouse and Buttons tabs, header and footer
app/src/pages/               the other tabs, one file each
app/src/widgets/             dialogs, dropdowns, tooltips, sounds
app/src/styles/              the look, listed in index.css (the order counts)
app/src/preview/             made-up mice for the browser preview, never in a build
docs/                        protocol notes and the driver guide
```

## License

Wispmouse is free software under the [GNU Affero General Public License v3.0 or later](LICENSE) (AGPL-3.0).

You may use, study, share and change it. If you share Wispmouse or a modified version, you must share its source
code under the same license, and that also holds when it is run as a network service. That keeps Wispmouse and everything built from it free and open for everyone; nobody
can turn it into a closed, paid product.

Copyright (C) 2026 raflirasss and Wispmouse contributors. Contributions are accepted under the same license.

Some mouse drivers are ported from [OpenMouse](https://github.com/OpenMouse-Project) (AGPL-3.0); each of those
files names its OpenMouse source at the top.

## Disclaimer

Wispmouse is an unofficial community project and is not affiliated with any mouse brand or chip maker. Brand and
product names belong to their owners and are used only to say which mice work. Protocols were worked out by reverse engineering for
interoperability. Although only proven commands are sent, you use Wispmouse at your own risk.
