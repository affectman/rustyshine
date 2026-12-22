# Rustyshine

[English](../../README.md) · [Русский](README.ru.md) · **简体中文** · [日本語](README.ja.md) · [Español](README.es.md) · [Deutsch](README.de.md)

Rustyshine 把 Windows、macOS 或 Linux 电脑的桌面、游戏和系统声音串流到 [Moonlight](https://moonlight-stream.org/) 和 [Rustylight](https://github.com/affectman/rustylight)。把主机装在运行应用的电脑上，把客户端装在你用来操控它们的设备上。Windows 是主要平台。macOS 和 Linux 主机是预览版：以 H.264 串流桌面、声音、键盘和鼠标，没有游戏目录、手柄和虚拟显示器。

![Rustyshine：向电视串流时的面板 Home 页面](../images/hero.png)

**文档：[affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/zh/)**——提供简体中文、英语、俄语、日语、西班牙语和德语版本。中文翻译借助 AI 完成，欢迎指正。

## Rustyshine 有何不同

- **远程桌面之后、登录界面上也能连接。** Windows 服务会显示登录界面，并在 RDP 之后把桌面送回控制台——这是 Moonlight 无法连接的常见原因。
- **按客户端模式创建的虚拟显示器，** 例如 MacBook 的 3024 × 1964、120 Hz。串流结束后显示器布局会恢复。
- **自有手柄驱动。** 支持 Xbox Series、DualShock 4 和 DualSense，带振动、体感、触摸板、灯条和自适应扳机，无需 ViGEmBus。
- **第一次就能连上。** Setup 会添加防火墙规则，面板的 **主页** 会显示还有什么妨碍连接。
- **说明串流为何卡顿：** 丢包、延迟突增、编码器跟不上或客户端解码器，并给出可以尝试的办法。
- **同一家族的客户端。** 适用于 Windows、macOS、Android、Android TV 和 LG 电视的 [Rustylight](https://github.com/affectman/rustylight) 增加了共享剪贴板、文件传输和把会话转移到另一台设备。
- **从 Sunshine 或 Apollo 迁移？** **查找此电脑上的游戏** 会带上它们的应用和封面：[迁移方法](https://affectman.github.io/rustyshine/zh/guides/next-to-sunshine/)。

## 快速开始

1. **安装主机。** 从 [Releases](https://github.com/affectman/rustyshine/releases) 下载适合你系统的文件：Windows 用 `Rustyshine-Setup.exe`，Apple Silicon 的 Mac 用 `Rustyshine-macos-arm64.zip`，带 GNOME Wayland 的 Ubuntu 用 `Rustyshine-linux-x64.tar.gz`。[各系统的详细步骤](https://affectman.github.io/rustyshine/zh/start/install/)
2. **打开面板。** Windows：托盘图标 → **Open panel**。macOS：菜单栏 → **Open Rustyshine Panel**。Linux：配置文件夹中 `panel-url` 文件里的链接。
3. **配对设备。** 在 Moonlight 中选择 Rustyshine，或者添加面板 **Home** 页面上显示的 IP 地址。输入客户端屏幕上的四位数字，然后点击 **Confirm PIN**。
4. **打开 Desktop。** 首次检查请使用 H.264、SDR、立体声和 1080p60。[首次连接](https://affectman.github.io/rustyshine/zh/start/first-connection/)

面板目前只有英语和俄语界面，所以这里的按钮名称用英语写出。

## 支持什么

| | Windows 11 x64 | Apple Silicon 上的 macOS 13+（预览版） | Ubuntu 24.04，GNOME Wayland（预览版） |
|---|---|---|---|
| 桌面、声音、键盘和鼠标 | 是 | 是 | 是 |
| 编码 | NVIDIA NVENC、AMD AMF、Intel Quick Sync | VideoToolbox | VA-API、NVENC 或 OpenH264 |
| 编解码器 | H.264、HEVC、AV1、HDR10、4:4:4 | H.264 | H.264 |
| 游戏目录、手柄、虚拟显示器、登录屏幕 | 是 | — | — |

[完整的兼容性表](https://affectman.github.io/rustyshine/zh/start/requirements/)

## 文档

- [常见问题](https://affectman.github.io/rustyshine/zh/start/faq/)：电视没有声音、APK 选错、SmartScreen、黑屏、卡顿。
- [控制面板](https://affectman.github.io/rustyshine/zh/panel/overview/)：Home、画质和预设、设备配置、游戏目录、远程面板。
- [指南](https://affectman.github.io/rustyshine/zh/guides/virtual-display/)：虚拟显示器、HDR10、清晰文字、手柄、声音、Windows 登录、在外串流。
- [参考](https://affectman.github.io/rustyshine/zh/reference/settings/)：所有设置、命令行、端口和文件。
- [故障排除](https://affectman.github.io/rustyshine/zh/troubleshooting/)：按症状检查什么。
- [开发者](https://affectman.github.io/rustyshine/zh/dev/build/)：构建、检查、代码结构、驱动。

网站的源码位于 [`website/`](../../website/)。

## 从源码构建

你需要稳定版 Rust（版本固定在 `rust-toolchain.toml` 中）、CMake、Python 3、Node.js 22.12+ 和 npm。在 Windows 上，于 Developer PowerShell 中运行：

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip 和 Rustyshine-Setup.exe
.\scripts\check.ps1            # 格式、Clippy、测试和文档网站
```

macOS、Linux 和驱动见[从源码构建](https://affectman.github.io/rustyshine/zh/dev/build/)。

## 参与贡献

欢迎提交问题报告、修复和翻译。请先阅读 [CONTRIBUTING.md](../../.github/CONTRIBUTING.md)：提交信息、pull request 和发布说明都用英语书写。请按照 [SECURITY.md](../../.github/SECURITY.md) 中的说明私下报告漏洞。所有参与者都遵守[行为准则](../../.github/CODE_OF_CONDUCT.md)。

## 许可证

Rustyshine 是自由软件，采用 [GNU General Public License v3.0 only](../../LICENSE) 许可证。第三方组件及其许可证列在 [THIRD-PARTY.md](../THIRD-PARTY.md) 中。

发布版本如何签名、谁批准签名、程序通过网络发送什么——见[代码签名政策](https://affectman.github.io/rustyshine/zh/about/code-signing/)（Code signing policy）。

Rustyshine 是一个独立项目，与 NVIDIA、Moonlight 项目和 Sunshine 项目没有关联，也未获得它们的认可。GameStream 是 NVIDIA Corporation 的商标。

## 致谢

- [Moonlight](https://moonlight-stream.org/)：它的客户端和协议代码让兼容的主机成为可能。
- [Sunshine](https://github.com/LizardByte/Sunshine) 和 [Moonshine](https://github.com/hgaiser/moonshine)：参考主机实现。
- [ViGEmBus](https://github.com/nefarius/ViGEmBus)：DualShock 4 报告的布局。
- [inputtino](https://github.com/games-on-whales/inputtino)：DualSense 报告的布局。
- [ar1stotel](https://github.com/ar1stotel)：在协议、面板和 Windows 服务方面的工作。
