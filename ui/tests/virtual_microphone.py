"""The client microphone: install VB-CABLE from the panel and send the voice into it."""
import asyncio
import unittest

from playwright.async_api import async_playwright, expect

from panel_fixture import handler, mode, state

OUTPUT = "{0.0.0.00000000}.{cable-input}"
OUTPUT_NAME = "Rustyshine Microphone Input (VB-Audio Virtual Cable)"
INPUT_NAME = "Rustyshine Microphone (VB-Audio Virtual Cable)"
EXTENSIONS = dict(adaptive_bitrate=True, clipboard=False, latency_probe=True, session_takeover=True,
                  display_select=True, remote_restart=True, remote_sleep=True, microphone_output="")


def host(cable=None, **changes):
    value = state(**changes)
    value["settings"]["extensions"] = dict(EXTENSIONS)
    value["capabilities"]["virtual_microphone"] = cable or dict(output="", input="", default_output=False)
    value["microphone_setup"] = dict(running=False, error=None, finished=0)
    return value


def installed(value, default_output=False):
    value["capabilities"]["virtual_microphone"] = dict(output=OUTPUT, input=INPUT_NAME,
                                                       default_output=default_output)
    value["capabilities"]["audio_outputs"] = [dict(id=OUTPUT, name=OUTPUT_NAME)]


class VirtualMicrophoneTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.playwright = await async_playwright().start()
        self.browser = await self.playwright.chromium.launch()

    async def asyncTearDown(self):
        await self.browser.close()
        await self.playwright.stop()

    async def open(self, current, posts, replies=None):
        page = await self.browser.new_page(locale="en-US")
        await mode(page, "manual")
        await page.route("**/*", handler(lambda: current, posts, replies))
        await page.goto("http://panel.test/#settings/rustylight")
        return page

    async def posted(self, posts, wanted, seconds=10):
        for _ in range(seconds * 10):
            if wanted in posts:
                return
            await asyncio.sleep(0.1)
        self.fail(f"{wanted} not posted: {posts}")

    async def test_the_cable_installs_and_takes_the_voice(self):
        current = host()
        posts = []

        def install(_body):
            current["microphone_setup"] = dict(running=True, error=None, finished=0)

        def save(body):
            current["settings"]["extensions"].update(body)

        page = await self.open(current, posts, {"/virtual-microphone/install": install,
                                                "/settings/extensions": save})
        await expect(page.get_by_text("VB-CABLE is donationware")).to_be_visible()
        await page.get_by_role("button", name="Install the virtual microphone").click()
        busy = page.get_by_role("button", name="Installing… Approve the Windows prompt on this PC")
        await expect(busy).to_be_disabled()
        # The install ends; the inventory lists the cable a moment later.
        current["microphone_setup"] = dict(running=False, error=None, finished=1)
        await expect(page.get_by_role("button", name="Install the virtual microphone")).to_be_enabled()
        installed(current)
        await self.posted(posts, ("/settings/extensions", {"microphone_output": OUTPUT}))
        await expect(page.get_by_text(
            f"In Discord and other programs, choose the microphone “{INPUT_NAME}”.")).to_be_visible()
        await expect(page.locator("#microphoneOutput")).to_have_value(OUTPUT)
        self.assertEqual([path for path, _ in posts].count("/virtual-microphone/install"), 1)

    async def test_a_failed_install_says_why_and_selects_nothing(self):
        current = host()
        current["microphone_setup"] = dict(
            running=False, finished=1,
            error="The Windows prompt was cancelled. The virtual microphone was not installed.")
        posts = []
        page = await self.open(current, posts)
        await expect(page.get_by_role("alert")).to_have_text(
            "The Windows prompt was cancelled. The virtual microphone was not installed.")
        self.assertEqual(posts, [])

    async def test_the_remote_panel_sends_the_owner_to_the_tray(self):
        current = host(admin=dict(remote=True, address=None, fingerprint=None, error=None))
        page = await self.open(current, [])
        await expect(page.get_by_text(
            "You can install the cable from the panel opened from the Windows tray on this PC.")).to_be_visible()
        await expect(page.get_by_role("button", name="Install the virtual microphone")).to_have_count(0)

    async def test_an_installed_cable_is_one_click_away_and_a_default_output_is_flagged(self):
        current = host()
        installed(current, default_output=True)
        posts = []
        page = await self.open(current, posts)
        await expect(page.get_by_text("Windows plays its default sound into the virtual cable")).to_be_visible()
        await page.get_by_role("button", name="Use the virtual microphone").click()
        await self.posted(posts, ("/settings/extensions", {"microphone_output": OUTPUT}))

    async def test_a_host_without_the_cable_feature_shows_no_block(self):
        current = host()
        current["capabilities"]["virtual_microphone"] = None
        page = await self.open(current, [])
        await expect(page.locator("#microphoneOutput")).to_be_visible()
        await expect(page.get_by_text("VB-CABLE is donationware")).to_have_count(0)


if __name__ == "__main__":
    unittest.main()
