# Rustyshine

**English** · [Русский](docs/readme/README.ru.md) · [简体中文](docs/readme/README.zh-CN.md) · [日本語](docs/readme/README.ja.md) · [Español](docs/readme/README.es.md) · [Deutsch](docs/readme/README.de.md)

Rustyshine streams the desktop, games and system sound of a Windows, macOS or Linux computer to [Moonlight](https://moonlight-stream.org/) and [Rustylight](https://github.com/affectman/rustylight). Install the host on the computer that runs your apps, and the client on the device you control them from.

![The Rustyshine panel: Home with the address for Moonlight, the GPU and paired devices](docs/images/panel-home.png)

**Documentation: [affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/en/)** — in English, Russian, Chinese, Japanese, Spanish and German.

## Quick start

1. **Install the host.** Download the file for your system from [Releases](https://github.com/affectman/rustyshine/releases): `Rustyshine-Setup.exe` for Windows, `Rustyshine-macos-arm64.zip` for a Mac with Apple Silicon, `Rustyshine-linux-x64.tar.gz` for Ubuntu with GNOME Wayland. [Step by step for each system](https://affectman.github.io/rustyshine/en/start/install/)
2. **Open the panel.** Windows: tray icon → **Open panel**. macOS: menu bar → **Open Rustyshine Panel**. Linux: the link from the `panel-url` file in the profile folder.
3. **Pair a device.** In Moonlight choose Rustyshine or add the IP address shown on the panel's **Home**. Enter the four digits from the client's screen and click **Confirm PIN**.
4. **Open Desktop.** For the first check use H.264, SDR, stereo and 1080p60. [First connection](https://affectman.github.io/rustyshine/en/start/first-connection/)

## What is supported

| | Windows 11 x64 | macOS 13+ on Apple Silicon | Ubuntu 24.04, GNOME Wayland |
|---|---|---|---|
| Desktop, sound, keyboard and mouse | Yes | Yes | Yes |
| Encoding | NVIDIA NVENC, AMD AMF, Intel Quick Sync | VideoToolbox | VA-API, NVENC or OpenH264 |
| Codecs | H.264, HEVC, AV1, HDR10, 4:4:4 | H.264 | H.264 |
| Game catalog, gamepads, virtual display, sign-in screen | Yes | — | — |

[The full compatibility table](https://affectman.github.io/rustyshine/en/start/requirements/)

## Documentation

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
- [ar1stotel](https://github.com/ar1stotel), for work on the protocol, the panel and the Windows service.
