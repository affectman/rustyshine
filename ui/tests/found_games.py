"""Games found on this PC join the catalog in one go; a save that fails keeps the sheet open with
its error and leaves only the games that are still missing."""
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect

from panel_fixture import handler, mode, state

FOUND = [
    dict(name=name, executable=rf"C:\Games\{name}\{name}.exe", args=[], working_directory=None,
         store="steam", cover=False)
    for name in ("First", "Second", "Third")
]


def game(sheet, name):
    return sheet.get_by_role("checkbox", name=f"{name} · Steam")


class FoundGamesTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        self.browser = await playwright.chromium.launch()
        self.addAsyncCleanup(self.browser.close)

    async def test_a_failed_save_keeps_the_error_and_the_games_still_missing(self):
        page = await self.browser.new_page(locale="en-US")
        await mode(page, "simple")
        posts, failing = [], {"Second"}

        def save(body):
            name = body["game"]["name"]
            return (400, {"error": "The catalog file is read-only"}) if name in failing else None

        serve = handler(lambda: state(capabilities=dict(state()["capabilities"], games=True)),
                        posts, {"/games/save": save})

        async def route(route, request=None):
            if urlsplit(route.request.url).path == "/games/found":
                return await route.fulfill(json={"games": FOUND})
            return await serve(route)

        await page.route("**/*", route)
        await page.goto("http://panel.test/#games")
        await page.get_by_role("button", name="Find games on this PC").click()
        sheet = page.get_by_role("dialog")
        await expect(game(sheet, "Second")).to_be_visible()
        await sheet.get_by_role("button", name="Add to catalog (3)").click()

        await expect(sheet.get_by_role("alert")).to_contain_text("Second: ")
        await expect(game(sheet, "First")).to_have_count(0)
        await expect(game(sheet, "Third")).to_be_checked()
        self.assertEqual([body["game"]["name"] for _, body in posts], ["First", "Second"])

        failing.clear()
        await sheet.get_by_role("button", name="Add to catalog (2)").click()
        await expect(sheet).to_be_hidden()
        self.assertEqual([body["game"]["name"] for _, body in posts], ["First", "Second", "Second", "Third"])
        await page.close()

    async def test_a_host_text_with_values_is_shown_in_the_page_language(self):
        # The host writes the warning in English with the names in it; a German page shows it
        # in German with the same names.
        page = await self.browser.new_page(locale="de-DE")
        await mode(page, "manual")
        text = ("A display is connected to a GPU other than the main one: LG runs on "
                "AMD Radeon(TM) Graphics and is encoded there, not on AMD Radeon RX 9070 XT")
        # An error the catalogs do not know stays whole: a short wording of the panel's own,
        # such as "driver {value}", is not taken for its beginning.
        unknown = "driver returned 0x80004005"
        capabilities = dict(state()["capabilities"], diagnostics=[text, unknown])
        await page.route("**/*", handler(lambda: state(capabilities=capabilities), []))
        await page.goto("http://panel.test/#settings")
        await expect(page.locator("#diagnostics")).to_contain_text(
            "Ein Bildschirm hängt nicht an der Hauptgrafikkarte: LG läuft auf AMD Radeon(TM) Graphics "
            "und wird dort kodiert, nicht auf AMD Radeon RX 9070 XT")
        await expect(page.locator("#diagnostics")).to_contain_text(unknown)
        await page.close()


if __name__ == "__main__":
    unittest.main()
