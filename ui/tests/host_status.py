"""The panel localizes typed host statuses and still accepts legacy responses."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


class HostStatusTests(unittest.IsolatedAsyncioTestCase):
    async def test_expired_access_and_non_json_poll_error(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        cases = (
            (403, "text/plain", "Forbidden",
             "Open the panel from the Rustyshine menu or the owner's link in the panel-url file."),
            (503, "text/html", "<html>Unavailable</html>", "Host unreachable"),
        )

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                for status, mime, body, expected in cases:
                    with self.subTest(status=status):
                        reply = dict(status=status, content_type=mime, body=body)

                        async def respond(route):
                            path = urlsplit(route.request.url).path
                            if path == "/state":
                                return await route.fulfill(**reply)
                            if path in ("/", "/panel.js", "/panel.css"):
                                return await route.fulfill(path=dist / (path[1:] or "index.html"))
                            await route.abort()

                        page = await browser.new_page(locale="en-US")
                        await page.route("**/*", respond)
                        await page.goto("http://panel.test/")
                        await expect(page.get_by_role("alert")).to_have_text(expected)
                        reply.update(status=401, content_type="text/plain", body="Unauthorized")
                        await expect(page.get_by_role("button", name="Sign in")).to_be_visible()
                        await expect(page.get_by_role("alert")).to_have_count(0)
                        await page.close()
            finally:
                await browser.close()

    async def test_localized_streaming_launch_failure_and_legacy_status(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        stream = dict(keyboard=True, mouse=True, gamepad=True, bitrate_limit_mbps=0, fec_percent=20,
                      windows_encoder="auto", linux_encoder="auto",
                      nvenc=dict(preset=None, passes="auto", spatial_aq=None, vbv_increase=0))
        state = {
            "capabilities": dict(os="Windows", games=False, match_mode=False, gamepad=True,
                                 virtual_display=None, codecs=[], encoders=[], displays=[],
                                 diagnostics=[], audio_outputs=[], default_audio=""),
            "network": dict(active=network, saved=network, pending=False, cli={}, interfaces=[],
                            tcp=[], udp=[], panel_port=47990),
            "session": {"active": False},
            "settings": {"display": "", "audio_output": "", "games": [], "stream": stream},
            "clients": [],
            "profiles": {},
            "app_ids": {},
            "status": "outdated status text",
            "host_status": {"kind": "streaming", "width": 1920, "height": 1080, "fps": 60, "codec": "H264"},
        }

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/state":
                return await route.fulfill(json=state)
            if path in ("/", "/panel.js", "/panel.css"):
                return await route.fulfill(path=dist / (path[1:] or "index.html"))
            await route.abort()

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                english = await browser.new_page(locale="en-US")
                russian = await browser.new_page(locale="ru-RU")
                for page, expected in ((english, "Streaming 1920×1080 · 60 FPS · H264"),
                                       (russian, "Трансляция 1920×1080 · 60 FPS · H264")):
                    await page.route("**/*", respond)
                    await page.goto("http://panel.test/")
                    await expect(page.locator(".session").get_by_role("status")).to_have_text(expected)

                state["host_status"] = {"kind": "launch_failed", "detail": "Display unavailable"}
                await english.reload()
                await expect(english.locator(".session").get_by_role("status")).to_have_text(
                    "Launch failed: Display unavailable")

                del state["host_status"]
                state["status"] = "Ожидание подключения"
                await english.reload()
                await expect(english.locator(".session").get_by_role("status")).to_have_text(
                    "Waiting for connection")
            finally:
                await browser.close()


if __name__ == "__main__":
    unittest.main()
