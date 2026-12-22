# Rustyshine

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · **Español** · [Deutsch](README.de.md)

Rustyshine transmite el escritorio, los juegos y el sonido del sistema de un equipo con Windows, macOS o Linux a [Moonlight](https://moonlight-stream.org/) y [Rustylight](https://github.com/affectman/rustylight). Instala el host en el equipo donde se ejecutan tus aplicaciones y el cliente en el dispositivo desde el que las controlas. La plataforma principal es Windows. Los hosts para macOS y Linux son versiones preliminares: escritorio, sonido, teclado y ratón en H.264, sin catálogo de juegos, mandos ni pantalla virtual.

![Rustyshine: la página Home del panel durante una transmisión a un televisor](../images/hero.png)

**Documentación: [affectman.github.io/rustyshine](https://affectman.github.io/rustyshine/es/)**, en español, inglés, ruso, chino, japonés y alemán. La traducción al español se hizo con IA; las correcciones son bienvenidas.

## Qué tiene de distinto Rustyshine

- **Conecta después del Escritorio remoto y en la pantalla de inicio de sesión.** El servicio de Windows muestra la pantalla de inicio de sesión y devuelve el escritorio a la consola después de RDP, un motivo habitual por el que Moonlight no conecta.
- **Una pantalla virtual en el modo del cliente,** por ejemplo 3024 × 1964 a 120 Hz para un MacBook. Después del stream vuelve la disposición de pantallas.
- **Su propio controlador de mandos.** Xbox Series, DualShock 4 y DualSense con vibración, sensores de movimiento, panel táctil, barra de luz y gatillos adaptativos, sin ViGEmBus.
- **Funciona a la primera.** Setup añade la regla del firewall, y el **Inicio** del panel muestra lo que todavía impide la conexión.
- **Explica por qué el stream fue a tirones:** paquetes perdidos, latencia que salta, un codificador que se queda atrás o el decodificador del cliente, y qué probar.
- **Un cliente de la misma familia.** [Rustylight](https://github.com/affectman/rustylight) para Windows, macOS, Android, Android TV y televisores LG añade portapapeles compartido, transferencia de archivos y el paso de una sesión a otro dispositivo.
- **¿Vienes de Sunshine o Apollo?** **Buscar juegos en este PC** se trae sus aplicaciones y portadas: [cómo pasar](https://affectman.github.io/rustyshine/es/guides/next-to-sunshine/).

## Inicio rápido

1. **Instala el host.** Descarga el archivo para tu sistema desde [Releases](https://github.com/affectman/rustyshine/releases): `Rustyshine-Setup.exe` para Windows, `Rustyshine-macos-arm64.zip` para un Mac con Apple Silicon, `Rustyshine-linux-x64.tar.gz` para Ubuntu con GNOME Wayland. [Paso a paso para cada sistema](https://affectman.github.io/rustyshine/es/start/install/)
2. **Abre el panel.** Windows: icono de la bandeja → **Open panel**. macOS: barra de menús → **Open Rustyshine Panel**. Linux: el enlace del archivo `panel-url` en la carpeta del perfil.
3. **Empareja un dispositivo.** En Moonlight elige Rustyshine o añade la dirección IP que aparece en **Home** del panel. Escribe los cuatro dígitos de la pantalla del cliente y haz clic en **Confirm PIN**.
4. **Abre Desktop.** Para la primera prueba usa H.264, SDR, estéreo y 1080p60. [Primera conexión](https://affectman.github.io/rustyshine/es/start/first-connection/)

Por ahora el panel solo está en inglés y ruso, así que los nombres de los botones aparecen en inglés.

## Qué se admite

| | Windows 11 x64 | macOS 13+ en Apple Silicon (preliminar) | Ubuntu 24.04, GNOME Wayland (preliminar) |
|---|---|---|---|
| Escritorio, sonido, teclado y ratón | Sí | Sí | Sí |
| Codificación | NVIDIA NVENC, AMD AMF, Intel Quick Sync | VideoToolbox | VA-API, NVENC u OpenH264 |
| Códecs | H.264, HEVC, AV1, HDR10, 4:4:4 | H.264 | H.264 |
| Catálogo de juegos, mandos, pantalla virtual, pantalla de inicio de sesión | Sí | — | — |

[La tabla completa de compatibilidad](https://affectman.github.io/rustyshine/es/start/requirements/)

## Documentación

- [Preguntas y respuestas](https://affectman.github.io/rustyshine/es/start/faq/): sin sonido en el televisor, el APK equivocado, SmartScreen, pantalla negra, tirones.
- [Panel de control](https://affectman.github.io/rustyshine/es/panel/overview/): Home, calidad y preajustes, perfiles de dispositivos, el catálogo de juegos, el panel remoto.
- [Guías](https://affectman.github.io/rustyshine/es/guides/virtual-display/): la pantalla virtual, HDR10, texto nítido, mandos, sonido, inicio de sesión en Windows, transmitir fuera de casa.
- [Referencia](https://affectman.github.io/rustyshine/es/reference/settings/): todos los ajustes, la línea de comandos, puertos y archivos.
- [Solución de problemas](https://affectman.github.io/rustyshine/es/troubleshooting/): qué comprobar según el síntoma.
- [Desarrolladores](https://affectman.github.io/rustyshine/es/dev/build/): compilación, comprobaciones, la estructura del código, los controladores.

Las fuentes del sitio están en [`website/`](../../website/).

## Compilar desde el código fuente

Necesitas Rust estable (la versión está fijada en `rust-toolchain.toml`), CMake, Python 3, Node.js 22.12+ y npm. En Windows, desde una Developer PowerShell:

```powershell
.\scripts\package.ps1          # target/package/Rustyshine-windows-x64.zip y Rustyshine-Setup.exe
.\scripts\check.ps1            # formato, Clippy, pruebas y el sitio de documentación
```

macOS, Linux y los controladores se explican en [Compilar desde el código fuente](https://affectman.github.io/rustyshine/es/dev/build/).

## Contribuir

Los informes de errores, las correcciones y las traducciones son bienvenidos. Lee primero [CONTRIBUTING.md](../../.github/CONTRIBUTING.md): los commits, los pull requests y las versiones se escriben en inglés. Informa de las vulnerabilidades en privado como se describe en [SECURITY.md](../../.github/SECURITY.md). Todas las personas que participan siguen el [Código de conducta](../../.github/CODE_OF_CONDUCT.md).

## Licencia

Rustyshine es software libre bajo la [GNU General Public License v3.0 only](../../LICENSE). Los componentes de terceros y sus licencias están en [THIRD-PARTY.md](../THIRD-PARTY.md).

Cómo se firman las versiones, quién aprueba una firma y qué envían los programas por la red: [Política de firma de código](https://affectman.github.io/rustyshine/es/about/code-signing/) (Code signing policy).

Rustyshine es un proyecto independiente. No está afiliado a NVIDIA, al proyecto Moonlight ni al proyecto Sunshine, ni cuenta con su respaldo. GameStream es una marca comercial de NVIDIA Corporation.

## Agradecimientos

- [Moonlight](https://moonlight-stream.org/), cuyos clientes y código del protocolo hicieron posible un host compatible.
- [Sunshine](https://github.com/LizardByte/Sunshine) y [Moonshine](https://github.com/hgaiser/moonshine), los hosts de referencia.
- [ViGEmBus](https://github.com/nefarius/ViGEmBus), por la disposición de los informes del DualShock 4.
- [inputtino](https://github.com/games-on-whales/inputtino), por la disposición de los informes del DualSense.
- [ar1stotel](https://github.com/ar1stotel), por su trabajo en el protocolo, el panel y el servicio de Windows.
