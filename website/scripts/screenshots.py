"""Screenshots of the host panel for the documentation, in every language the panel speaks.

The panel is served from ui/dist with the browser tests' fixture (ui/tests/panel_fixture.py),
so nothing here touches a real host: device names, GPUs and numbers are the fixture's.

    npm --prefix ui run build
    python website/scripts/screenshots.py            # every language
    python website/scripts/screenshots.py en         # one language

The files land in website/src/assets/screenshots/<lang>/<scene>.png.
"""
import asyncio
import copy
import sys
from pathlib import Path

from playwright.async_api import async_playwright

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "ui" / "tests"))
from panel_fixture import HARDWARE, handler, mode, state  # noqa: E402

OUT = ROOT / "website" / "src" / "assets" / "screenshots"
# The panel's own languages, the site's six: Russian is its source.
LANGUAGES = {"ru": "ru-RU", "en": "en-US", "de": "de-DE", "es": "es-ES", "ja": "ja-JP", "zh": "zh-CN"}
VIEWPORT = dict(width=1280, height=800)

GAME = dict(name="World of Warcraft", executable=r"C:\Games\World of Warcraft\_retail_\Wow.exe",
            args=[], working_directory=None)

# The fixture's placeholder CPU name would read as a bug on a documentation page.
PASSPORT = copy.deepcopy(HARDWARE)
PASSPORT["report"]["system"]["cpu"] = "AMD Ryzen 7 5800X3D"


def games_state():
    value = state()
    value["settings"]["games"] = [GAME]
    value["capabilities"]["games"] = True
    value["app_ids"] = {GAME["name"]: 1}
    value["game_approvals"] = [True]
    return value


# scene name -> (panel mode, URL hash, state, optional action after load).
# There is deliberately no running-session scene: its gauges would show made-up latencies.
SCENES = {
    "home": ("simple", "", state, None),
    "pairing": ("simple", "", lambda: state(pending="attempt", pending_label="iPad · Moonlight"), None),
    "quality": ("simple", "#quality", state, None),
    "settings-simple": ("simple", "#settings", state, None),
    "settings-encoding": ("manual", "#settings/encoding", state, None),
    "device": ("manual", "", state, "device"),
    "welcome": ("simple", "#welcome", lambda: state(onboarding=dict(done=False)), None),
    "games": ("manual", "#games", games_state, None),
}


async def shoot(browser, lang, locale, name, scene):
    panel_mode, hash_, make_state, action = scene
    context = await browser.new_context(viewport=VIEWPORT, device_scale_factor=1.25, locale=locale,
                                        color_scheme="dark", reduced_motion="reduce")
    page = await context.new_page()
    await page.add_init_script(f"localStorage.setItem('rustyshine-language', '{lang}')")
    await mode(page, panel_mode)
    await page.route("**/*", handler(make_state, [], None, PASSPORT))
    await page.goto("http://panel.test/" + hash_)
    await page.wait_for_load_state("networkidle")
    if action == "device":
        await page.locator("#clients").get_by_role("button", name="MacBook").click()
    await page.wait_for_timeout(400)
    target = OUT / lang / f"{name}.png"
    target.parent.mkdir(parents=True, exist_ok=True)
    await page.screenshot(path=target)
    await context.close()
    print(target.relative_to(ROOT))


async def main(wanted):
    async with async_playwright() as playwright:
        browser = await playwright.chromium.launch()
        for lang in wanted:
            for name, scene in SCENES.items():
                await shoot(browser, lang, LANGUAGES[lang], name, scene)
        await browser.close()


if __name__ == "__main__":
    langs = sys.argv[1:] or list(LANGUAGES)
    unknown = [lang for lang in langs if lang not in LANGUAGES]
    if unknown:
        sys.exit(f"The panel has no language {', '.join(unknown)}; it speaks {', '.join(LANGUAGES)}.")
    asyncio.run(main(langs))
