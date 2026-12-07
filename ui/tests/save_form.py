"""Browser regression for in-flight saves in the built owner panel."""
import asyncio
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


class SaveFormTests(unittest.IsolatedAsyncioTestCase):
    async def test_network_draft_cannot_overwrite_another_tabs_change(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        address = "192.0.2.10"
        initial = dict(bind=address, base=47989, vpn=address, direct=False, upnp=False)
        settings = dict(display="", audio_output="", games=[], stream=dict(nvenc={}))
        network = dict(active=initial, saved=initial, cli={}, interfaces=[], tcp=[], udp=[], panel_port=47990)
        capabilities = dict(os="Windows", diagnostics=[], audio_outputs=[], default_audio="", displays=[], encoders=[], codecs=[])
        state = dict(status="Ready", clients=[], profiles={}, settings=settings, capabilities=capabilities,
                     network=network, session=dict(active=False), token="test")
        conflict = "Настройки изменились. Загрузите сохранённую версию и повторите правку."
        mutations = []

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/settings/network":
                draft = route.request.post_data_json
                mutations.append(draft.copy())
                if draft.pop("previous", None) != network["saved"]:
                    return await route.fulfill(status=409, json={"error": conflict})
                network["saved"] = draft
                return await route.fulfill(json={})
            if path == "/state":
                return await route.fulfill(json=state)
            if path in ("/", "/panel.js", "/panel.css"):
                return await route.fulfill(path=dist / (path[1:] or "index.html"))
            await route.abort()

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                page = await browser.new_page(locale="en-US")
                await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
                await page.route("**/*", respond)
                await page.goto("http://panel.test/#settings")
                await page.locator("#searchSettings").fill("Base port")
                port = page.get_by_role("spinbutton", name="Base port")
                form = page.locator("form").filter(has=port)
                for name in ("bind", "vpn"):
                    await expect(form.locator(f"select[name={name}] option:checked")).to_contain_text("unavailable")
                await port.fill("49001")
                network["saved"] = {**initial, "base": 49002}
                await form.get_by_role("button", name="Save for restart").click()
                await expect(form.get_by_role("alert")).to_have_text(
                    "Settings changed. Load the saved version and make your changes again.")
                await expect(port).to_have_value("49001")
                self.assertEqual(mutations[0]["previous"], initial)
                self.assertEqual((mutations[0]["bind"], mutations[0]["vpn"]), (address, address))
                self.assertEqual(network["saved"]["base"], 49002)
                await form.get_by_role("button", name="Load saved version").click()
                await expect(port).to_have_value("49002")
                network["interfaces"] = [dict(address=address, name="Fixture adapter")]
                for name in ("bind", "vpn"):
                    await expect(form.locator(f"select[name={name}] option:checked")).to_contain_text("Fixture adapter")
                await port.fill("49003")
                async with page.expect_response("**/settings/network"):
                    await form.get_by_role("button", name="Save for restart").click()
                await expect(form.get_by_role("alert")).to_have_count(0)
                self.assertEqual(mutations[1]["previous"]["base"], 49002)
                self.assertEqual((mutations[1]["bind"], mutations[1]["vpn"]), (address, address))
                self.assertEqual(network["saved"]["base"], 49003)
                network["cli"] = {"bind": "::"}
                await page.reload()
                await page.locator("#searchSettings").fill("Base port")
                await expect(form.locator("select[name=bind]")).to_have_value("::")
                await port.fill("49004")
                async with page.expect_response("**/settings/network"):
                    await form.get_by_role("button", name="Save for restart").click()
                self.assertEqual((mutations[2]["bind"], mutations[2]["vpn"]), (address, address))
            finally:
                await browser.close()

    async def test_edits_and_reset_are_locked_until_save_finishes(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        stream = dict(keyboard=True, mouse=True, gamepad=True, bitrate_limit_mbps=0, fec_percent=20,
                      windows_encoder="auto", linux_encoder="auto",
                      nvenc=dict(preset=None, passes="auto", spatial_aq=None, vbv_increase=0))
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(status="Ready", clients=[], profiles={}, session={"active": False},
                     settings=dict(display="", audio_output="", games=[], stream=stream),
                     capabilities=dict(os="Windows", games=False, match_mode=False, gamepad=True,
                                       virtual_display=None, codecs=[], encoders=[], displays=[],
                                       diagnostics=[], audio_outputs=[], default_audio=""),
                     network=dict(active=network, saved=network, pending=False, cli={}, interfaces=[],
                                  tcp=[], udp=[], panel_port=47990), token="test")
        posts = []
        received, release = asyncio.Event(), asyncio.Event()

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/settings/stream":
                body = route.request.post_data_json
                posts.append(body)
                if len(posts) == 1:
                    received.set()
                    await release.wait()
                if len(posts) == 2:
                    return await route.fulfill(status=503, json={"error": "Test save failure"})
                stream.update({key: value for key, value in body.items() if key != "previous"})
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
                await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
                await page.route("**/*", respond)
                await page.goto("http://panel.test/#settings/input")
                keyboard = page.get_by_role("checkbox", name="Клавиатура", exact=True)
                mouse = page.get_by_role("checkbox", name="Мышь", exact=True)
                form = page.locator("form").filter(has=keyboard)
                save = form.get_by_role("button", name="Сохранить", exact=True)
                await keyboard.uncheck()
                await save.click()
                await asyncio.wait_for(received.wait(), timeout=5)
                await expect(mouse).to_be_disabled()
                await expect(save).to_be_disabled()
                await expect(form.get_by_role("button", name="Сбросить раздел")).to_be_disabled()
                release.set()
                await expect(form.locator("output")).to_have_text("Сохранено")
                await expect(keyboard).not_to_be_checked()
                await expect(mouse).to_be_checked()
                self.assertEqual(posts, [dict(keyboard=False, previous=dict(keyboard=True))])
                await mouse.uncheck()
                await save.click()
                await expect(form.locator("output")).to_have_text("Сохраните изменения")
                await expect(mouse).not_to_be_checked()
                await save.click()
                await expect(form.locator("output")).to_have_text("Сохранено")
                self.assertEqual(posts[1:], [dict(mouse=False, previous=dict(mouse=True))] * 2)
            finally:
                release.set()
                await browser.close()

    async def test_nvenc_input_is_saved_reset_and_distinct_from_active_input(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        nvenc = dict(preset=3, passes="auto", spatial_aq=None, vbv_increase=0)
        settings = dict(display="", audio_output="", games=[], stream=dict(nvenc=nvenc))
        capabilities = dict(os="Windows", games=False, match_mode=False, gamepad=False,
                            virtual_display=None, codecs=["HEVC"], encoders=["NVENC"],
                            diagnostics=[], audio_outputs=[], default_audio="", displays=[],
                            nvenc_bgra=True)
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(status="Ready", clients=[], profiles={}, settings=settings,
                     capabilities=capabilities, token="test",
                     session=dict(active=True, nvenc_input="NV12"),
                     network=dict(active=network, saved=network, cli={}, interfaces=[],
                                  tcp=[], udp=[], panel_port=47990))
        posts = []

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/settings/stream":
                body = route.request.post_data_json
                posts.append(body)
                settings["stream"]["nvenc"].update(body.get("nvenc", {}))
                if body.get("nvenc_input") == "nv12":
                    settings.pop("nvenc_input", None)
                elif "nvenc_input" in body:
                    settings["nvenc_input"] = body["nvenc_input"]
                if body.get("nvenc_nv12") == "video-processor":
                    settings.pop("nvenc_nv12", None)
                elif "nvenc_nv12" in body:
                    settings["nvenc_nv12"] = body["nvenc_nv12"]
                return await route.fulfill(json={})
            if path == "/state":
                return await route.fulfill(json=state)
            if path in ("/", "/panel.js", "/panel.css"):
                return await route.fulfill(path=dist / (path[1:] or "index.html"))
            await route.abort()

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                page = await browser.new_page(locale="en-US")
                await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
                await page.route("**/*", respond)
                await page.goto("http://panel.test/#settings")
                search = page.locator("#searchSettings")
                await search.fill("NVENC input format")
                selection = page.get_by_role("combobox", name="NVENC input format")
                form = page.locator("form").filter(has=selection)
                save = form.get_by_role("button", name="Save", exact=True)
                active = page.locator("dl > div").filter(
                    has=page.get_by_text("Current NVENC input format", exact=True))
                await expect(selection).to_have_value("nv12")
                await selection.select_option("bgra")
                await save.click()
                await expect(form.locator("output")).to_have_text("Saved")
                await expect(selection).to_have_value("bgra")
                await expect(active.locator("dd")).to_have_text("NV12")
                self.assertEqual(posts, [dict(nvenc_input="bgra", previous=dict(nvenc_input="nv12"))])
                nv12 = form.get_by_role("combobox", name="NV12 preparation")
                await expect(nv12).to_have_value("video-processor")
                await nv12.select_option("shader")
                await save.click()
                await expect(form.locator("output")).to_have_text("Saved")
                self.assertEqual(posts[-1], dict(
                    nvenc_nv12="shader", previous=dict(nvenc_nv12="video-processor")))

                await page.reload()
                await search.fill("NVENC input format")
                await expect(selection).to_have_value("bgra")
                await expect(nv12).to_have_value("shader")
                await form.get_by_role("combobox", name="Performance preset").select_option("2")
                await save.click()
                await expect(form.locator("output")).to_have_text("Saved")
                self.assertEqual(posts[-1], dict(nvenc=dict(preset=2), previous=dict(nvenc=dict(preset=3))))
                await expect(selection).to_have_value("bgra")

                await form.get_by_role("button", name="Reset section").click()
                await expect(selection).to_have_value("nv12")
                await expect(nv12).to_have_value("video-processor")
                await save.click()
                await expect(form.locator("output")).to_have_text("Saved")
                self.assertEqual(posts[-1]["nvenc_input"], "nv12")
                self.assertEqual(posts[-1]["nvenc_nv12"], "video-processor")

                capabilities["nvenc_bgra"] = False
                await page.reload()
                await search.fill("NVENC input format")
                await expect(page.get_by_role("heading", name="NVIDIA NVENC")).to_be_hidden()
                await search.fill("NVENC")
                await expect(page.get_by_role("heading", name="NVIDIA NVENC")).to_be_visible()
                await expect(selection).to_have_count(0)
            finally:
                await browser.close()

    async def test_stream_number_keeps_its_draft_and_reports_same_field_conflict(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        stream = dict(bitrate_limit_mbps=0, fec_percent=20, nvenc={})
        settings = dict(display="", audio_output="", games=[], stream=stream)
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        capabilities = dict(os="Windows", diagnostics=[], audio_outputs=[], default_audio="",
                            displays=[], encoders=[], codecs=[])
        state = dict(status="Ready", clients=[], profiles={}, settings=settings, token="test",
                     capabilities=capabilities, session=dict(active=False),
                     network=dict(active=network, saved=network, cli={}, interfaces=[],
                                  tcp=[], udp=[], panel_port=47990))
        posts = []

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/settings/stream":
                body = route.request.post_data_json
                posts.append(body)
                if body.get("previous", {}).get("bitrate_limit_mbps") != stream["bitrate_limit_mbps"]:
                    return await route.fulfill(status=409, json={"error": "Revision changed"})
                stream.update({key: value for key, value in body.items() if key != "previous"})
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
                await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
                await page.route("**/*", respond)
                await page.goto("http://panel.test/#settings")
                await page.locator("#searchSettings").fill("Лимит видеобитрейта")
                limit = page.locator('input[name="limit"]')
                fec = page.locator('input[name="fec"]')
                form = page.locator("form").filter(has=limit)
                await limit.fill("55")
                stream.update(bitrate_limit_mbps=45, fec_percent=30)
                await expect(fec).to_have_value("30")
                await expect(limit).to_be_focused()
                await expect(limit).to_have_value("55")
                await form.get_by_role("button", name="Сохранить", exact=True).click()
                await expect(form.get_by_role("alert")).to_have_text("Revision changed")
                self.assertEqual(posts, [dict(bitrate_limit_mbps=55, previous=dict(bitrate_limit_mbps=0))])
                await expect(limit).to_have_value("55")
                await form.get_by_role("button", name="Загрузить сохранённую версию").click()
                await expect(limit).to_have_value("45")
                await expect(form.get_by_role("alert")).to_have_count(0)
            finally:
                await browser.close()


if __name__ == "__main__":
    unittest.main()
