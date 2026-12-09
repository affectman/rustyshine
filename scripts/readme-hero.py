"""Render the README pictures: each app in its real interface, in English, on the family's ground.

Rustyshine: the panel's Home during a session, captured in Chromium with the browser tests'
fixture (ui/tests/panel_fixture.py). The session's numbers are those of a real one: 2560 × 1440 at
120 Hz, HEVC on NVENC, 57 Mbps, capture to network p95 10.4 ms (an Android TV, 2026-11-22).

Rustylight (--rustylight <checkout>): the launcher's home wall, drawn by Slint's software renderer
from sample data in the ignored test binding::readme::readme_home, which this script runs. The
sample computers carry open-source games and no cover art.

Each picture is laid out as HTML with the panel's own fonts and rendered by Chromium at 2x.
Needs ui/dist (`npm run build` in ui), `pip install playwright` and
`python -m playwright install chromium`; with --rustylight also cargo.

--social <dir> writes the repositories' social preview cards instead: the same picture at
1280 × 640 with the product's name beside the icon and 40 px clear of the edges, as
<dir>/rustyshine-social-preview.png and rustylight-social-preview.png.
GitHub has no API for them: Settings → General → Social preview → Edit → Upload an image.

Usage: python scripts/readme-hero.py [--rustylight ../rustylight] [--social target/social]
"""
import argparse
import asyncio
import base64
import subprocess
import sys
from string import Template
from pathlib import Path

from playwright.async_api import async_playwright

ROOT = Path(__file__).resolve().parents[1]
UI = ROOT / "ui"
FONTS = UI / "dist/fonts"
sys.path.insert(0, str(UI / "tests"))
from panel_fixture import HARDWARE, handler, mode, state  # noqa: E402

AMBER = ("#FFB547", "#FFB547")
MOONLIGHT = ("#EEF3FF", "#7DA2FF")

SESSION = state(
    clients=["tv", "mac", "phone"],
    profiles={"tv": dict(name="Living room TV", display=""), "mac": dict(name="MacBook", display=""),
              "phone": dict(name="Phone", display="")},
    host_status=dict(kind="streaming", width=2560, height=1440, fps=120, codec="HEVC"),
    session=dict(active=True, client="tv", application="Desktop", width=2560, height=1440, fps=120,
                 codec="HEVC", bitrate=57_000_000, requested_bitrate=57_000_000, bitrate_limit_mbps=0,
                 fec_percent=20, encoder="NVENC", nvenc_preset=1, nvenc_input="NV12",
                 nvenc_nv12_actual="shader", screen="",
                 metrics=dict(send_fps=99.3, video_udp_bps=33_900_000, update_fps=90.4, p95_ms=10.4,
                              source_to_ready_p95_ms=9.4, ready_to_queue_p95_ms=0.9, queue_p95_ms=0.0,
                              dequeue_to_first_send_p95_ms=0.0, send_p95_ms=0.3, attempted=0, sent=0,
                              send_errors=0, waiting_for_idr=0, data_packets=0, parity_packets=0,
                              wire_bytes=0),
                 production=dict(skipped_before_encode=0, queue_drops=0)),
)

APPS = {
    "rustyshine": dict(
        accent=AMBER, glow="255 181 71", second="255 93 79",
        title=["Your PC,", "on every screen"],
        lead="Stream the desktop, games and sound of a Windows, macOS or Linux computer "
             "to Moonlight and Rustylight.",
        chips=["H.264 · HEVC · AV1 · HDR10", "Windows · macOS · Linux", "Free and open source"],
    ),
    "rustylight": dict(
        accent=MOONLIGHT, glow="125 162 255", second="238 243 255",
        title=["Pick up where", "you left off"],
        lead="A GameStream client for Rustyshine and Sunshine: your desktop and games on "
             "Windows, macOS, Android, Android TV and LG TVs.",
        chips=["Windows · macOS · Android · webOS", "Gamepad and TV remote", "Free and open source"],
    ),
}

