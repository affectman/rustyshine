"""The game approval screen reviews a snapshot and submits it only from the local panel. The commands
an owner attached to a game are part of what it reviews."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect

from panel_fixture import handler, mode, state as panel_state


class GameApprovalTests(unittest.IsolatedAsyncioTestCase):
    async def test_commands_around_a_game_are_edited_line_by_line_and_reviewed(self):
        plain = dict(name="Plain", executable=r"C:\Example\Game.exe", args=[], working_directory=None)
        busy = dict(plain, name="Busy", before=[r"C:\Tools\mute.exe on"], after=["taskkill /im x.exe", "cmd /c exit 0"])
        settings = dict(panel_state()["settings"], games=[plain, busy])
        capabilities = dict(panel_state()["capabilities"], os="Windows", games=True)
        posts = []
        serve = handler(lambda: panel_state(settings=settings, capabilities=capabilities,
                                            game_approvals=[False, False]), posts)
        async with async_playwright() as playwright:
            browser = await playwright.chromium.launch()
            try:
                page = await browser.new_page(locale="en-US")
                await mode(page, "simple")
                await page.route("**/*", serve)
                await page.goto("http://panel.test/#games")
                tile = lambda name: page.locator("li.game", has=page.get_by_text(name, exact=True))
                sheet = page.get_by_role("dialog")
                before = sheet.get_by_role("textbox", name="Before the game starts")
                after = sheet.get_by_role("textbox", name="After the stream")

                # A game without commands keeps them folded and saves none.
                await tile("Plain").get_by_role("button", name="Edit").click()
                await expect(before).to_be_hidden()
                await sheet.get_by_text("Commands before and after").click()
                await before.fill("  C:\\Tools\\mute.exe on \n\npowershell -File D:\\x.ps1\n")
                await sheet.get_by_role("button", name="Save game").click()
                await expect(sheet).to_be_hidden()
                path, body = posts[-1]
                self.assertEqual((path, body["original"]), ("/games/save", plain))
                self.assertEqual(body["game"]["before"], [r"C:\Tools\mute.exe on", r"powershell -File D:\x.ps1"])
                self.assertEqual(body["game"]["after"], [])

                # One with commands shows them at once, and the owner reviews them with the game.
                await tile("Busy").get_by_role("button", name="Edit").click()
                await expect(before).to_have_value(r"C:\Tools\mute.exe on")
                await expect(after).to_have_value("taskkill /im x.exe\ncmd /c exit 0")
                await sheet.get_by_role("button", name="Cancel").click()
                review = page.get_by_role("region", name="Allow this command to run on this PC?")
                await tile("Busy").get_by_role("button", name="Approve launch").click()
                await expect(review.locator("dt")).to_have_text([
                    "Name", "Game executable", "Launch arguments", "Working directory",
                    "Before the game starts", "After the stream"])
                await expect(review.locator("dd").nth(4)).to_have_text(r'["C:\\Tools\\mute.exe on"]')
                await expect(review.locator("dd").nth(5)).to_have_text('["taskkill /im x.exe","cmd /c exit 0"]')
                await review.get_by_role("button", name="Allow launch").click()
                await expect(review).to_have_count(0)
                self.assertEqual(posts[-1], ("/games/approve", {"game": busy}))
            finally:
                await browser.close()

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
