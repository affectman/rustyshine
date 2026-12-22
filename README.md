# Rustyshine

**English** · [Русский](docs/readme/README.ru.md) · [简体中文](docs/readme/README.zh-CN.md) · [日本語](docs/readme/README.ja.md) · [Español](docs/readme/README.es.md) · [Deutsch](docs/readme/README.de.md)

Rustyshine streams the desktop, games and system sound of a Windows, macOS or Linux computer to [Moonlight](https://moonlight-stream.org/) and [Rustylight](https://github.com/affectman/rustylight). Install the host on the computer that runs your apps, and the client on the device you control them from. Windows is the main platform. The hosts for macOS and Linux are previews: the desktop, sound, keyboard and mouse in H.264, without the game catalog, gamepads and the virtual display.

![Rustyshine: the panel's Home during a stream to a TV](docs/images/hero.png)

**Documentation: [affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/en/)** — in English, Russian, Chinese, Japanese, Spanish and German.

## Why Rustyshine

- **Connects after Remote Desktop and at the sign-in screen.** The Windows service shows the sign-in screen and brings the desktop back to the console after RDP, a common reason Moonlight cannot connect.
- **A virtual display in the client's mode,** such as 3024 × 1964 at 120 Hz for a MacBook. The display layout comes back after the stream.
- **Its own gamepad driver.** Xbox Series, DualShock 4 and DualSense with rumble, motion, touchpad, light bar and adaptive triggers, without ViGEmBus.
- **Ready on the first try.** Setup adds the firewall rule, and the panel's **Home** shows what still stands in the way of a connection.
- **Says why a stream stuttered:** lost packets, latency that jumps, an encoder that falls behind or the client's decoder, and what to try.
- **A client of the same family.** [Rustylight](https://github.com/affectman/rustylight) for Windows, macOS, Android, Android TV and LG TVs adds a shared clipboard, file transfer and moving a session to another device.
- **Coming from Sunshine or Apollo?** **Find games on this PC** takes their apps and covers along: [moving over](https://affectman.github.io/rustyshine/en/guides/next-to-sunshine/).

## Quick start

1. **Install the host.** Download the file for your system from [Releases](https://github.com/affectman/rustyshine/releases): `Rustyshine-Setup.exe` for Windows, `Rustyshine-macos-arm64.zip` for a Mac with Apple Silicon, `Rustyshine-linux-x64.tar.gz` for Ubuntu with GNOME Wayland. [Step by step for each system](https://affectman.github.io/rustyshine/en/start/install/)
2. **Open the panel.** Windows: tray icon → **Open panel**. macOS: menu bar → **Open Rustyshine Panel**. Linux: the link from the `panel-url` file in the profile folder.
3. **Pair a device.** In Moonlight choose Rustyshine or add the IP address shown on the panel's **Home**. Enter the four digits from the client's screen and click **Confirm PIN**.
4. **Open Desktop.** For the first check use H.264, SDR, stereo and 1080p60. [First connection](https://affectman.github.io/rustyshine/en/start/first-connection/)

## What is supported

| | Windows 11 x64 | macOS 13+ on Apple Silicon (preview) | Ubuntu 24.04, GNOME Wayland (preview) |
|---|---|---|---|
| Desktop, sound, keyboard and mouse | Yes | Yes | Yes |
| Encoding | NVIDIA NVENC, AMD AMF, Intel Quick Sync | VideoToolbox | VA-API, NVENC or OpenH264 |
| Codecs | H.264, HEVC, AV1, HDR10, 4:4:4 | H.264 | H.264 |
| Game catalog, gamepads, virtual display, sign-in screen | Yes | — | — |

[The full compatibility table](https://affectman.github.io/rustyshine/en/start/requirements/)

## Documentation

- [Questions and answers](https://affectman.github.io/rustyshine/en/start/faq/): no sound on a TV, the wrong APK, SmartScreen, a black screen, stutters.
- [Control panel](https://affectman.github.io/rustyshine/en/panel/overview/): Home, quality and presets, device profiles, the game catalog, the remote panel.
- [Guides](https://affectman.github.io/rustyshine/en/guides/virtual-display/): the virtual display, HDR10, sharp text, gamepads, sound, Windows sign-in, streaming away from home.
- [Reference](https://affectman.github.io/rustyshine/en/reference/settings/): every setting, the command line, ports and files.
- [Troubleshooting](https://affectman.github.io/rustyshine/en/troubleshooting/): what to check for each symptom.
- [Developers](https://affectman.github.io/rustyshine/en/dev/build/): building, checks, the code layout, the drivers.

The site's sources are in [`website/`](website/).

## Building from source

You need stable Rust (pinned in `rust-toolchain.toml`), CMake, Python 3, Node.js 22.12+ and npm. On Windows, from a Developer PowerShell:

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip and Rustyshine-Setup.exe
.\scripts\check.ps1            # formatting, Clippy, tests and the documentation site
```

macOS, Linux and the drivers are covered in [Building from source](https://affectman.github.io/rustyshine/en/dev/build/).

## Contributing

Bug reports, fixes and translations are welcome. Read [CONTRIBUTING.md](.github/CONTRIBUTING.md) first: commits, pull requests and releases are written in English. Report vulnerabilities privately as described in [SECURITY.md](.github/SECURITY.md). Everyone taking part follows the [Code of Conduct](.github/CODE_OF_CONDUCT.md).

## License

Rustyshine is free software under the [GNU General Public License v3.0 only](LICENSE). Third-party components and their licenses are listed in [THIRD-PARTY.md](docs/THIRD-PARTY.md).

Code signing policy: how releases are signed, who approves a signature, and what the programs send over the network — [Code signing policy](https://affectman.github.io/rustyshine/en/about/code-signing/).

Rustyshine is an independent project. It is not affiliated with or endorsed by NVIDIA, the Moonlight project or the Sunshine project. GameStream is a trademark of NVIDIA Corporation.

## Acknowledgements

- [Moonlight](https://moonlight-stream.org/), whose clients and protocol code made a compatible host possible.
- [Sunshine](https://github.com/LizardByte/Sunshine) and [Moonshine](https://github.com/hgaiser/moonshine), the reference hosts.
- [ViGEmBus](https://github.com/nefarius/ViGEmBus), for the DualShock 4 report layout.
- [inputtino](https://github.com/games-on-whales/inputtino), for the DualSense report layout.
- [ar1stotel](https://github.com/ar1stotel), for work on the protocol, the panel and the Windows service.
