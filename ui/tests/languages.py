"""The panel speaks the documentation site's six languages: the browser's language picks one,
the picker keeps it, and a catalog the host cannot serve leaves the panel in English."""
import unittest

from playwright.async_api import async_playwright, expect

from panel_fixture import handler, mode, state


class LanguageTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        self.browser = await playwright.chromium.launch()
        self.addAsyncCleanup(self.browser.close)

    async def open(self, locale, catalogs=True, **changes):
        page = await self.browser.new_page(locale=locale)
        await mode(page, "simple")
        serve = handler(lambda: state(**changes), [], None)

        async def route(route, request=None):
            if not catalogs and "/i18n/" in route.request.url:
                return await route.fulfill(status=404, body="")
            return await serve(route)

        await page.route("**/*", route)
        await page.goto("http://panel.test/")
        return page

    async def test_the_browser_language_picks_the_panel_language(self):
        cases = (
            ("de-DE", "Qualität", "de"),
            ("es-MX", "Calidad", "es"),
            ("ja-JP", "画質", "ja"),
            ("zh-CN", "画质", "zh"),
            ("ru-RU", "Качество", "ru"),
            ("fr-FR", "Quality", "en"),
        )
        for locale, quality, code in cases:
            with self.subTest(locale=locale):
                page = await self.open(locale)
                await expect(page.get_by_role("link", name=quality, exact=True)).to_be_visible()
                await expect(page.locator("#language")).to_have_value(code)
                await expect(page.locator("html")).to_have_attribute("lang", code)
                await page.close()

    async def test_the_host_status_in_english_is_shown_in_the_page_language(self):
        # The host reports the reason in English; a Japanese page shows it in Japanese.
        page = await self.open("ja-JP", host_status=dict(kind="launch_failed", detail="The game file was not found"))
        await expect(page.get_by_text("起動に失敗しました: ゲームのファイルが見つかりません").first).to_be_visible()
        await page.close()

    async def test_a_chosen_language_stays_and_a_missing_catalog_falls_back_to_english(self):
        page = await self.open("en-US")
        await page.locator("#language").select_option("de")
        await expect(page.get_by_role("link", name="Qualität", exact=True)).to_be_visible()
        await page.reload()
        await expect(page.locator("#language")).to_have_value("de")
        await page.close()
        # An older host has no catalogs: the German page reads English, not Russian.
        page = await self.open("de-DE", catalogs=False)
        await expect(page.get_by_role("link", name="Quality", exact=True)).to_be_visible()
        await page.close()


if __name__ == "__main__":
    unittest.main()
