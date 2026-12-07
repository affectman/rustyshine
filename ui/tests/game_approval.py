"""The game approval screen reviews a snapshot and submits it only from the local panel."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


class GameApprovalTests(unittest.IsolatedAsyncioTestCase):
    async def test_exact_review_retry_and_remote_visibility(self):
        dist = Path(__file__).resolve().parents[1] / "dist"
        game = dict(name="Example", executable=r"C:\Example\Game.exe",
                    args=["--label", "two words"], working_directory=r"D:\Saves")
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(status="Ready", clients=[], profiles={}, app_ids={"Example": 42}, token="fixture",
                     settings=dict(games=[game], display="", audio_output="", stream=dict(nvenc={})),
                     network=dict(active=network, saved=network, cli={}, interfaces=[], tcp=[], udp=[], panel_port=47990),
                     capabilities=dict(os="Windows", games=True, diagnostics=[], audio_outputs=[],
                                       default_audio="", displays=[], encoders=[], codecs=[]),
                     session=dict(active=False), admin=dict(remote=False), game_approvals=[False])
        submissions = []

        async def respond(route):
            path = urlsplit(route.request.url).path
            if path == "/state":
                return await route.fulfill(json=state)
            if path == "/games/approve":
                submissions.append(route.request.post_data_json)
                if len(submissions) == 1:
                    return await route.fulfill(status=400, json={"error": "write failed"})
                state["game_approvals"] = [True]
                return await route.fulfill(json={})
            if path in ("/", "/panel.js", "/panel.css"):
                return await route.fulfill(path=dist / (path[1:] or "index.html"))
            await route.abort()

        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                page = await browser.new_page(locale="en-US")
                await page.route("**/*", respond)
                await page.goto("http://panel.test/#games")
                open_review = page.get_by_role("button", name="Approve launch")
                await open_review.click()
                review = page.get_by_role("region", name="Allow this command to run on this PC?")
                await expect(review.locator("dd")).to_have_text([
                    '"Example"', '"C:\\\\Example\\\\Game.exe"', '["--label","two words"]', '"D:\\\\Saves"'])
                self.assertEqual(submissions, [])
                allow = review.get_by_role("button", name="Allow launch")
                await allow.click()
                await expect(page.get_by_role("alert")).to_have_text("write failed")
                await allow.click()
                await expect(open_review).to_have_count(0)
                self.assertEqual(submissions, [{"game": game}, {"game": game}])
                state.update(game_approvals=[False], admin=dict(remote=True))
                await page.reload()
                await expect(page.get_by_text("Approval required on this PC")).to_be_visible()
                await expect(open_review).to_have_count(0)
            finally:
                await browser.close()


if __name__ == "__main__":
    unittest.main()
