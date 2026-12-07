"""Browser regressions for panel requests and polling."""
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect


DIST = Path(__file__).resolve().parents[1] / "dist"


async def serve_panel(route):
    path = urlsplit(route.request.url).path
    if path in ("/", "/panel.js", "/panel.css"):
        return await route.fulfill(path=DIST / (path[1:] or "index.html"))
    await route.abort()


class HostPollingTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        browser = await playwright.chromium.launch()
        self.addAsyncCleanup(browser.close)
        self.page = await browser.new_page(locale="en-US")
        await self.page.route("**/*", serve_panel)
        await self.page.clock.install()

    async def test_replaced_pairing_drops_previous_pin_and_uses_current_attempt_id(self):
        network = dict(bind="127.0.0.1", base=47989, vpn=None, direct=False, upnp=False)
        state = dict(status="Ready", clients=[], profiles={}, token="fixture", pending="attempt-1",
                     pending_label="192.0.2.2 · ABCD", session={"active": False},
                     settings=dict(display="", audio_output="", games=[], stream=dict(nvenc={})),
                     capabilities=dict(os="Windows", diagnostics=[], audio_outputs=[], displays=[], encoders=[], codecs=[]),
                     network=dict(active=network, saved=network, cli={}, interfaces=[], tcp=[], udp=[], panel_port=47990))
        rejects = []

        async def reject(route):
            rejects.append(route.request.post_data_json)
            return await route.fulfill(json={})

        await self.page.route("**/state", lambda route: route.fulfill(json=state))
        await self.page.route("**/pair/reject", reject)
        await self.page.goto("http://panel.test/#/pair?pin=1234")
        pin = self.page.locator("#pin")
        await expect(pin).to_have_value("1234")
        await expect(self.page).to_have_url("http://panel.test/#/pair")
        await expect(self.page.locator("#pair p")).to_have_text(state["pending_label"])
        await pin.fill("9876")
        await self.page.get_by_role("link", name="Settings", exact=True).click()
        await self.page.evaluate("location.hash = '#/pair?pin=2468'")
        await expect(pin).to_be_visible()
        await expect(pin).to_have_value("2468")
        await expect(self.page).to_have_url("http://panel.test/#/pair")
        state["pending"] = "attempt-2"
        await self.page.clock.run_for(2600)
        await expect(pin).to_have_value("")
        await self.page.evaluate("location.hash = '#/pair?pin=1357'")
        await expect(pin).to_have_value("1357")
        await expect(self.page).to_have_url("http://panel.test/#/pair")
        await self.page.locator("#pair button[type=button]").click()
        self.assertEqual(rejects, [{"id": "attempt-2"}])

    async def test_rapid_visibility_changes_during_refresh_keep_one_poll_chain(self):
        await self.page.add_init_script("""
            window.stateRequests = 0;
            let hidden = false;
            Object.defineProperty(document, "hidden", {get: () => hidden});
            window.changeVisibility = (next) => {
                hidden = next;
                document.dispatchEvent(new Event("visibilitychange"));
            };
            window.fetch = () => {
                window.stateRequests++;
                return new Promise((resolve) => {
                    window.completeState = () => resolve(new Response("", {status: 401}));
                });
            };
        """)
        await self.page.goto("http://panel.test/")
        await self.page.wait_for_function("window.stateRequests === 1")
        await self.page.evaluate("changeVisibility(true); changeVisibility(false)")
        self.assertEqual(await self.page.evaluate("window.stateRequests"), 1)
        await self.page.evaluate("completeState()")
        await expect(self.page.get_by_role("button", name="Sign in")).to_be_visible()
        await self.page.clock.run_for(2600)
        self.assertEqual(await self.page.evaluate("window.stateRequests"), 2)

    async def test_stalled_state_body_times_out_and_polling_recovers(self):
        await self.page.add_init_script("""
            window.stateRequests = 0;
            window.fetch = async (_, options) => {
                if (++window.stateRequests > 1) return new Response("", {status: 401});
                return new Response(new ReadableStream({
                    start(controller) {
                        options.signal?.addEventListener("abort", () => {
                            controller.error(options.signal.reason);
                        });
                    },
                }));
            };
        """)
        await self.page.goto("http://panel.test/")
        await self.page.wait_for_function("window.stateRequests === 1")
        await self.page.clock.fast_forward(10_100)
        await expect(self.page.get_by_role("alert")).to_have_text("The host response timed out.")
        await self.page.clock.run_for(2600)
        await expect(self.page.get_by_role("button", name="Sign in")).to_be_visible()
        await expect(self.page.get_by_role("alert")).to_have_count(0)

    async def test_successful_action_replaces_pending_poll_with_fresh_state(self):
        await self.page.add_init_script("""
            window.stateRequests = 0;
            window.fetch = async (url, options) => {
                if (url === "/admin/login") return new Response("{}");
                if (++window.stateRequests === 2) {
                    return new Promise((_, reject) => {
                        options.signal?.addEventListener("abort", () => {
                            window.stalePollAborted = true;
                            reject(options.signal.reason);
                        });
                    });
                }
                return new Response("", {status: 401});
            };
        """)
        await self.page.goto("http://panel.test/")
        await expect(self.page.get_by_role("button", name="Sign in")).to_be_visible()
        await self.page.clock.run_for(2600)
        self.assertEqual(await self.page.evaluate("window.stateRequests"), 2)
        await self.page.get_by_label("Owner password").fill("test fixture")
        await self.page.get_by_role("button", name="Sign in").click()
        await self.page.wait_for_function("window.stalePollAborted && window.stateRequests === 3")
        await expect(self.page.locator("form output")).to_have_text("Saved")

    async def test_stalled_action_body_times_out_and_unlocks_form(self):
        await self.page.add_init_script("""
            window.fetch = async (url, options) => {
                if (url === "/state") return new Response("", {status: 401});
                return new Response(new ReadableStream({
                    start(controller) {
                        options.signal?.addEventListener("abort", () => {
                            controller.error(options.signal.reason);
                        });
                        window.actionStarted = true;
                    },
                }), {status: 503});
            };
        """)
        await self.page.goto("http://panel.test/")
        await self.page.get_by_label("Owner password").fill("test fixture")
        submit = self.page.get_by_role("button", name="Sign in")
        await submit.click()
        await self.page.wait_for_function("window.actionStarted")
        await expect(submit).to_be_disabled()
        await self.page.clock.fast_forward(30_100)
        await expect(submit).to_be_disabled()
        await self.page.clock.fast_forward(30_000)
        await expect(submit).to_be_enabled()
        await expect(self.page.get_by_role("alert")).to_have_text(
            "The host response timed out. Check whether the action completed before trying again.")


if __name__ == "__main__":
    unittest.main()
