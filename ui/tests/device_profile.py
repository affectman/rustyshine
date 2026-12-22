"""Browser regression for inherited and explicit device preferences."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


class DeviceProfileTests(unittest.IsolatedAsyncioTestCase):
    async def test_device_overrides_save_reload_copy_and_reset(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        profiles = {
            "mac": {"name": "MacBook", "display": "mac-display"},
            "tv": {"name": "TCL", "display": "tv-display", "nvenc_input": "bgra",
                   "audio_output": "speaker", "fec_percent": 25},
        }
        nvenc = dict(preset=3, passes="quarter", spatial_aq=True, vbv_increase=45)
        stream = dict(windows_encoder="auto", nvenc=nvenc)
        settings = dict(display="", audio_output="", games=[], stream=stream)
        capabilities = dict(os="Windows", games=False, match_mode=False, gamepad=False,
                            virtual_display=None, encoders=["NVENC"], nvenc_bgra=True, codecs=["HEVC"],
                            diagnostics=[], audio_outputs=[dict(id="speaker", name="Speaker")],
                            default_audio="", displays=[dict(id="mac-display", name="Desk"),
                                                        dict(id="tv-display", name="TV")])
        session = dict(active=True, application="Desktop", client="mac", encoder="NVENC",
                       windows_encoder="NVENC", width=1920, height=1080, fps=60, codec="Hevc",
                       bitrate=20_000_000, requested_bitrate=20_000_000, bitrate_limit_mbps=0,
                       fec_percent=20, screen="Desk", nvenc_preset=5, nvenc_nv12="shader",
                       nvenc_nv12_actual="video-processor",
                       extensions=1, profile_overrides=["windows_encoder", "nvenc", "nvenc_nv12",
                                                        "adaptive_bitrate"])
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(status="Ready", clients=list(profiles), profiles=profiles, settings=settings,
                     capabilities=capabilities, session=session, token="test",
                     network=dict(active=network, saved=network, cli={}, interfaces=[],
                                  tcp=[], udp=[], panel_port=47990))
        posts = []

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/profile":
                body = route.request.post_data_json
                posts.append(body)
                if len(posts) == 1:
                    return await route.fulfill(status=400, json={
                        "error": "Устройство для микрофона недоступно", "field": "microphone_output"})
                self.assertEqual(body["previous"], profiles[body["fingerprint"]])
                saved = body["profile"].copy()
                for key in ("windows_encoder", "nvenc", "nvenc_input", "nvenc_nv12",
                            "adaptive_bitrate", "clipboard", "microphone_output"):
                    if saved.get(key) is None:
                        saved.pop(key, None)
                profiles[body["fingerprint"]] = saved
                return await route.fulfill(json={})
            if path == "/state":
                return await route.fulfill(json=state)
            if path in ("/", "/panel.js", "/panel.css"):
                return await route.fulfill(path=dist / (path[1:] or "index.html"))
            await route.abort()

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                page = await browser.new_page(locale="ru-RU")
                await page.route("**/*", respond)
                # Every device parameter is in the manual mode's device sheet.
                await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
                await page.goto("http://panel.test/")
                mac = page.locator("dialog.sheet[open]")

                async def open_mac():
                    await page.locator("#clients").get_by_role("button", name="MacBook").click()

                await open_mac()
                encoding = mac.locator("details").filter(has=page.get_by_text("Кодирование", exact=True))
                extensions = mac.locator("details").filter(has=page.get_by_text("Расширения", exact=True))
                await expect(encoding).to_have_count(1)
                await encoding.locator("summary").click()
                await extensions.locator("summary").click()
                encoder = encoding.get_by_role("combobox", name="Кодировщик")
                preset = encoding.get_by_role("combobox", name="Пресет производительности")
                nv12 = encoding.get_by_role("combobox", name="Подготовка NV12")
                clipboard = extensions.get_by_role("combobox", name="Общий буфер обмена")
                microphone = extensions.get_by_role("combobox", name="Микрофон клиента")
                await expect(encoder.locator("option").first).to_have_text("Как в общих (сейчас: Авто)")
                await expect(preset.locator("option").first).to_have_text("Как в общих (сейчас: P3)")
                await encoding.get_by_role("checkbox", name="Свои параметры NVENC").check()
                await preset.select_option("5")
                await encoder.select_option("NVENC")
                await nv12.select_option("shader")
                await clipboard.select_option("false")
                await microphone.select_option("")
                save = mac.get_by_role("button", name="Сохранить профиль")
                await save.click()
                await expect(extensions.get_by_role("alert")).to_have_text("Устройство для микрофона недоступно")
                async with page.expect_response("**/profile"):
                    await save.click()
                await expect(mac.get_by_text("Устройство для микрофона недоступно")).to_have_count(0)
                self.assertEqual(posts[-1]["profile"]["nvenc"], {**nvenc, "preset": 5})
                self.assertIs(posts[-1]["profile"]["clipboard"], False)
                self.assertEqual(posts[-1]["profile"]["microphone_output"], "")

                await page.reload()
                await open_mac()
                await encoding.locator("summary").click()
                await extensions.locator("summary").click()
                await expect(encoder).to_have_value("NVENC")
                await expect(preset).to_have_value("5")
                await expect(nv12).to_have_value("shader")
                await expect(clipboard).to_have_value("false")
                await expect(microphone).to_have_value("")
                await expect(encoding.get_by_text("Переопределено", exact=True)).to_have_count(3)
                current = page.locator("section").filter(has=page.get_by_role("heading", name="Текущий сеанс"))
                await expect(current.get_by_text("P5 · из профиля устройства", exact=True)).to_be_visible()
                await expect(current.get_by_text("Шейдер · из профиля устройства", exact=True)).to_be_visible()
                await expect(current.get_by_text("Видеопроцессор", exact=True)).to_be_visible()
                await expect(current.get_by_text("Адаптивный битрейт · из профиля устройства", exact=True)).to_be_visible()

                await encoding.get_by_role("button", name="Сбросить к общим").click()
                await extensions.get_by_role("button", name="Сбросить к общим").click()
                async with page.expect_response("**/profile"):
                    await save.click()
                for key in ("windows_encoder", "nvenc", "nvenc_input", "nvenc_nv12",
                            "adaptive_bitrate", "clipboard", "microphone_output"):
                    self.assertIsNone(posts[-1]["profile"][key])
                    self.assertNotIn(key, profiles["mac"])

                await mac.get_by_role("combobox", name="Скопировать настройки с…").select_option("tv")
                await mac.get_by_role("button", name="Скопировать", exact=True).click()
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertEqual(profiles["mac"]["name"], "MacBook")
                self.assertEqual(profiles["mac"]["display"], "mac-display")
                self.assertEqual(profiles["mac"]["nvenc_input"], "bgra")
                self.assertEqual(profiles["mac"]["audio_output"], "speaker")
                self.assertEqual(profiles["mac"]["fec_percent"], 25)

                capabilities["virtual_display"] = True
                await page.reload()
                await open_mac()
                await mac.get_by_role("checkbox", name="Использовать виртуальный монитор").check()
                # One driver now: no choice to make, and the physical screens can go dark.
                await expect(mac.get_by_role("combobox", name="Драйвер виртуального монитора")).to_have_count(0)
                exclusive = mac.get_by_role("checkbox", name="Отключать физические экраны")
                await exclusive.check()
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertTrue(posts[-1]["profile"]["virtual_monitor"])
                self.assertNotIn("virtual_monitor_backend", posts[-1]["profile"])
                self.assertTrue(posts[-1]["profile"]["exclusive"])

                # Games see the gamepad closest to the device's own until the owner picks another.
                gamepad = mac.get_by_role("combobox", name="Геймпад, который видят игры")
                self.assertEqual(posts[-1]["profile"]["virtual_gamepad"], "auto")
                await gamepad.select_option(label="DualSense")
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertEqual(posts[-1]["profile"]["virtual_gamepad"], "dualsense")
                await page.reload()
                await open_mac()
                await expect(gamepad).to_have_value("dualsense")

                # Only a host that streams the lock screen offers to lock Windows behind a device.
                lock = mac.get_by_role("checkbox", name="Блокировать Windows, когда это устройство отключается")
                await expect(lock).to_have_count(0)
                self.assertIs(posts[-1]["profile"]["lock_after_stream"], False)
                capabilities["lock_after_stream"] = True
                await page.reload()
                await open_mac()
                await lock.check()
                await expect(mac.get_by_text("ПК покажет экран блокировки, как только трансляция закончится")).to_be_visible()
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertIs(posts[-1]["profile"]["lock_after_stream"], True)
                # A profile that asks for it keeps the checkbox on a host that cannot lock,
                # so that it can be turned off there.
                capabilities["lock_after_stream"] = False
                await page.reload()
                await open_mac()
                await lock.uncheck()
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertIs(posts[-1]["profile"]["lock_after_stream"], False)

                capabilities["encoders"] = []
                await page.reload()
                await open_mac()
                await encoding.locator("summary").click()
                await expect(encoder).to_be_visible()
                await expect(preset).to_have_count(0)
                await expect(nv12).to_have_count(0)
                async with page.expect_response("**/profile"):
                    await save.click()
                self.assertEqual(profiles["mac"]["nvenc_input"], "bgra")
            finally:
                await browser.close()
