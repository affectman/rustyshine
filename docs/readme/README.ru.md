# Rustyshine

[English](../../README.md) · **Русский** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [Español](README.es.md) · [Deutsch](README.de.md)

Rustyshine передаёт рабочий стол, игры и системный звук компьютера на Windows, macOS или Linux в [Moonlight](https://moonlight-stream.org/) и [Rustylight](https://github.com/affectman/rustylight). Установите хост на компьютер, где запущены приложения, а клиент — на устройство, с которого будете ими управлять. Основная платформа — Windows. Хосты для macOS и Linux — предварительные: рабочий стол, звук, клавиатура и мышь в H.264, без каталога игр, геймпадов и виртуального монитора.

![Rustyshine: главная панели во время трансляции на телевизор](../images/hero.png)

**Документация: [affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/ru/)** — на русском, английском, китайском, японском, испанском и немецком.

## Чем Rustyshine отличается

- **Подключается после удалённого рабочего стола и на экране входа.** Служба Windows показывает экран входа и возвращает рабочий стол на консоль после RDP — частая причина, по которой Moonlight не подключается.
- **Виртуальный монитор в режиме клиента,** например 3024 × 1964 при 120 Гц для MacBook. После стрима раскладка экранов возвращается.
- **Свой драйвер геймпадов.** Xbox Series, DualShock 4 и DualSense с вибрацией, датчиками движения, тачпадом, подсветкой и адаптивными курками, без ViGEmBus.
- **Работает с первого раза.** Setup сам добавляет правило брандмауэра, а **Главная** панели показывает, что ещё мешает подключению.
- **Объясняет, почему стрим тормозил:** потери пакетов, скачки задержки, отстающий кодировщик или декодер клиента — и что попробовать.
- **Клиент из той же семьи.** [Rustylight](https://github.com/affectman/rustylight) для Windows, macOS, Android, Android TV и телевизоров LG добавляет общий буфер обмена, передачу файлов и перенос сеанса на другое устройство.
- **Переходите с Sunshine или Apollo?** **Найти игры на этом ПК** перенесёт их приложения и обложки: [как переехать](https://affectman.github.io/rustyshine/ru/guides/next-to-sunshine/).

## Быстрый старт

1. **Установите хост.** Возьмите файл для своей системы в [Releases](https://github.com/affectman/rustyshine/releases): `Rustyshine-Setup.exe` для Windows, `Rustyshine-macos-arm64.zip` для Mac на Apple Silicon, `Rustyshine-linux-x64.tar.gz` для Ubuntu с GNOME Wayland. [Подробно для каждой системы](https://affectman.github.io/rustyshine/ru/start/install/)
2. **Откройте панель.** Windows — значок в трее → **Открыть панель**. macOS — строка меню → **Открыть панель Rustyshine**. Linux — ссылка из файла `panel-url` в папке профиля.
3. **Сопрягите устройство.** В Moonlight выберите Rustyshine или добавьте IP-адрес с **Главной** панели. Введите четыре цифры с экрана клиента и нажмите **Подтвердить PIN**.
4. **Откройте Desktop.** Для первой проверки — H.264, SDR, стерео и 1080p60. [Первое подключение](https://affectman.github.io/rustyshine/ru/start/first-connection/)

## Что поддерживается

| | Windows 11 x64 | macOS 13+ на Apple Silicon (предварительно) | Ubuntu 24.04, GNOME Wayland (предварительно) |
|---|---|---|---|
| Рабочий стол, звук, клавиатура и мышь | Да | Да | Да |
| Кодирование | NVIDIA NVENC, AMD AMF, Intel Quick Sync | VideoToolbox | VA-API, NVENC или OpenH264 |
| Кодеки | H.264, HEVC, AV1, HDR10, 4:4:4 | H.264 | H.264 |
| Каталог игр, геймпады, виртуальный монитор, экран входа | Да | — | — |

[Полная таблица совместимости](https://affectman.github.io/rustyshine/ru/start/requirements/)

## Документация

- [Частые вопросы](https://affectman.github.io/rustyshine/ru/start/faq/): нет звука на телевизоре, не тот APK, SmartScreen, чёрный экран, рывки.
- [Панель управления](https://affectman.github.io/rustyshine/ru/panel/overview/): Главная, качество и пресеты, профили устройств, каталог игр, удалённая панель.
- [Руководства](https://affectman.github.io/rustyshine/ru/guides/virtual-display/): виртуальный монитор, HDR10, чёткий текст, геймпады, звук, вход в Windows, работа вне дома.
- [Справочник](https://affectman.github.io/rustyshine/ru/reference/settings/): все настройки, командная строка, порты и файлы.
- [Диагностика](https://affectman.github.io/rustyshine/ru/troubleshooting/): что проверить по симптому.
- [Для разработчиков](https://affectman.github.io/rustyshine/ru/dev/build/): сборка, проверки, устройство кода, драйверы.

Исходники сайта — в папке [`website/`](../../website/).

## Сборка из исходников

Нужны стабильный Rust (версия закреплена в `rust-toolchain.toml`), CMake, Python 3, Node.js 22.12+ и npm. На Windows, из Developer PowerShell:

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip и Rustyshine-Setup.exe
.\scripts\check.ps1            # форматирование, Clippy, тесты и сайт документации
```

macOS, Linux и драйверы описаны в разделе [Сборка из исходников](https://affectman.github.io/rustyshine/ru/dev/build/).

## Участие

Сообщения об ошибках, исправления и переводы приветствуются. Сначала прочитайте [CONTRIBUTING.md](../../.github/CONTRIBUTING.md): коммиты, pull request и выпуски пишутся на английском. Об уязвимостях сообщайте закрыто, как описано в [SECURITY.md](../../.github/SECURITY.md). Все участники следуют [Кодексу поведения](../../.github/CODE_OF_CONDUCT.md).

## Лицензия

Rustyshine — свободная программа под лицензией [GNU General Public License v3.0 only](../../LICENSE). Сторонние компоненты и их лицензии перечислены в [THIRD-PARTY.md](../THIRD-PARTY.md).

Как подписываются выпуски, кто подтверждает подпись и что программы передают по сети — [Политика подписи кода](https://affectman.github.io/rustyshine/ru/about/code-signing/) (Code signing policy).

Rustyshine — независимый проект. Он не связан с NVIDIA, проектом Moonlight и проектом Sunshine и не одобрен ими. GameStream — товарный знак NVIDIA Corporation.

## Благодарности

- [Moonlight](https://moonlight-stream.org/): его клиенты и код протокола сделали возможным совместимый хост.
- [Sunshine](https://github.com/LizardByte/Sunshine) и [Moonshine](https://github.com/hgaiser/moonshine) — эталонные хосты.
- [ViGEmBus](https://github.com/nefarius/ViGEmBus) — за раскладку отчётов DualShock 4.
- [inputtino](https://github.com/games-on-whales/inputtino) — за раскладку отчётов DualSense.
- [ar1stotel](https://github.com/ar1stotel) — за работу над протоколом, панелью и службой Windows.
