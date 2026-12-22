# Rustyshine

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [Español](README.es.md) · **Deutsch**

Rustyshine streamt Desktop, Spiele und Systemton eines Computers mit Windows, macOS oder Linux an [Moonlight](https://moonlight-stream.org/) und [Rustylight](https://github.com/affectman/rustylight). Installiere den Host auf dem Computer, auf dem deine Programme laufen, und den Client auf dem Gerät, von dem aus du sie steuerst. Die Hauptplattform ist Windows. Die Hosts für macOS und Linux sind eine Vorschau: Desktop, Ton, Tastatur und Maus in H.264, ohne Spielekatalog, Gamepads und virtuellen Monitor.

![Rustyshine: Home im Panel während eines Streams auf einen Fernseher](../images/hero.png)

**Dokumentation: [affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/de/)** — auf Deutsch, Englisch, Russisch, Chinesisch, Japanisch und Spanisch. Die deutsche Übersetzung wurde mit KI erstellt; Korrekturen sind willkommen.

## Was Rustyshine anders macht

- **Verbindet nach Remotedesktop und am Anmeldebildschirm.** Der Windows-Dienst zeigt den Anmeldebildschirm und holt den Desktop nach RDP auf die Konsole zurück – ein häufiger Grund, warum Moonlight keine Verbindung bekommt.
- **Ein virtueller Bildschirm im Modus des Clients,** etwa 3024 × 1964 bei 120 Hz für ein MacBook. Nach dem Stream kehrt die Bildschirmanordnung zurück.
- **Ein eigener Gamepad-Treiber.** Xbox Series, DualShock 4 und DualSense mit Vibration, Bewegungssensoren, Touchpad, Lightbar und adaptiven Triggern, ohne ViGEmBus.
- **Klappt beim ersten Versuch.** Setup legt die Firewall-Regel an, und die Seite **Start** des Panels zeigt, was einer Verbindung noch im Weg steht.
- **Sagt, warum ein Stream geruckelt hat:** verlorene Pakete, springende Latenz, ein Encoder, der nicht hinterherkommt, oder der Decoder des Clients – und was zu tun ist.
- **Ein Client aus derselben Familie.** [Rustylight](https://github.com/affectman/rustylight) für Windows, macOS, Android, Android TV und LG-Fernseher bringt eine gemeinsame Zwischenablage, Dateiübertragung und das Übergeben einer Sitzung an ein anderes Gerät.
- **Du kommst von Sunshine oder Apollo?** **Spiele auf diesem PC finden** übernimmt deren Apps und Titelbilder: [Umzug](https://affectman.github.io/rustyshine/de/guides/next-to-sunshine/).

## Schnellstart

1. **Installiere den Host.** Lade die Datei für dein System unter [Releases](https://github.com/affectman/rustyshine/releases) herunter: `Rustyshine-Setup.exe` für Windows, `Rustyshine-macos-arm64.zip` für einen Mac mit Apple Silicon, `Rustyshine-linux-x64.tar.gz` für Ubuntu mit GNOME Wayland. [Schritt für Schritt für jedes System](https://affectman.github.io/rustyshine/de/start/install/)
2. **Öffne das Panel.** Windows: Symbol im Infobereich → **Open panel**. macOS: Menüleiste → **Open Rustyshine Panel**. Linux: der Link aus der Datei `panel-url` im Profilordner.
3. **Kopple ein Gerät.** Wähle in Moonlight Rustyshine oder füge die IP-Adresse hinzu, die unter **Home** im Panel steht. Gib die vier Ziffern vom Bildschirm des Clients ein und klicke auf **Confirm PIN**.
4. **Öffne Desktop.** Nimm für die erste Prüfung H.264, SDR, Stereo und 1080p60. [Erste Verbindung](https://affectman.github.io/rustyshine/de/start/first-connection/)

Das Panel gibt es vorerst nur auf Englisch und Russisch, deshalb stehen die Namen der Schaltflächen auf Englisch.

## Was unterstützt wird

| | Windows 11 x64 | macOS 13+ auf Apple Silicon (Vorschau) | Ubuntu 24.04, GNOME Wayland (Vorschau) |
|---|---|---|---|
| Desktop, Ton, Tastatur und Maus | Ja | Ja | Ja |
| Kodierung | NVIDIA NVENC, AMD AMF, Intel Quick Sync | VideoToolbox | VA-API, NVENC oder OpenH264 |
| Codecs | H.264, HEVC, AV1, HDR10, 4:4:4 | H.264 | H.264 |
| Spielekatalog, Gamepads, virtueller Monitor, Anmeldebildschirm | Ja | — | — |

[Die vollständige Kompatibilitätstabelle](https://affectman.github.io/rustyshine/de/start/requirements/)

## Dokumentation

- [Fragen und Antworten](https://affectman.github.io/rustyshine/de/start/faq/): kein Ton auf dem Fernseher, das falsche APK, SmartScreen, ein schwarzer Bildschirm, Ruckeln.
- [Bedienfeld](https://affectman.github.io/rustyshine/de/panel/overview/): Home, Qualität und Voreinstellungen, Geräteprofile, der Spielekatalog, das Remote-Panel.
- [Anleitungen](https://affectman.github.io/rustyshine/de/guides/virtual-display/): der virtuelle Monitor, HDR10, scharfe Schrift, Gamepads, Ton, Windows-Anmeldung, Streaming von unterwegs.
- [Referenz](https://affectman.github.io/rustyshine/de/reference/settings/): alle Einstellungen, die Kommandozeile, Ports und Dateien.
- [Fehlerbehebung](https://affectman.github.io/rustyshine/de/troubleshooting/): was du je nach Symptom prüfst.
- [Entwickler](https://affectman.github.io/rustyshine/de/dev/build/): Build, Prüfungen, der Aufbau des Codes, die Treiber.

Die Quellen der Website liegen in [`website/`](../../website/).

## Aus dem Quellcode bauen

Du brauchst stabiles Rust (die Version ist in `rust-toolchain.toml` festgelegt), CMake, Python 3, Node.js 22.12+ und npm. Unter Windows, aus einer Developer PowerShell:

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip und Rustyshine-Setup.exe
.\scripts\check.ps1            # Formatierung, Clippy, Tests und die Dokumentationswebsite
```

macOS, Linux und die Treiber sind unter [Aus dem Quellcode bauen](https://affectman.github.io/rustyshine/de/dev/build/) beschrieben.

## Mitwirken

Fehlerberichte, Korrekturen und Übersetzungen sind willkommen. Lies zuerst [CONTRIBUTING.md](../../.github/CONTRIBUTING.md): Commits, Pull Requests und Versionen werden auf Englisch geschrieben. Melde Sicherheitslücken vertraulich, wie in [SECURITY.md](../../.github/SECURITY.md) beschrieben. Alle Beteiligten halten sich an den [Verhaltenskodex](../../.github/CODE_OF_CONDUCT.md).

## Lizenz

Rustyshine ist freie Software unter der [GNU General Public License v3.0 only](../../LICENSE). Komponenten Dritter und ihre Lizenzen stehen in [THIRD-PARTY.md](../THIRD-PARTY.md).

Wie Versionen signiert werden, wer eine Signatur freigibt und was die Programme über das Netzwerk senden: [Richtlinie zur Codesignatur](https://affectman.github.io/rustyshine/de/about/code-signing/) (Code signing policy).

Rustyshine ist ein unabhängiges Projekt. Es steht in keiner Verbindung zu NVIDIA, dem Moonlight-Projekt oder dem Sunshine-Projekt und wird von ihnen nicht unterstützt. GameStream ist eine Marke der NVIDIA Corporation.

## Danksagungen

- [Moonlight](https://moonlight-stream.org/), dessen Clients und Protokollcode einen kompatiblen Host möglich gemacht haben.
- [Sunshine](https://github.com/LizardByte/Sunshine) und [Moonshine](https://github.com/hgaiser/moonshine), die Referenz-Hosts.
- [ViGEmBus](https://github.com/nefarius/ViGEmBus), für den Aufbau der DualShock-4-Reports.
- [inputtino](https://github.com/games-on-whales/inputtino), für den Aufbau der DualSense-Reports.
- [ar1stotel](https://github.com/ar1stotel), für die Arbeit an Protokoll, Panel und Windows-Dienst.