PAGE = """<!doctype html><meta charset="utf-8"><style>
@font-face{font-family:F;font-weight:400;src:url(/fonts/fira-sans-400.woff2)}
@font-face{font-family:F;font-weight:500;src:url(/fonts/fira-sans-500.woff2)}
@font-face{font-family:XC;font-weight:700;src:url(/fonts/fira-sans-xc-700.woff2)}
*{box-sizing:border-box;margin:0}
html,body{width:1200px;height:600px;overflow:hidden}
body{position:relative;background:
 radial-gradient(55% 75% at 80% 32%,rgb(${glow}/.20),transparent 70%),
 radial-gradient(40% 55% at 8% 100%,rgb(${second}/.07),transparent 70%),
 linear-gradient(180deg,#0f1219,#0b0e13);color:#f6f3ec;font-family:F,sans-serif}
.copy{position:absolute;left:64px;top:50%;transform:translateY(-50%);width:400px}
.brand{display:flex;align-items:center;gap:20px}
.icon{width:72px;height:72px;filter:drop-shadow(0 10px 18px rgb(0 0 0/.55))}
.name{font-family:XC,sans-serif;font-weight:700;font-size:44px;letter-spacing:.01em}
h1{font-family:XC,sans-serif;font-weight:700;font-size:58px;line-height:.95;letter-spacing:-.005em;
 text-transform:uppercase;margin-top:28px;white-space:nowrap}
p{color:#b5b9c2;font-size:18.5px;line-height:1.45;margin-top:20px}
.chips{display:flex;flex-wrap:wrap;gap:8px;margin-top:26px}
.chips span{font-weight:500;font-size:13.5px;color:#d6d2ca;padding:6px 12px;border:1px solid #2a3140;
 border-radius:99px;background:rgb(21 25 34/.7)}
.window{position:absolute;left:500px;top:50%;transform:translateY(-50%);width:636px;border-radius:14px;overflow:hidden;
 background:#151922;border:1px solid #2a3140;
 box-shadow:0 40px 90px rgb(0 0 0/.65),0 0 0 1px rgb(255 255 255/.03),0 0 120px rgb(${glow}/.10)}
.bar{height:26px;display:flex;align-items:center;gap:7px;padding-left:12px;background:#151922;
 border-bottom:1px solid #222836}
.bar i{width:9px;height:9px;border-radius:50%;background:#3a4150}
.window img{display:block;width:100%}
${extra}</style>
<div class="copy">
 <div class="brand"><svg class="icon" viewBox="0 0 48 48"><defs>
  <linearGradient id="t" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1F2430"/><stop offset="1" stop-color="#0B0E13"/></linearGradient>
  <linearGradient id="c" gradientUnits="userSpaceOnUse" x1="24" y1="16.74" x2="24" y2="34.14"><stop offset="0" stop-color="${apex}"/><stop offset="1" stop-color="${feet}"/></linearGradient></defs>
  <rect width="48" height="48" rx="9.6" fill="url(#t)"/>
  <rect x=".15" y=".15" width="47.7" height="47.7" rx="9.45" fill="none" stroke="#2A3140" stroke-width=".3"/>
  <path d="M12.04,34.14L24,16.74L35.96,34.14" fill="none" stroke="url(#c)" stroke-width="3.92" stroke-linecap="round" stroke-linejoin="round"/>
 </svg>${name}</div>
 <h1>${title}</h1>
 <p>${lead}</p>
 <div class="chips">${chips}</div>
</div>
<div class="window"><div class="bar"><i></i><i></i><i></i></div><img src="data:image/png;base64,${shot}"></div>
"""


async def capture_panel(browser) -> bytes:
    # Tall enough for the whole row of device cards under the session.
    page = await browser.new_page(locale="en-US", viewport=dict(width=1440, height=1170), device_scale_factor=2)
    await page.add_init_script("localStorage.setItem('rustyshine-language', 'en')")
    await mode(page, "simple")
    await page.route("**/*", handler(lambda: SESSION, [], None, HARDWARE))
    await page.goto("http://panel.test/")
    await page.wait_for_timeout(1500)
    shot = await page.screenshot()
    await page.close()
    return shot


async def compose(browser, app: str, shot: bytes, out: Path, social: bool = False) -> None:
    spec = APPS[app]
    html = Template(PAGE).substitute(
        glow=spec["glow"], second=spec["second"], apex=spec["accent"][0], feet=spec["accent"][1],
        # A link preview is small: the card names the product, the README has its own heading.
        name=f'<span class="name">{app.upper()}</span>' if social else "",
        # GitHub asks for 40 px clear of a card's edges: a smaller window keeps its frame inside.
        extra=".window{width:600px;left:520px}" if social else "",
        title="<br>".join(spec["title"]), lead=spec["lead"],
        chips="".join(f"<span>{chip}</span>" for chip in spec["chips"]),
        shot=base64.b64encode(shot).decode(),
    )
    scale = 1280 / 1200 if social else 2
    page = await browser.new_page(viewport=dict(width=1200, height=600), device_scale_factor=scale)

    async def serve(route):
        path = route.request.url.split("hero.test", 1)[1]
        if path.startswith("/fonts/"):
            return await route.fulfill(path=FONTS / path.removeprefix("/fonts/"))
        return await route.fulfill(body=html, content_type="text/html")

    await page.route("**/*", serve)
    await page.goto("http://hero.test/")
    await page.evaluate("document.fonts.ready")
    await page.wait_for_timeout(300)
    out.parent.mkdir(parents=True, exist_ok=True)
    await page.screenshot(path=str(out))
    await page.close()
    print(f"{out}: {out.stat().st_size} bytes")


def launcher_home(checkout: Path) -> bytes:
    subprocess.run(
        ["cargo", "test", "-p", "rustylight-launcher", "--lib", "readme_home", "--",
         "--ignored", "--exact", "binding::readme::readme_home"],
        cwd=checkout, check=True)
    return (checkout / "target/readme/launcher-home.png").read_bytes()


async def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--rustylight", type=Path, help="Rustylight checkout to write its picture into")
    parser.add_argument("--social", type=Path, metavar="DIR",
                        help="write the social preview cards into DIR instead of the README pictures")
    args = parser.parse_args()
    if not (UI / "dist/index.html").is_file():
        sys.exit("ui/dist is missing: run `npm run build` in ui first")

    def target(app: str, repo: Path) -> Path:
        return args.social / f"{app}-social-preview.png" if args.social else repo / "docs/images/hero.png"

    async with async_playwright() as playwright:
        browser = await playwright.chromium.launch()
        social = bool(args.social)
        await compose(browser, "rustyshine", await capture_panel(browser), target("rustyshine", ROOT), social)
        if args.rustylight:
            await compose(browser, "rustylight", launcher_home(args.rustylight),
                          target("rustylight", args.rustylight), social)
        await browser.close()


if __name__ == "__main__":
    asyncio.run(main())
