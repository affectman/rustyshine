"""The owner can clean up profiles left behind after unpairing."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


class UnpairedProfilesTests(unittest.IsolatedAsyncioTestCase):
    async def test_overview_removes_saved_and_invalid_unpaired_profiles(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        retired = "a" * 64
        invalid = "b" * 64
        profiles = {"paired": {"name": "MacBook"}, retired: {"name": "Old TV"}}
        errors = {retired: "Invalid value", invalid: "Invalid JSON"}
        removed = []
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(
            status="Ready", clients=["paired"], profiles=profiles, profile_errors=errors,
            settings=dict(display="", audio_output="", games=[], stream=dict(nvenc={})),
            capabilities=dict(os="Windows", games=False, match_mode=False, gamepad=False,
                              virtual_display=None, encoders=[], codecs=[], diagnostics=[],
                              audio_outputs=[], default_audio="", displays=[]),
            session=dict(active=False), token="test",
            network=dict(active=network, saved=network, cli={}, interfaces=[],
                         tcp=[], udp=[], panel_port=47990),
        )

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/profile/remove-unpaired":
                self.assertEqual(route.request.method, "POST")
                body = route.request.post_data_json
                removed.append(body)
                profiles.pop(body["fingerprint"], None)
                errors.pop(body["fingerprint"], None)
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
                await page.route("**/*", respond)
                await page.goto("http://panel.test/")
                await expect(page.locator("#clients .tile").first).to_contain_text("MacBook")
                await page.locator("#clients").get_by_role("button", name="Saved profiles").click()
                await expect(page.get_by_role("button", name="Delete saved profile", exact=True)).to_have_count(2)
                for name, fingerprint in (("Old TV", retired), (invalid, invalid)):
                    card = page.get_by_role("listitem").filter(has=page.get_by_text(name, exact=True))
                    await card.get_by_role("button", name="Delete saved profile", exact=True).click()
                    await page.get_by_role("dialog").filter(
                        has=page.get_by_role("heading", name=f"Delete the saved profile")
                    ).get_by_role("button", name="Remove", exact=True).click()
                    await expect(card).to_have_count(0)
                    self.assertEqual(removed[-1], {"fingerprint": fingerprint})
                self.assertEqual(state["clients"], ["paired"])
                self.assertEqual(profiles, {"paired": {"name": "MacBook"}})
            finally:
                await browser.close()
