"""Browser regressions for the redesigned panel: modes, presets, the hardware
passport with the encoder test, and the first-run wizard."""
import copy
import re
import unittest

from playwright.async_api import async_playwright, expect

from panel_fixture import BALANCE, HARDWARE, handler, mode, state


class RedesignTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        browser = await playwright.chromium.launch()
        self.addAsyncCleanup(browser.close)
        self.page = await browser.new_page(locale="ru-RU")
        self.posts = []

    async def post(self, path, action):
        """Run an action and wait until the panel has sent its POST."""
        async with self.page.expect_request(lambda r: r.method == "POST" and r.url.endswith(path)):
            await action
        await self.page.wait_for_timeout(50)
        return self.posts[-1]

    async def open(self, current, hash_="", replies=None, hardware=None, panel_mode="simple"):
        await mode(self.page, panel_mode)
        await self.page.route("**/*", handler(current, self.posts, replies, hardware))
        await self.page.goto("http://panel.test/" + hash_)

    async def test_simple_mode_hides_tuning_sections_and_search_offers_the_switch(self):
        await self.open(lambda: state(), "#settings")
        nav = self.page.get_by_role("navigation", name="Разделы настроек")
        await expect(nav.get_by_role("link")).to_have_text(["Экран и звук", "Ввод и права", "Сеть", "Обновления"])
        await self.page.locator("#searchSettings").fill("Пресет производительности")
        await expect(self.page.get_by_text("Ещё найдено в режиме «Вручную»: Кодирование.")).to_be_visible()
        await self.page.get_by_role("button", name="Переключить").last.click()
        await expect(self.page.get_by_role("radio", name="Вручную")).to_have_attribute("aria-checked", "true")
        await expect(self.page.get_by_role("combobox", name="Пресет производительности")).to_be_visible()
        await self.page.reload()
        await expect(self.page.get_by_role("radio", name="Вручную")).to_have_attribute("aria-checked", "true")
        await expect(nav.get_by_role("link", name="Кодирование")).to_be_visible()

    async def test_host_preset_applies_with_previous_and_reports_a_conflict(self):
        replies = {"/settings/preset": (409, {"error": "Настройки изменились в другой вкладке"})}
        await self.open(lambda: state(), "#quality", replies)
        current = self.page.locator(".preset.open")
        await expect(current.get_by_text("Используется для всех устройств без своего пресета")).to_be_visible()
        games = self.page.locator('[data-preset="games"]')
        await expect(games).to_contain_text("Рекомендуем")
        await games.click()
        await self.post("/settings/preset", self.page.get_by_role("button", name="Включить «Игры»").click())
        await expect(self.page.locator(".presets").get_by_role("alert")).to_have_text(
            "Настройки изменились в другой вкладке")
        self.assertEqual(self.posts[-1], ("/settings/preset", {"id": "games", "previous": BALANCE}))
        await expect(self.page.locator(".preset-why")).to_contain_text("DELL работает на 165 Гц")

    async def test_home_shows_the_address_of_the_home_network_before_a_vpn(self):
        current = state()
        current["network"]["interfaces"] = [
            dict(address="10.8.0.2", name="Tunnel"), dict(address="192.168.56.1", name="vEthernet"),
            dict(address="192.168.1.120", name="Ethernet")]
        hardware = copy.deepcopy(HARDWARE)
        # A tunnel that takes all traffic holds the default route as well.
        hardware["report"]["network"] = [
            dict(name="Tunnel", description="WireGuard Tunnel", kind="vpn", up=True, link_mbps=None,
                 addresses=["10.8.0.2"], default_route=True, carries_bind=True),
            dict(name="vEthernet", description="Hyper-V", kind="virtual", up=True, link_mbps=10000,
                 addresses=["192.168.56.1"], default_route=False, carries_bind=False),
            dict(name="Ethernet", description="Fixture NIC", kind="ethernet", up=True, link_mbps=2500,
                 addresses=["192.168.1.120"], default_route=False, carries_bind=False)]
        await self.open(lambda: current, hardware=hardware)
        await expect(self.page.locator(".plate-address")).to_have_text(["192.168.1.120", "10.8.0.2"])
        await self.page.get_by_role("button", name="Подключить устройство").first.click()
        await expect(self.page.locator(".guide-address:visible")).to_have_text("192.168.1.120")

    async def test_custom_settings_show_a_custom_card_that_leads_to_the_encoder(self):
        custom = state()
        custom["tuning"]["host"]["current"] = None
        await self.open(lambda: custom, "#quality", panel_mode="manual")
        card = self.page.locator(".preset.custom")
        await expect(card).to_have_class(re.compile(r"(^| )open( |$)"))
        await card.get_by_role("button", name="Открыть параметры кодирования").click()
        await expect(self.page).to_have_url("http://panel.test/#settings/encoding")
        await expect(self.page.get_by_role("heading", name="Кодирование", exact=True)).to_be_visible()

    async def test_device_presets_from_the_quality_page_and_the_device_sheet(self):
        await self.open(lambda: state(), "#quality")
        await self.post("/profile/preset", self.page.get_by_role("combobox", name="MacBook").select_option("wifi"))
        self.assertEqual(self.posts[-1], ("/profile/preset", {
            "fingerprint": "mac", "id": "wifi", "previous": {"name": "MacBook", "display": ""}}))
        await self.page.goto("http://panel.test/#home")
        await self.page.locator("#clients").get_by_role("button", name="MacBook").click()
        sheet = self.page.locator("dialog.sheet[open]")
        await expect(sheet.locator('[data-preset="inherit"]')).to_have_attribute("aria-checked", "true")
        await expect(sheet.locator('[data-preset="inherit"]')).to_contain_text("Баланс")
        await sheet.locator('[data-preset="games"]').click()
        await self.post("/profile/preset",
                        sheet.get_by_role("button", name="Включить для этого устройства").click())
        self.assertEqual(self.posts[-1][1]["id"], "games")
        await self.post("/profile", sheet.get_by_role("radio", name="Виртуальный экран").click())
        self.assertEqual(self.posts[-1][0], "/profile")
        self.assertTrue(self.posts[-1][1]["profile"]["virtual_monitor"])

    async def test_passport_and_encoder_test_start_progress_and_cancel(self):
        current = state()
        await self.open(lambda: current, "#quality")
        await expect(self.page.locator(".gpu-name")).to_have_text("NVIDIA GeForce RTX 3080 Ti")
        await expect(self.page.locator(".spec")).to_contain_text("DELL S2721DGF · 2560 × 1440 · 144 Гц")
        await expect(self.page.locator(".spec")).to_contain_text("до 165 Гц")
        await expect(self.page.locator(".chip.on")).to_have_text(["H.264", "HEVC", "HDR10"])
        await self.post("/hardware/test", self.page.get_by_role("button", name="Проверить кодирование").click())
        self.assertEqual(self.posts[-1], ("/hardware/test", {}))
        current["hardware_test"] = dict(state="running", available=False, unavailable_reason=None,
                                        progress=dict(done=2, total=14, label="HEVC 1440p120 · P3 · async"),
                                        elapsed_ms=4000, error=None)
        await expect(self.page.locator(".test-progress")).to_contain_text("2 / 14")
        await self.post("/hardware/test/cancel", self.page.get_by_role("button", name="Отменить").click())
        self.assertEqual(self.posts[-1], ("/hardware/test/cancel", {}))

    @staticmethod
    def measured():
        def row(group, label, detail, p95, budget, verdict, **extra):
            return dict(group=group, label=label, detail=detail, p95_us=p95, budget_us=budget,
                        verdict=verdict, **extra)
        hardware = copy.deepcopy(HARDWARE)
        hardware["test"] = dict(state="stale", stale_reason="Драйвер обновлён: 566.36 → 572.16",
                                completed_at_ms=1764500000000, steps=5, rows=[
                                    row("modes", "1440p120 · HEVC", "P3, шейдер NV12", 5900, 8333, "fits"),
                                    row("modes", "2160p60 · HEVC", "P3", 15000, 16666, "tight"),
                                    row("modes", "1440p120 · AV1", "P3", 9000, 8333, "over"),
                                    row("presets", "P1", "1440p120 · HEVC", 3500, 8333, "fits"),
                                    row("options", "Адаптивное квантование", "1440p120 · HEVC · P1", 0, 8333,
                                        "failed", error="A frame took 160 ms to encode")])
        return hardware

    async def test_encoder_test_results_and_the_streaming_block(self):
        streaming = state(hardware_test=dict(
            state="idle", available=False, unavailable_reason="Идёт трансляция: проверка заняла бы тот же кодировщик",
            progress=None, elapsed_ms=0, error=None))
        await self.open(lambda: streaming, "#quality", hardware=self.measured())
        main = self.page.locator(".test-table:not(.compact)")
        await expect(main.locator(".test-verdict")).to_have_text(["с запасом", "впритык", "не успевает"])
        await expect(self.page.locator(".test .block-head .hint")).to_contain_text("замеров: 5")
        await expect(self.page.locator(".notice")).to_contain_text("Драйвер обновлён: 566.36 → 572.16")
        await expect(self.page.get_by_role("button", name="Проверить ещё раз")).to_be_disabled()
        await expect(self.page.get_by_text("Идёт трансляция: проверка заняла бы тот же кодировщик")).to_be_visible()
        # The other measurements wait behind "Все замеры" in the simple mode.
        more = self.page.locator(".test-more")
        await expect(more.locator(".test-table.compact").first).to_be_hidden()
        await more.get_by_text("Все замеры").click()
        await expect(more.get_by_role("heading")).to_have_text(["Пресеты кодировщика", "Настройки качества"])
        await expect(more.locator("tr.fits")).to_contain_text("P1")
        failed = more.locator("tr.failed")
        await expect(failed.locator(".test-value")).to_have_text("—")
        await expect(failed.locator(".test-verdict")).to_have_text("не удалось")
        await expect(failed.locator(".test-error")).to_have_text("A frame took 160 ms to encode")

    async def test_the_manual_mode_opens_every_measurement(self):
        await self.open(lambda: state(), "#quality", hardware=self.measured(), panel_mode="manual")
        await expect(self.page.locator(".test-more .test-table.compact").first).to_be_visible()

    async def test_wizard_recommends_applies_and_finishes(self):
        current = state(onboarding=dict(done=False), clients=[], profiles={})
        await self.open(lambda: current)
        await expect(self.page.get_by_role("heading", name="Знакомимся с компьютером")).to_be_visible()
        await expect(self.page.locator(".meet")).to_contain_text("NVIDIA GeForce RTX 3080 Ti")
        await self.page.get_by_role("button", name="Дальше").click()
        await expect(self.page.locator('[data-preset="games"]')).to_have_attribute("aria-checked", "true")
        await self.post("/settings/preset", self.page.get_by_role("button", name="Включить и продолжить").click())
        self.assertEqual(self.posts[-1], ("/settings/preset", {"id": "games", "previous": BALANCE}))
        await expect(self.page.get_by_role("heading", name="Подключите устройство")).to_be_visible()
        current.update(pending="attempt", pending_label="iPad · Moonlight")
        await expect(self.page.locator("#pin")).to_be_focused()
        current.update(pending=None, clients=["ipad"], profiles={"ipad": {"name": "iPad"}})
        await expect(self.page.get_by_text("«iPad» подключено.", exact=False)).to_be_visible()
        await self.post("/onboarding", self.page.get_by_role("button", name="Готово").click())
        self.assertEqual(self.posts[-1], ("/onboarding", {"done": True}))
        await expect(self.page.locator(".scene-title")).to_be_visible()

    async def test_wizard_can_be_skipped_from_any_step(self):
        await self.open(lambda: state(onboarding=dict(done=False)))
        await self.post("/onboarding", self.page.get_by_role("button", name="Пропустить настройку").click())
        self.assertEqual(self.posts[-1], ("/onboarding", {"done": True}))
        await expect(self.page.get_by_role("navigation", name="Навигация")).to_be_visible()


if __name__ == "__main__":
    unittest.main()
