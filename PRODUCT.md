# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Rustyshine runs on a Windows, macOS or Linux PC. Its owner uses the **host panel** to control it. The panel is a web page served by the host itself: it opens from the tray, or remotely over HTTPS after the owner turns that on.

There are two kinds of owner:

- **The owner who wants it to just work.** They downloaded a release and installed it, and want their desktop or games on a laptop or TV. Terms like NVENC presets, FEC, VBV or the NV12 path mean nothing to them. Their jobs:
  - pair a device;
  - pick sensible quality;
  - see whether a stream is running and healthy.
- **The owner who tunes.** A player with a desktop GPU, for example an RTX 3080 Ti aiming at 1440p120 SDR in an online game. They want every encoder and network parameter, per-device overrides, and live session diagnostics.

## Product Purpose

Rustyshine streams a computer's desktop and games to Moonlight and to the sibling client Rustylight. The panel is where the owner:

- pairs devices with a PIN;
- sets host-wide and per-device stream behaviour;
- manages the Windows game catalog;
- watches the running session.

Success means a fresh owner reaches a working stream without reading about encoders. An expert can still reach any parameter.

## Positioning

Rustyshine is the host half of a host + client family. Rustylight is the client, and the panel belongs to the same family. Beyond what generic Sunshine-style admin pages offer, the host:

- analyses its own hardware: GPU, NVENC capabilities, displays, network link;
- can benchmark its encoder offscreen;
- uses those results to recommend a preset.

## Operating Context

- The local panel opens from the tray at `http://127.0.0.1:<base+1>/#access=<key>`. The remote panel uses HTTPS on a private LAN or VPN address, with a password.
- The browser polls `GET /state` every 2.5 s, and settings are saved through JSON POST routes.
- The page is served under a strict CSP:
  - `default-src 'self'`;
  - no inline styles or scripts;
  - no `data:` URIs.

  The UI is a single bundle: `index.html`, `panel.js`, `panel.css`, plus explicitly embedded files such as fonts.
- Moonlight or Rustylight chooses resolution, frame rate, codec and requested bitrate. The host controls:
  - the encoder (NVENC P1–P7, passes, spatial AQ, VBV, BGRA/NV12 input path);
  - FEC and the bitrate ceiling;
  - adaptive bitrate;
  - idle saving;
  - virtual or physical display per device;
  - input permissions, audio, network and the game catalog.
- Settings apply from the next connection unless stated otherwise.

## Capabilities and Constraints

- Windows hosts get NVIDIA NVENC (H.264, HEVC, HEVC Main10, HEVC 4:4:4, AV1), AMD AMF and Intel Quick Sync (H.264).
  - BGRA input, the NV12 shader and HEVC 4:4:4 require NVENC preset P3.
- macOS hosts use VideoToolbox H.264. Linux hosts use VA-API or OpenH264 H.264.
- Virtual displays come from Rustyshine Virtual Display, the IddCx driver Setup installs: a monitor in the client's mode, HDR10 included, for the length of the stream.
- Device profiles inherit the host settings and may override them.
- The panel speaks Russian and English: the Russian strings are the source in the code, and English is a translation (`ui/src/shared/i18n/en.json`). Russian strings run about 30% longer. The documentation site is written in English first and translated into Russian, Chinese, Japanese, Spanish and German.

## Brand Commitments

- **Binding (2026-11-30):** the panel must resemble the Rustylight client's visual language. The source of truth is `clients/launcher/ui/theme.slint` and `components.slint` in the Rustylight repository.
- The tray icon (Windows notification area, macOS menu bar) and the browser tab icon are the panel's amber chevron, the same mark as the panel logo (2026-12-01). The application icon of rustyshine.exe, Setup and the Rustylight client (Windows, macOS, Android, the TV banner) is the same chevron on a graphite tile. `scripts/render-mark.py` renders the raster copies of all of them.
- Voice: plain language that explains the unfamiliar in place, at the moment it matters. "·" separates metadata, "—" introduces an explanation, "…" marks actions that open a dialog, "×" in dimensions, units written out (Гц, Мбит/с).

## Evidence on Hand

The maintainers keep real measurements, for example a game at 1440p120 on an RTX 3080 Ti. They may be cited only with their conditions.

Never fabricate:

- latency claims versus Moonlight or Sunshine;
- benchmark numbers;
- game screenshots;
- cover art.

Placeholder covers use gradients and initials.

## Product Principles

1. A working stream first. Presets and a recommendation come before raw parameters, and every raw parameter stays reachable in the manual mode.
2. Show what the host actually detected and measured, and say plainly what a choice will change and what the client will get.
3. Never break a working setup silently. Re-analysis does not change saved device behaviour without the owner's action.
4. Host and client read as one family.

## Accessibility & Inclusion

- Visible focus everywhere, using the amber focus ring as in the client.
- Full keyboard operation.
- Layouts must not truncate Russian strings.
- `prefers-reduced-motion` is respected.
