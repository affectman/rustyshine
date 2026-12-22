# Rustyshine

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · **日本語** · [Español](README.es.md) · [Deutsch](README.de.md)

Rustyshine は、Windows、macOS、Linux のコンピューターのデスクトップ、ゲーム、システムの音を [Moonlight](https://moonlight-stream.org/) と [Rustylight](https://github.com/affectman/rustylight) にストリーミングします。アプリを動かすコンピューターにホストを、操作に使うデバイスにクライアントをインストールします。主な対象は Windows です。macOS と Linux のホストはプレビュー版で、H.264 でのデスクトップ、音声、キーボード、マウスに対応し、ゲームカタログ、ゲームパッド、仮想ディスプレイはありません。

![Rustyshine：テレビへのストリーミング中のパネルの Home](../images/hero.png)

**ドキュメント：[affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/ja/)**（日本語、英語、ロシア語、中国語、スペイン語、ドイツ語）。日本語訳は AI を使って作られています。修正を歓迎します。

## Rustyshine の特長

- **リモート デスクトップの後やサインイン画面でも接続できます。** Windows サービスがサインイン画面を表示し、RDP の後にデスクトップをコンソールへ戻します。RDP は Moonlight が接続できないよくある原因です。
- **クライアントのモードに合わせた仮想ディスプレイ。** たとえば MacBook なら 3024 × 1964、120 Hz。ストリームが終わると画面の配置は元に戻ります。
- **独自のゲームパッド ドライバー。** Xbox Series、DualShock 4、DualSense に対応し、振動、モーション センサー、タッチパッド、ライトバー、アダプティブ トリガーが使えます。ViGEmBus は不要です。
- **最初からつながります。** Setup がファイアウォールの規則を追加し、パネルの **ホーム** が接続を妨げているものを表示します。
- **ストリームがカクついた理由を示します。** パケット損失、遅延の急増、追いつかないエンコーダー、クライアントのデコーダーなどと、試すべきことを表示します。
- **同じファミリーのクライアント。** Windows、macOS、Android、Android TV、LG テレビ向けの [Rustylight](https://github.com/affectman/rustylight) で、クリップボードの共有、ファイル転送、別のデバイスへのセッションの引き継ぎが使えます。
- **Sunshine や Apollo から乗り換えますか？** **この PC のゲームを探す** でアプリとカバー画像を引き継げます: [移行の手順](https://affectman.github.io/rustyshine/ja/guides/next-to-sunshine/)。

## クイックスタート

1. **ホストをインストールします。** [Releases](https://github.com/affectman/rustyshine/releases) から自分のシステム用のファイルを取得します：Windows は `Rustyshine-Setup.exe`、Apple Silicon の Mac は `Rustyshine-macos-arm64.zip`、GNOME Wayland の Ubuntu は `Rustyshine-linux-x64.tar.gz`。[システムごとの手順](https://affectman.github.io/rustyshine/ja/start/install/)
2. **パネルを開きます。** Windows：トレイのアイコン → **Open panel**。macOS：メニューバー → **Open Rustyshine Panel**。Linux：プロファイルフォルダーの `panel-url` ファイルにあるリンク。
3. **デバイスをペアリングします。** Moonlight で Rustyshine を選ぶか、パネルの **Home** に表示された IP アドレスを追加します。クライアントの画面に出た 4 桁の数字を入力し、**Confirm PIN** をクリックします。
4. **Desktop を開きます。** 最初の確認には H.264、SDR、ステレオ、1080p60 を使います。[初めての接続](https://affectman.github.io/rustyshine/ja/start/first-connection/)

パネルは今のところ英語とロシア語だけなので、ボタンの名前は英語で書いています。

## 対応状況

| | Windows 11 x64 | Apple Silicon の macOS 13+（プレビュー版） | Ubuntu 24.04、GNOME Wayland（プレビュー版） |
|---|---|---|---|
| デスクトップ、音、キーボードとマウス | はい | はい | はい |
| エンコード | NVIDIA NVENC、AMD AMF、Intel Quick Sync | VideoToolbox | VA-API、NVENC、OpenH264 |
| コーデック | H.264、HEVC、AV1、HDR10、4:4:4 | H.264 | H.264 |
| ゲームカタログ、ゲームパッド、仮想ディスプレイ、サインイン画面 | はい | — | — |

[互換性の完全な表](https://affectman.github.io/rustyshine/ja/start/requirements/)

## ドキュメント

- [よくある質問](https://affectman.github.io/rustyshine/ja/start/faq/)：テレビで音が出ない、APK の選び間違い、SmartScreen、真っ黒な画面、カクつき。
- [コントロールパネル](https://affectman.github.io/rustyshine/ja/panel/overview/)：Home、画質とプリセット、デバイスプロファイル、ゲームカタログ、リモートパネル。
- [ガイド](https://affectman.github.io/rustyshine/ja/guides/virtual-display/)：仮想ディスプレイ、HDR10、くっきりした文字、ゲームパッド、音、Windows のサインイン、外出先からのストリーミング。
- [リファレンス](https://affectman.github.io/rustyshine/ja/reference/settings/)：すべての設定、コマンドライン、ポート、ファイル。
- [トラブルシューティング](https://affectman.github.io/rustyshine/ja/troubleshooting/)：症状ごとに確認すること。
- [開発者向け](https://affectman.github.io/rustyshine/ja/dev/build/)：ビルド、チェック、コードの構成、ドライバー。

サイトのソースは [`website/`](../../website/) にあります。

## ソースからのビルド

安定版の Rust（バージョンは `rust-toolchain.toml` で固定）、CMake、Python 3、Node.js 22.12 以降、npm が必要です。Windows では Developer PowerShell から：

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip と Rustyshine-Setup.exe
.\scripts\check.ps1            # フォーマット、Clippy、テスト、ドキュメントサイト
```

macOS、Linux、ドライバーについては[ソースからのビルド](https://affectman.github.io/rustyshine/ja/dev/build/)をご覧ください。

## 貢献

バグ報告、修正、翻訳を歓迎します。まず [CONTRIBUTING.md](../../.github/CONTRIBUTING.md) をお読みください。コミット、pull request、リリースは英語で書きます。脆弱性は [SECURITY.md](../../.github/SECURITY.md) の手順に従って非公開で報告してください。参加者は全員[行動規範](../../.github/CODE_OF_CONDUCT.md)に従います。

## ライセンス

Rustyshine は [GNU General Public License v3.0 only](../../LICENSE) のもとで配布されるフリーソフトウェアです。サードパーティのコンポーネントとそのライセンスは [THIRD-PARTY.md](../THIRD-PARTY.md) にあります。

リリースの署名方法、署名を承認する人、プログラムがネットワークに送るもの：[コード署名ポリシー](https://affectman.github.io/rustyshine/ja/about/code-signing/)（Code signing policy）。

Rustyshine は独立したプロジェクトです。NVIDIA、Moonlight プロジェクト、Sunshine プロジェクトとは関係がなく、それらの承認も受けていません。GameStream は NVIDIA Corporation の商標です。

## 謝辞

- [Moonlight](https://moonlight-stream.org/)：そのクライアントとプロトコルのコードのおかげで、互換性のあるホストを作ることができました。
- [Sunshine](https://github.com/LizardByte/Sunshine) と [Moonshine](https://github.com/hgaiser/moonshine)：参照となるホスト。
- [ViGEmBus](https://github.com/nefarius/ViGEmBus)：DualShock 4 のレポートの配置。
- [inputtino](https://github.com/games-on-whales/inputtino)：DualSense のレポートの配置。
- [ar1stotel](https://github.com/ar1stotel)：プロトコル、パネル、Windows サービスへの貢献。
