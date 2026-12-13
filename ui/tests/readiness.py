"""Home and the first run say what the firewall does with the host: a device that
cannot connect gives no reason of its own."""
import copy
import unittest

from playwright.async_api import async_playwright, expect

from panel_fixture import HARDWARE, handler, mode, state

OBSTACLES = "What keeps devices from connecting"


def hardware(inbound):
    """The fixture's passport with a firewall verdict, or without one as an older
    capture worker reports it."""
    value = copy.deepcopy(HARDWARE)
    if inbound:
        value["report"]["firewall"] = dict(inbound=inbound, public_network=True)
    return value


class ReadinessTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        self.browser = await playwright.chromium.launch()
        self.addAsyncCleanup(self.browser.close)

    async def open(self, inbound, locale="en-US", **changes):
        page = await self.browser.new_page(locale=locale)
        await mode(page, "simple")
        await page.route("**/*", handler(lambda: state(**changes), [], None, hardware(inbound)))
        await page.goto("http://panel.test/")
        return page

    async def test_home_names_a_closed_firewall_and_is_silent_about_an_open_one(self):
        cases = (
            ("no_rule", "Windows Firewall has no permission for Rustyshine"),
            ("blocked", "Windows Firewall blocks Rustyshine"),
            ("allowed", None),
            ("open", None),
            (None, None),
        )
        for inbound, expected in cases:
            with self.subTest(inbound=inbound):
                page = await self.open(inbound)
                # The passport has arrived: the plate names its graphics card.
                await expect(page.locator(".plate-gpu")).to_have_text("NVIDIA GeForce RTX 3080 Ti")
                notices = page.get_by_role("list", name=OBSTACLES)
                if expected:
                    await expect(notices.get_by_role("alert")).to_have_count(1)
                    await expect(notices.get_by_role("alert")).to_contain_text(expected)
                else:
                    await expect(notices).to_have_count(0)
                await page.close()

    async def test_the_first_run_says_it_where_the_owner_waits_for_a_device(self):
        page = await self.open("no_rule", locale="ru-RU", clients=[], profiles={},
                               onboarding=dict(done=False))
        await page.get_by_role("button", name="Дальше").click()
        await page.get_by_role("button", name="Включить и продолжить").click()
        await expect(page.get_by_role("heading", name="Подключите устройство")).to_be_visible()
        notice = page.get_by_role("list", name="Что мешает подключению").get_by_role("alert")
        await expect(notice).to_contain_text("В брандмауэре Windows нет разрешения для Rustyshine")
        await expect(notice).to_contain_text("Rustyshine-Setup.exe")


if __name__ == "__main__":
    unittest.main()
